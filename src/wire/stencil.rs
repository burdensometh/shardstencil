//! SSW3 provenance ("stencil") section.
//!
//! A stencil records, for one data group of a sliced archive, how its rows and
//! channels map back to the archive it was cut from, and — when the input was
//! itself a slice — the chain of parent hops leading to the original archive.
//! Structural ancestor groups carry a structural marker and no mapping at all,
//! so an empty ancestry group can never be assigned a measurement origin.
//!
//! The stencil deliberately stores only *parent* geometry. The current
//! archive's own geometry is read from its CRC-verified group at resolution
//! time and compared against the record, so the record cannot describe the
//! file it lives in on its own authority. The whole section is also protected
//! by a CRC-32.

use super::bytes::{put, require_zero, u16_at, u32_at, u64_at};
use super::Crc32;
use crate::model::{Code, Fault, Result};
use std::collections::{BTreeMap, BTreeSet};

pub const STENCIL_MAGIC: &[u8; 4] = b"STN1";
pub const STENCIL_HEADER_SIZE: usize = 24;
pub const STENCIL_BLOCK_HEADER_SIZE: usize = 24;
pub const STENCIL_HOP_SIZE: usize = 24;
pub const STENCIL_CHANNEL_HEADER_SIZE: usize = 8;
pub const STENCIL_ROW_SIZE: usize = 4;
pub const STENCIL_DIRECTORY_ENTRY_SIZE: usize = 40;

const FLAG_STRUCTURAL: u16 = 1;

/// One parent hop of the provenance chain. Hop 0 describes the archive this
/// archive was directly sliced from; later hops describe older archives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StencilHop {
    /// Absolute file offset of the parent group's first measurement row.
    pub parent_first_row: u64,
    /// Row stride of the parent group in bytes.
    pub parent_stride: u32,
    /// Group id of the word inside the parent archive.
    pub parent_group: u32,
}

/// Origin of one of the current group's channels. The in-row offset can differ
/// at every hop because each projection can drop earlier channels, so the
/// record keeps one offset per hop, ordered like [`StencilRecord::hops`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StencilChannel {
    /// Channel id in the current archive's group.
    pub channel_id: u32,
    /// Width of the measurement word, matching the current layout.
    pub width: u8,
    /// Per-hop in-row byte offsets: `hop_offsets[i]` is this channel's offset
    /// inside the group named by hop `i`.
    pub hop_offsets: Vec<u32>,
}

/// The provenance record for a single group.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StencilRecord {
    pub group: u32,
    pub structural: bool,
    /// Parent hops, oldest-reaching last. Empty for structural records.
    pub hops: Vec<StencilHop>,
    /// Per-hop row translation tables, parallel to [`Self::hops`].
    /// `row_maps[h][r]` is the row index in hop `h`'s archive that output row
    /// `r` corresponds to. Each table has one entry per output row.
    pub row_maps: Vec<Vec<u32>>,
    /// Current-to-parent channel mapping.
    pub channels: Vec<StencilChannel>,
}

impl StencilRecord {
    pub fn data(
        group: u32,
        hops: Vec<StencilHop>,
        row_maps: Vec<Vec<u32>>,
        channels: Vec<StencilChannel>,
    ) -> Self {
        Self {
            group,
            structural: false,
            hops,
            row_maps,
            channels,
        }
    }

    pub fn structural(group: u32) -> Self {
        Self {
            group,
            structural: true,
            hops: Vec::new(),
            row_maps: Vec::new(),
            channels: Vec::new(),
        }
    }
}

fn row_maps_length(row_maps: &[Vec<u32>]) -> usize {
    // Each table is prefixed with its four-byte entry count.
    row_maps
        .iter()
        .map(|table| STENCIL_ROW_SIZE + table.len() * STENCIL_ROW_SIZE)
        .sum()
}

fn channel_length(channel: &StencilChannel) -> usize {
    STENCIL_CHANNEL_HEADER_SIZE + channel.hop_offsets.len() * STENCIL_ROW_SIZE
}

