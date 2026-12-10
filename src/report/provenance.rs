//! Resolving a measurement word in a sliced SSW3 archive back through its
//! stencil chain to the original archive.
//!
//! Every stencil is checked against the current archive's actual geometry
//! before any origin is reported. If the record and the finished archive
//! disagree, the conflicting group and row/channel range is named and the
//! origin lookup fails with [`Code::Provenance`]. A structural ancestor, which
//! has no rows, carries a structural stencil and is never given a fake origin.

use crate::archive::{Archive, VerifiedGroup};
use crate::model::{Code, Fault, Result};
use crate::wire::{StencilHop, StencilRecord};
use std::collections::BTreeMap;
use std::io::{Read, Seek};

/// One step of the resolved origin chain. Hop 0 is always the current archive;
/// later hops name successive parent archives back to the original.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OriginHop {
    /// Group id of the word within that archive.
    pub group: u32,
    /// Row index within that group.
    pub row: u32,
    /// In-row byte offset of the channel within that group.
    pub channel_offset: u32,
    /// Absolute byte offset of the measurement word in that archive.
    pub start: u64,
    /// One past the last byte of the measurement word in that archive.
    pub end: u64,
}

/// A verified origin for one measurement word.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OriginTrace {
    pub group: u32,
    pub channel: u32,
    pub hops: Vec<OriginHop>,
}

impl OriginTrace {
    pub fn depth(&self) -> usize {
        self.hops.len()
    }

    pub fn original(&self) -> OriginHop {
        *self.hops.last().expect("trace has at least one hop")
    }
}

/// Geometry of the current group taken from its CRC-verified layout.
#[derive(Clone, Debug)]
pub struct GroupGeometry {
    pub first_row: u64,
    pub stride: u32,
    /// channel id -> (in-row offset, width in bytes)
    channels: BTreeMap<u32, (u32, u8)>,
}

impl GroupGeometry {
    pub fn from_verified(group: &VerifiedGroup) -> Self {
        let layout = &group.specification.layout;
        let channels = layout
            .channels()
            .iter()
            .enumerate()
            .map(|(column, channel)| {
                let offset = layout.offset(column).expect("verified layout column");
                (channel.id, (offset, channel.width.bytes()))
            })
            .collect();
        Self {
            first_row: group.first_row,
            stride: layout.stride(),
            channels,
        }
    }

    pub fn channel(&self, id: u32) -> Option<(u32, u8)> {
        self.channels.get(&id).copied()
    }
}

fn provenance(group: u32, detail: impl Into<String>) -> Fault {
    Fault::new(Code::Provenance, detail).in_group(group)
}

