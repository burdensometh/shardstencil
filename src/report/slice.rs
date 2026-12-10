use crate::archive::{Archive, ArchiveWriter};
use crate::model::{Code, Fault, Group, Layout, Limits, Result, Selection, Version};
use crate::wire::{StencilChannel, StencilHop, StencilRecord};
use std::collections::BTreeSet;
use std::io::{Read, Seek, Write};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SliceMode {
    #[default]
    KeepAncestors,
    Standalone,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SliceSummary {
    pub groups: u64,
    pub rows: u64,
    pub structural_ancestors: u64,
}

/// Everything the stencil for one output group needs once the group body has
/// been written.
struct PlannedGroup {
    data: bool,
    /// Selected source row indices in the input group, in output order.
    source_rows: Vec<u32>,
    /// (output channel id, width, source in-row offset) for projected columns.
    channels: Vec<(u32, u8, u32)>,
    /// The input's own stencil record, when the input is itself a slice.
    parent_record: Option<StencilRecord>,
}

pub fn slice<R: Read + Seek>(
    archive: &mut Archive<R>,
    output: impl Write + Seek,
    limits: Limits,
    selection: &Selection,
    mode: SliceMode,
) -> Result<SliceSummary> {
    // A slice always publishes provenance, so the output dialect is SSW3.
    let mut writer = ArchiveWriter::new(output, Version::V3, limits)?;
    let selected: BTreeSet<_> = archive
        .directory()
        .select(selection.scope)?
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    let mut all = selected.clone();
    if mode == SliceMode::KeepAncestors {
        for &id in &selected {
            let path = archive.directory().path(id).ok_or_else(|| {
                Fault::new(Code::Hierarchy, "selected group has no hierarchy path").in_group(id)
            })?;
            all.extend(path);
        }
    }
    let entries = archive.directory().entries().to_vec();
    let mut result = SliceSummary::default();
    for entry in entries.into_iter().filter(|entry| all.contains(&entry.id)) {
        // Capture the input's own stencil before the mutable group borrow.
        let parent_record = archive.stencils().get(entry.id).cloned();
        let mut reader = archive.group(entry.id)?;
        let data = selected.contains(&entry.id);
        let original = &reader.metadata().specification;
        if data {
            selection
                .check_channels(&original.layout)
                .map_err(|fault| fault.in_group(entry.id).at(entry.start))?;
        }
        let columns = if data {
            selection.columns(&original.layout)
        } else {
            Vec::new()
        };
        let layout = if columns.is_empty() {
            original.layout.clone()
        } else {
            let projected = columns
                .iter()
                .map(|&index| original.layout.channels()[index])
                .collect();
            Layout::new(projected)?
        };
        let parent = entry.parent.filter(|id| all.contains(id));
        let group = Group::new(entry.id, parent, entry.order, layout.clone())?;

        let mut planned = PlannedGroup {
            data,
            source_rows: Vec::new(),
            channels: Vec::new(),
            parent_record,
        };
        for &column in &columns {
            let channel = original.layout.channels()[column];
            let source_offset = original
                .layout
                .offset(column)
                .expect("selected column has an offset");
            planned
                .channels
                .push((channel.id, channel.width.bytes(), source_offset));
        }

        writer.begin(group)?;
        if data && !columns.is_empty() {
            for row in selection.rows.within(entry.rows) {
                let decoded = reader.row(row, &columns)?;
                let words = decoded
                    .cells
                    .into_iter()
                    .map(|cell| cell.raw)
                    .collect::<Vec<_>>();
                writer.row(&words)?;
                planned.source_rows.push(row);
                result.rows += 1;
            }
        }
        writer.end()?;

        let stencil = build_stencil(entry.id, &planned, &reader.metadata())?;
        writer.stencil(stencil)?;

        result.groups += 1;
        if !data {
            result.structural_ancestors += 1;
        }
    }
    writer.finish()?;
    Ok(result)
}

/// Build the stencil for one output group. The record names only parent
/// geometry; the output group's own geometry is verified against the finished
/// archive when an origin is later resolved.
fn build_stencil(
    id: u32,
    planned: &PlannedGroup,
    source_group: &crate::archive::VerifiedGroup,
) -> Result<StencilRecord> {
    // Structural ancestors, data groups with no projected columns, and empty
    // row selections produce no measurement words and therefore no origin.
    if !planned.data || planned.source_rows.is_empty() || planned.channels.is_empty() {
        return Ok(StencilRecord::structural(id));
    }

    let mut channels: Vec<StencilChannel> = Vec::with_capacity(planned.channels.len());
    for (channel_id, width, source_offset) in &planned.channels {
        // The first offset is this channel's position inside the direct parent
        // group. When re-slicing, append the parent record's own per-hop offset
        // chain for this channel so older archives keep their true positions.
        let mut hop_offsets = Vec::new();
        hop_offsets.push(*source_offset);
        if let Some(parent) = &planned.parent_record {
            if !parent.structural {
                if let Some(parent_channel) =
                    parent.channels.iter().find(|item| item.channel_id == *channel_id)
                {
                    hop_offsets.extend(parent_channel.hop_offsets.iter().copied());
                }
            }
        }
        channels.push(StencilChannel {
            channel_id: *channel_id,
            width: *width,
            hop_offsets,
        });
    }

    // Hop 0 points at the direct parent: the archive this slice read from.
    let direct_parent = StencilHop {
        parent_first_row: source_group.first_row,
        parent_stride: source_group.specification.layout.stride(),
        parent_group: id,
    };
    let mut hops = vec![direct_parent];

    // Row table 0 maps each output row to the row it occupies in the direct
    // parent group.
    let mut row_maps: Vec<Vec<u32>> = vec![planned.source_rows.clone()];

    // Re-slicing: if the input already carried a stencil, append every one of
    // its hops (its hop 0 is the archive the input was itself cut from) and
    // translate each row table through the input's own mapping so the chain
    // reaches the original archive with correct row indices at every level.
    if let Some(parent) = &planned.parent_record {
        if !parent.structural {
            hops.extend(parent.hops.iter().copied());
            for parent_table in &parent.row_maps {
                let translated = planned
                    .source_rows
                    .iter()
                    .map(|parent_row| {
                        // The output row came from input row `parent_row`; look
                        // up where that input row lived in the older archive.
                        parent_table.get(*parent_row as usize).copied().ok_or_else(|| {
                            Fault::new(
                                Code::Provenance,
                                format!(
                                    "parent stencil row table has no entry for input row {parent_row}"
                                ),
                            )
                            .in_group(id)
                        })
                    })
                    .collect::<Result<Vec<u32>>>()?;
                row_maps.push(translated);
            }
        }
    }

    Ok(StencilRecord::data(id, hops, row_maps, channels))
}