/// The decoded stencil section, indexed by group id.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StencilRegistry {
    records: BTreeMap<u32, StencilRecord>,
}

impl StencilRegistry {
    pub fn new(records: Vec<StencilRecord>) -> Self {
        Self {
            records: records.into_iter().map(|record| (record.group, record)).collect(),
        }
    }

    pub fn get(&self, group: u32) -> Option<&StencilRecord> {
        self.records.get(&group)
    }

    pub fn iter(&self) -> impl Iterator<Item = &StencilRecord> {
        self.records.values()
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    fn block_length(record: &StencilRecord) -> usize {
        let channels: usize = record.channels.iter().map(channel_length).sum();
        STENCIL_BLOCK_HEADER_SIZE
            + record.hops.len() * STENCIL_HOP_SIZE
            + row_maps_length(&record.row_maps)
            + channels
    }

    /// Encode the full section. Records are sorted by group id so the section
    /// is deterministic for a given registry.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut records: Vec<&StencilRecord> = self.records.values().collect();
        records.sort_by_key(|record| record.group);
        for record in &records {
            Self::validate_capacities(record)?;
        }
        let body_length: usize = records.iter().map(|record| Self::block_length(record)).sum();
        let directory_length = records.len() * STENCIL_DIRECTORY_ENTRY_SIZE;

        let mut out =
            Vec::with_capacity(STENCIL_HEADER_SIZE + body_length + directory_length);
        let mut header = [0u8; STENCIL_HEADER_SIZE];
        put(&mut header, 0, STENCIL_MAGIC);
        put(&mut header, 4, &(records.len() as u32).to_le_bytes());
        put(&mut header, 8, &(body_length as u64).to_le_bytes());
        out.extend_from_slice(&header);

        let mut directory = Vec::with_capacity(directory_length);
        let mut block_cursor = STENCIL_HEADER_SIZE as u64;
        for record in &records {
            let block_start = block_cursor;
            let block_length = Self::block_length(record);
            let mut block = vec![0u8; block_length];
            put(&mut block, 0, &record.group.to_le_bytes());
            let flags = if record.structural { FLAG_STRUCTURAL } else { 0 };
            put(&mut block, 4, &flags.to_le_bytes());
            put(&mut block, 6, &(record.hops.len() as u16).to_le_bytes());
            // Field 8 is the output row count, equal to every table's length.
            let output_rows = record.row_maps.first().map_or(0, |table| table.len()) as u32;
            put(&mut block, 8, &output_rows.to_le_bytes());
            put(&mut block, 12, &(record.channels.len() as u32).to_le_bytes());
            put(&mut block, 16, &(block_length as u32).to_le_bytes());
            let mut cursor = STENCIL_BLOCK_HEADER_SIZE;
            for hop in &record.hops {
                put(&mut block, cursor, &hop.parent_first_row.to_le_bytes());
                put(&mut block, cursor + 8, &hop.parent_stride.to_le_bytes());
                put(&mut block, cursor + 12, &hop.parent_group.to_le_bytes());
                put(&mut block, cursor + 16, &[0u8; STENCIL_HOP_SIZE - 16]);
                cursor += STENCIL_HOP_SIZE;
            }
            // One length-prefixed row table per hop.
            for table in &record.row_maps {
                put(&mut block, cursor, &(table.len() as u32).to_le_bytes());
                cursor += STENCIL_ROW_SIZE;
                for source_row in table {
                    put(&mut block, cursor, &source_row.to_le_bytes());
                    cursor += STENCIL_ROW_SIZE;
                }
            }
            for channel in &record.channels {
                put(&mut block, cursor, &channel.channel_id.to_le_bytes());
                block[cursor + 4] = channel.width;
                put(
                    &mut block,
                    cursor + 5,
                    &(channel.hop_offsets.len() as u16).to_le_bytes(),
                );
                put(&mut block, cursor + 7, &[0u8; 1]);
                cursor += STENCIL_CHANNEL_HEADER_SIZE;
                for offset in &channel.hop_offsets {
                    put(&mut block, cursor, &offset.to_le_bytes());
                    cursor += STENCIL_ROW_SIZE;
                }
            }
            out.extend_from_slice(&block);

            let mut entry = [0u8; STENCIL_DIRECTORY_ENTRY_SIZE];
            put(&mut entry, 0, &record.group.to_le_bytes());
            put(&mut entry, 8, &block_start.to_le_bytes());
            put(&mut entry, 16, &(block_length as u64).to_le_bytes());
            let flags = if record.structural { FLAG_STRUCTURAL } else { 0 };
            put(&mut entry, 24, &flags.to_le_bytes());
            put(&mut entry, 28, &(record.hops.len() as u32).to_le_bytes());
            let output_rows = record.row_maps.first().map_or(0, |table| table.len()) as u32;
            put(&mut entry, 32, &output_rows.to_le_bytes());
            put(&mut entry, 36, &(record.channels.len() as u32).to_le_bytes());
            directory.extend_from_slice(&entry);
            block_cursor += block_length as u64;
        }
        let body_end = STENCIL_HEADER_SIZE + body_length;
        out.extend_from_slice(&directory);

        // The section CRC covers exactly the block region and the stencil
        // directory, matching the ranges used by [`StencilRegistry::decode`].
        let mut checksum = Crc32::default();
        checksum.update(&out[STENCIL_HEADER_SIZE..body_end]);
        checksum.update(&out[body_end..body_end + directory_length]);
        let crc = checksum.finish();
        put(&mut out, 16, &crc.to_le_bytes());
        Ok(out)
    }