/// Resolve and fully verify the origin of `(group, row, channel)`.
///
/// Returns:
/// - `Ok(Some(trace))` for a data group with a matching stencil chain,
/// - `Ok(None)` when the archive has no provenance section (SSW1/SSW2),
///   leaving ordinary locate semantics untouched,
/// - `Err` with [`Code::Provenance`] when a stencil exists but cannot be
///   reconciled with the archive, including structural-ancestor lookups.
pub fn resolve_origin<R: Read + Seek>(
    archive: &Archive<R>,
    geometry: &GroupGeometry,
    group: u32,
    row: u32,
    channel: u32,
    row_count: u32,
) -> Result<Option<OriginTrace>> {
    let registry = archive.stencils();
    if registry.is_empty() {
        return Ok(None);
    }
    let Some(record) = registry.get(group) else {
        return Err(provenance(
            group,
            format!("group {group} has no stencil; refusing to claim an origin"),
        ));
    };

    if record.structural {
        return Err(provenance(
            group,
            format!(
                "group {group} is a structural ancestor with no data rows; it has no measurement origin"
            ),
        ));
    }
    validate_data_record(group, record, row_count)?;

    let (current_offset, current_width) = geometry.channel(channel).ok_or_else(|| {
        provenance(group, format!("channel {channel} is absent from the group layout"))
    })?;

    // The channel map must cover this channel and agree on width and on the
    // current group's own in-row offset.
    let channel_record = record
        .channels
        .iter()
        .find(|item| item.channel_id == channel)
        .ok_or_else(|| {
            let known = record
                .channels
                .iter()
                .map(|item| item.channel_id.to_string())
                .collect::<Vec<_>>()
                .join(",");
            provenance(
                group,
                format!(
                    "channel {channel} is not covered by stencil channels [{known}]; origin range does not include it"
                ),
            )
        })?;
    if channel_record.width != current_width {
        return Err(provenance(
            group,
            format!(
                "stencil width {} for channel {channel} disagrees with the archive width {current_width}",
                channel_record.width
            ),
        ));
    }
    if u64::from(current_offset) + u64::from(current_width) > u64::from(geometry.stride) {
        return Err(provenance(
            group,
            "stencil channel extent crosses the current group's row stride",
        ));
    }
    if channel_record.hop_offsets.len() != record.hops.len() {
        return Err(provenance(
            group,
            format!(
                "stencil channel {} carries {} hop offsets for {} hops; offset range does not match the chain",
                channel,
                channel_record.hop_offsets.len(),
                record.hops.len()
            ),
        ));
    }

    // There must be one row table per hop, each with an entry per output row.
    if record.row_maps.len() != record.hops.len() {
        return Err(provenance(
            group,
            format!(
                "stencil has {} row tables for {} hops; row range does not match the chain",
                record.row_maps.len(),
                record.hops.len()
            ),
        ));
    }
    for (index, table) in record.row_maps.iter().enumerate() {
        if table.len() != row_count as usize {
            return Err(provenance(
                group,
                format!(
                    "stencil row table {index} has {} entries for {row_count} output rows; row range does not match",
                    table.len()
                ),
            ));
        }
    }

    // Hop 0 of the trace is the current archive itself. Its geometry is taken
    // directly from the CRC-verified group rather than from the stencil, so
    // the current product's own position is never trusted to the record.
    let mut hops = vec![OriginHop {
        group,
        row,
        channel_offset: current_offset,
        start: geometry.first_row
            + u64::from(row) * u64::from(geometry.stride)
            + u64::from(current_offset),
        end: geometry.first_row
            + u64::from(row) * u64::from(geometry.stride)
            + u64::from(current_offset)
            + u64::from(current_width),
    }];

    // Walk the parent chain. Each hop supplies its own row index and in-row
    // channel offset, since projections can renumber rows and shift channels.
    for (index, hop) in record.hops.iter().enumerate() {
        validate_hop(group, index, *hop)?;
        let offset = channel_record.hop_offsets[index];
        let hop_row = record.row_maps[index][row as usize];
        if offset as u64 + current_width as u64 > u64::from(hop.parent_stride) {
            return Err(provenance(
                group,
                format!(
                    "hop {index} channel offset {offset} and width {current_width} cross parent stride {}",
                    hop.parent_stride
                ),
            ));
        }
        let start = hop.parent_first_row
            + u64::from(hop_row) * u64::from(hop.parent_stride)
            + u64::from(offset);
        hops.push(OriginHop {
            group: hop.parent_group,
            row: hop_row,
            channel_offset: offset,
            start,
            end: start + u64::from(current_width),
        });
    }

    Ok(Some(OriginTrace {
        group,
        channel,
        hops,
    }))
}

fn validate_data_record(group: u32, record: &StencilRecord, row_count: u32) -> Result<()> {
    if record.hops.is_empty() || record.row_maps.is_empty() || record.channels.is_empty() {
        return Err(provenance(
            group,
            "data stencil is missing its hop chain, row map or channel map",
        ));
    }
    if record.row_maps.len() != record.hops.len() {
        return Err(provenance(
            group,
            "stencil row table count does not match its hop count",
        ));
    }
    if record.row_maps.iter().any(|table| table.len() != row_count as usize) {
        return Err(provenance(
            group,
            format!(
                "a stencil row table does not cover all {row_count} output rows"
            ),
        ));
    }
    Ok(())
}

fn validate_hop(group: u32, index: usize, hop: StencilHop) -> Result<()> {
    if hop.parent_stride == 0 {
        return Err(provenance(
            group,
            format!("hop {index} records a zero parent row stride"),
        ));
    }
    if hop.parent_first_row == 0 {
        return Err(provenance(
            group,
            format!("hop {index} records a zero parent first-row offset"),
        ));
    }
    if hop.parent_group == 0 {
        return Err(provenance(
            group,
            format!("hop {index} names a zero parent group"),
        ));
    }
    Ok(())
}