    fn validate_capacities(record: &StencilRecord) -> Result<()> {
        let overflow = |detail: &str| {
            Fault::new(
                Code::Budget,
                format!("stencil for group {} exceeds its field width: {detail}", record.group),
            )
            .in_group(record.group)
        };
        let fits_u16 = |value: usize| value <= u16::MAX as usize;
        let fits_u32 = |value: usize| value <= u32::MAX as usize;
        if !fits_u16(record.hops.len()) {
            return Err(overflow("hop count"));
        }
        if !fits_u32(record.channels.len()) {
            return Err(overflow("channel count"));
        }
        for table in &record.row_maps {
            if !fits_u32(table.len()) {
                return Err(overflow("row table length"));
            }
        }
        for channel in &record.channels {
            if !fits_u16(channel.hop_offsets.len()) {
                return Err(overflow("channel hop-offset count"));
            }
        }
        let block_length = Self::block_length(record);
        if !fits_u32(block_length) {
            return Err(overflow("block length"));
        }
        Ok(())
    }

    /// Decode and structurally validate the section. The section's own CRC
    /// must match; geometry against the archive is checked elsewhere.
    pub fn decode(bytes: &[u8], section_start: u64) -> Result<Self> {
        let at = |displacement: u64| section_start + displacement;
        if bytes.len() < STENCIL_HEADER_SIZE {
            return Err(Fault::new(
                Code::Directory,
                "stencil section is shorter than its header",
            )
            .at(at(0)));
        }
        if &bytes[..4] != STENCIL_MAGIC {
            return Err(Fault::new(Code::Directory, "invalid stencil signature").at(at(0)));
        }
        require_zero(&bytes[20..24], Code::Directory, at(20))?;
        let count = u32_at(bytes, 4) as usize;
        let body_length = u64_at(bytes, 8) as usize;
        let expected_crc = u32_at(bytes, 16);
        let directory_length = count
            .checked_mul(STENCIL_DIRECTORY_ENTRY_SIZE)
            .ok_or_else(|| Fault::new(Code::Directory, "stencil length overflow").at(at(4)))?;
        let expected_total = STENCIL_HEADER_SIZE
            .checked_add(body_length)
            .and_then(|value| value.checked_add(directory_length))
            .ok_or_else(|| Fault::new(Code::Directory, "stencil length overflow").at(at(8)))?;
        if bytes.len() != expected_total {
            return Err(Fault::new(
                Code::Directory,
                "stencil section length disagrees with its header",
            )
            .at(at(8)));
        }
        let mut checksum = Crc32::default();
        checksum.update(&bytes[STENCIL_HEADER_SIZE..STENCIL_HEADER_SIZE + body_length]);
        checksum.update(
            &bytes[STENCIL_HEADER_SIZE + body_length
                ..STENCIL_HEADER_SIZE + body_length + directory_length],
        );
        if checksum.finish() != expected_crc {
            return Err(Fault::new(
                Code::Integrity,
                "stencil section CRC mismatch; provenance cannot be trusted",
            )
            .at(at(16)));
        }

        let directory_start = STENCIL_HEADER_SIZE + body_length;
        let mut records = Vec::with_capacity(count);
        let mut seen = BTreeSet::new();
        for index in 0..count {
            let entry_at = directory_start + index * STENCIL_DIRECTORY_ENTRY_SIZE;
            let entry = &bytes[entry_at..entry_at + STENCIL_DIRECTORY_ENTRY_SIZE];
            let group = u32_at(entry, 0);
            let block_start = u64_at(entry, 8);
            let block_length = u64_at(entry, 16) as usize;
            let flags = u16_at(entry, 24);
            let hop_count = u32_at(entry, 28) as usize;
            let row_count = u32_at(entry, 32) as usize;
            let channel_count = u32_at(entry, 36) as usize;
            if group == 0 || !seen.insert(group) {
                return Err(Fault::new(
                    Code::Directory,
                    "stencil directory has an invalid or repeated group",
                )
                .at(at(entry_at as u64)));
            }
            if flags != 0 && flags != FLAG_STRUCTURAL {
                return Err(Fault::new(
                    Code::Directory,
                    "stencil directory uses unknown flags",
                )
                .at(at(entry_at as u64 + 24)));
            }
            let block_begin = usize::try_from(block_start).map_err(|_| {
                Fault::new(Code::Directory, "stencil block offset overflow")
            })?;
            if block_begin < STENCIL_HEADER_SIZE
                || block_begin.checked_add(block_length).is_none()
                || block_begin + block_length > directory_start
            {
                return Err(Fault::new(
                    Code::Directory,
                    "stencil directory points outside the block region",
                )
                .at(at(entry_at as u64 + 8)));
            }
            let block = &bytes[block_begin..block_begin + block_length];
            let record = decode_block(
                block,
                group,
                flags,
                hop_count,
                row_count,
                channel_count,
                block_length,
                at(block_begin as u64),
            )?;
            records.push(record);
        }
        Ok(Self::new(records))
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_block(
    block: &[u8],
    group: u32,
    flags: u16,
    hop_count: usize,
    row_count: usize,
    channel_count: usize,
    block_length: usize,
    block_start: u64,
) -> Result<StencilRecord> {
    let at = |displacement: u64| block_start + displacement;
    if block.len() < STENCIL_BLOCK_HEADER_SIZE {
        return Err(Fault::new(Code::Directory, "stencil block is truncated").at(at(0)));
    }
    require_zero(&block[20..24], Code::Directory, at(20))?;
    let block_group = u32_at(block, 0);
    let block_flags = u16_at(block, 4);
    let block_hops = u16_at(block, 6) as usize;
    let block_rows = u32_at(block, 8) as usize;
    let block_channels = u32_at(block, 12) as usize;
    let declared_length = u32_at(block, 16) as usize;
    if block_group != group
        || block_flags != flags
        || block_hops != hop_count
        || block_rows != row_count
        || block_channels != channel_count
        || declared_length != block_length
    {
        return Err(Fault::new(
            Code::Directory,
            "stencil block disagrees with its directory entry",
        )
        .at(at(0)));
    }
    let structural = flags == FLAG_STRUCTURAL;
    if structural && (hop_count != 0 || row_count != 0 || channel_count != 0) {
        return Err(Fault::new(
            Code::Directory,
            "structural stencil must not carry hops, rows or channels",
        )
        .at(at(4)));
    }
    if !structural && (hop_count == 0 || row_count == 0 || channel_count == 0) {
        return Err(Fault::new(
            Code::Directory,
            "data stencil must record at least one hop, row and channel",
        )
        .at(at(4)));
    }

    let mut cursor = STENCIL_BLOCK_HEADER_SIZE;
    let mut hops = Vec::with_capacity(hop_count);
    for _ in 0..hop_count {
        require_zero(
            &block[cursor + 16..cursor + STENCIL_HOP_SIZE],
            Code::Directory,
            at(cursor as u64 + 16),
        )?;
        let parent_group = u32_at(block, cursor + 12);
        if parent_group == 0 {
            return Err(Fault::new(
                Code::Directory,
                "stencil hop names a zero parent group",
            )
            .at(at(cursor as u64 + 12)));
        }
        hops.push(StencilHop {
            parent_first_row: u64_at(block, cursor),
            parent_stride: u32_at(block, cursor + 8),
            parent_group,
        });
        cursor += STENCIL_HOP_SIZE;
    }

    let mut row_maps: Vec<Vec<u32>> = Vec::with_capacity(hop_count);
    for _ in 0..hop_count {
        if cursor + STENCIL_ROW_SIZE > block.len() {
            return Err(Fault::new(
                Code::Directory,
                "stencil row table length runs past the block",
            )
            .at(at(cursor as u64)));
        }
        let table_len = u32_at(block, cursor) as usize;
        cursor += STENCIL_ROW_SIZE;
        if table_len != row_count {
            return Err(Fault::new(
                Code::Directory,
                "each stencil row table must have one entry per output row",
            )
            .at(at(cursor as u64)));
        }
        if cursor + table_len * STENCIL_ROW_SIZE > block.len() {
            return Err(Fault::new(
                Code::Directory,
                "stencil row table entries run past the block",
            )
            .at(at(cursor as u64)));
        }
        let mut table = Vec::with_capacity(table_len);
        for _ in 0..table_len {
            table.push(u32_at(block, cursor));
            cursor += STENCIL_ROW_SIZE;
        }
        row_maps.push(table);
    }

    let mut channels = Vec::with_capacity(channel_count);
    let mut channel_ids = BTreeSet::new();
    for _ in 0..channel_count {
        if cursor + STENCIL_CHANNEL_HEADER_SIZE > block.len() {
            return Err(Fault::new(
                Code::Directory,
                "stencil channel header runs past the block",
            )
            .at(at(cursor as u64)));
        }
        let channel_id = u32_at(block, cursor);
        let width = block[cursor + 4];
        let offset_count = u16_at(block, cursor + 5) as usize;
        require_zero(
            &block[cursor + 7..cursor + 8],
            Code::Directory,
            at(cursor as u64 + 7),
        )?;
        if channel_id == 0 || !channel_ids.insert(channel_id) {
            return Err(Fault::new(
                Code::Directory,
                "stencil channel id is invalid or repeated",
            )
            .at(at(cursor as u64)));
        }
        if !structural && offset_count != hop_count {
            return Err(Fault::new(
                Code::Directory,
                "stencil channel offset count must match the hop count",
            )
            .at(at(cursor as u64 + 5)));
        }
        cursor += STENCIL_CHANNEL_HEADER_SIZE;
        if cursor + offset_count * STENCIL_ROW_SIZE > block.len() {
            return Err(Fault::new(
                Code::Directory,
                "stencil channel offsets run past the block",
            )
            .at(at(cursor as u64)));
        }
        let mut hop_offsets = Vec::with_capacity(offset_count);
        for _ in 0..offset_count {
            hop_offsets.push(u32_at(block, cursor));
            cursor += STENCIL_ROW_SIZE;
        }
        channels.push(StencilChannel {
            channel_id,
            width,
            hop_offsets,
        });
    }
    if cursor != block_length {
        return Err(Fault::new(
            Code::Directory,
            "stencil block has trailing or missing bytes",
        )
        .at(at(cursor as u64)));
    }
    Ok(StencilRecord {
        group,
        structural,
        hops,
        row_maps,
        channels,
    })
}
