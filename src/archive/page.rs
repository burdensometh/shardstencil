//! Independently checksummed pages inside a group.
//!
//! A paged group keeps the exact legacy row byte stream (fixed-stride rows in
//! descriptor order, starting immediately after the channel table) but partitions
//! that stream into contiguous pages. Every page carries its own CRC-32, and a
//! CRC-protected page table at the tail of the group binds each page record to
//! its absolute byte extent. A row may cross a page boundary; such a row is
//! deliverable only when every page its full stride touches is confirmed.
//!
//! Detection is explicit: the four reserved bytes at the end of a group header
//! (`GroupHeader` offset 28..32) hold the little-endian marker [`GROUP_PAGE_MARKER`]
//! (`PG1!`). Zero marks the legacy whole-group body CRC encoding, which the reader
//! handles through the original path.

use crate::model::{Code, Fault, Result};
use crate::wire::Crc32;

/// Magic at the start of the page table.
pub const PAGE_TABLE_MAGIC: [u8; 4] = *b"PGT!";
pub const PAGE_TABLE_VERSION: u32 = 1;
/// Fixed size of one page record.
pub const PAGE_RECORD_SIZE: usize = 24;
/// Fixed size of the page-table header.
pub const PAGE_TABLE_HEADER_SIZE: usize = 40;

/// One page's attribution and independent integrity basis.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageRecord {
    /// Record position, zero-based, matching the order of the table.
    pub index: u32,
    /// Absolute file offset of the page's data.
    pub start: u64,
    /// Page data length in bytes (the final page may be shorter).
    pub len: u32,
    /// CRC-32 (reflected IEEE) of exactly `len` bytes at `start`.
    pub crc: u32,
}

impl PageRecord {
    pub fn encode(self) -> [u8; PAGE_RECORD_SIZE] {
        let mut bytes = [0; PAGE_RECORD_SIZE];
        bytes[0..8].copy_from_slice(&self.start.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.len.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.crc.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.index.to_le_bytes());
        // bytes 20..24 stay zero (reserved).
        bytes
    }

    pub fn decode(bytes: &[u8; PAGE_RECORD_SIZE], at: u64) -> Result<Self> {
        if bytes[20..24] != [0; 4] {
            return Err(Fault::new(Code::Layout, "page record reserved bytes must be zero")
                .at(at + 20));
        }
        Ok(Self {
            start: u64::from_le_bytes(bytes[0..8].try_into().expect("fixed field")),
            len: u32::from_le_bytes(bytes[8..12].try_into().expect("fixed field")),
            crc: u32::from_le_bytes(bytes[12..16].try_into().expect("fixed field")),
            index: u32::from_le_bytes(bytes[16..20].try_into().expect("fixed field")),
        })
    }

    pub const fn end(self) -> Option<u64> {
        self.start.checked_add(self.len as u64)
    }

    pub fn relative_start(self, payload_start: u64) -> u64 {
        self.start - payload_start
    }

    /// Half-open row interval `[start_row, end_row)` whose fixed-stride bytes
    /// intersect this page inside a payload of `row_count` rows.
    pub fn covered_rows(self, payload_start: u64, stride: u32, row_count: u32) -> (u32, u32) {
        let stride = u64::from(stride);
        let relative_start = self.relative_start(payload_start);
        let relative_end = relative_start + u64::from(self.len);
        let first = (relative_start / stride) as u32;
        let last_exclusive = ((relative_end + stride - 1) / stride) as u32;
        (first.min(row_count), last_exclusive.min(row_count))
    }
}

/// Parsed and structurally validated page map for one paged group.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PagedMap {
    /// Absolute offset of the first row byte (legacy `first_row`).
    pub payload_start: u64,
    /// Total row-payload length in bytes (`rows * stride`).
    pub payload_len: u64,
    /// Writer's target page size (informational; actual extents are authoritative).
    pub page_size_hint: u32,
    /// Row stride in bytes, cross-checked against the group layout.
    pub stride: u32,
    /// CRC-32 of the channel descriptor table.
    pub descriptor_crc: u32,
    /// CRC-32 covering the page-table header prefix and every record.
    pub table_crc: u32,
    /// Absolute offset of the page-table header (at the end of the row payload).
    pub table_offset: u64,
    /// Pages in file order; their extents contiguously tile the row payload.
    pub pages: Vec<PageRecord>,
}

impl PagedMap {
    /// Page indices whose byte intervals intersect row `row`'s full stride.
    /// The result may contain one or more pages (two in the common case where a
    /// row crosses a page boundary).
    pub fn covering_pages(&self, row: u32) -> std::ops::Range<usize> {
        let stride = u64::from(self.stride);
        let row_start = u64::from(row) * stride;
        let row_end = row_start + stride;
        let pages = &self.pages;
        let first = pages.partition_point(|page| {
            let page_end = page.relative_start(self.payload_start) + u64::from(page.len);
            page_end <= row_start
        });
        let last = pages.partition_point(|page| {
            page.relative_start(self.payload_start) < row_end
        });
        first..last
    }
}

/// A maximal run of rows that could not be delivered because their required
/// pages were not all confirmable.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RowRangeRejection {
    pub group: u32,
    /// First row of the rejected run, inclusive.
    pub start_row: u32,
    /// One past the last rejected row.
    pub end_row: u32,
    /// Index of the page whose failure first blocked the run.
    pub page: u32,
    /// Integrity/layout fault anchored at the offending page or table.
    pub fault: Fault,
}

/// Result of scanning every page of a paged group during audit.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PageScan {
    pub total_pages: u32,
    pub bad_pages: u32,
    /// Rows whose complete page set was confirmed.
    pub confirmed_rows: u64,
    /// One rejection per unconfirmable page, mapped to its covered row range.
    pub ranges: Vec<RowRangeRejection>,
}

/// Number of page records needed for a payload of `payload_len` bytes with the
/// given target page size. Empty payloads use no pages (and still carry a table).
pub fn page_count(payload_len: u64, page_size: usize) -> u32 {
    if payload_len == 0 {
        0
    } else {
        ((payload_len - 1) / page_size as u64 + 1) as u32
    }
}

/// Total page-table size (header plus records) for `count` pages.
pub fn table_length(count: u32) -> usize {
    PAGE_TABLE_HEADER_SIZE + count as usize * PAGE_RECORD_SIZE
}

fn u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("fixed field"))
}

/// Parse and fully validate a page table read from disk.
///
/// `declared_table_crc` is the group-header/directory body CRC field, which the
/// writer sets to the table CRC so the directory binding covers attribution.
#[allow(clippy::too_many_arguments)]
pub fn parse_table(
    header: &[u8; PAGE_TABLE_HEADER_SIZE],
    records: &[u8],
    payload_start: u64,
    table_offset: u64,
    group_end: u64,
    rows: u32,
    stride: u32,
    descriptor_crc: u32,
    declared_table_crc: u32,
) -> Result<PagedMap> {
    let attribution_fault = |detail: &'static str, offset: u64| {
        Fault::new(Code::Integrity, format!("page attribution unconfirmed: {detail}")).at(offset)
    };
    if header[0..4] != PAGE_TABLE_MAGIC {
        return Err(Fault::new(Code::Layout, "invalid page table signature").at(table_offset));
    }
    let version = u32_le(header, 4);
    if version != PAGE_TABLE_VERSION {
        return Err(Fault::new(Code::Layout, format!("unsupported page table version {version}"))
            .at(table_offset + 4));
    }
    let count = u32_le(header, 8);
    let record_size = u32_le(header, 12) as usize;
    if record_size != PAGE_RECORD_SIZE {
        return Err(Fault::new(
            Code::Layout,
            format!("page record size {record_size} disagrees with {PAGE_RECORD_SIZE}"),
        )
        .at(table_offset + 12));
    }
    let page_size_hint = u32_le(header, 16);
    if page_size_hint == 0 {
        return Err(Fault::new(Code::Layout, "page size hint must be positive")
            .at(table_offset + 16));
    }
    let table_stride = u32_le(header, 20);
    if table_stride != stride {
        return Err(Fault::new(
            Code::Layout,
            "page table stride disagrees with group layout",
        )
        .at(table_offset + 20));
    }
    let payload_len_declared = u32_le(header, 24) as u64;
    let descriptor_crc_declared = u32_le(header, 28);
    let table_crc_stored = u32_le(header, 32);
    if header[36..40] != [0; 4] {
        return Err(Fault::new(Code::Layout, "page table reserved bytes must be zero")
            .at(table_offset + 36));
    }

    let payload_len = u64::from(rows) * u64::from(stride);
    if payload_len_declared != payload_len {
        return Err(Fault::new(
            Code::Layout,
            "page table payload length disagrees with row count and stride",
        )
        .at(table_offset + 24));
    }
    if table_offset != payload_start + payload_len {
        return Err(Fault::new(Code::Layout, "page table does not follow the row payload")
            .at(table_offset));
    }
    let expected_table_len = table_length(count);
    if records.len() != count as usize * PAGE_RECORD_SIZE {
        return Err(Fault::new(Code::Layout, "page record bytes disagree with page count")
            .at(table_offset + PAGE_TABLE_HEADER_SIZE as u64));
    }
    if table_offset + expected_table_len as u64 != group_end {
        return Err(Fault::new(
            Code::Layout,
            "page table must extend exactly to the end of its group interval",
        )
        .at(table_offset + 8));
    }

    if descriptor_crc_declared != descriptor_crc {
        return Err(attribution_fault(
            "channel descriptor CRC does not match the page table",
            table_offset + 28,
        ));
    }

    // The table CRC covers the header prefix through the descriptor CRC and all
    // records; the stored CRC field itself and the reserved tail are excluded.
    let mut table_checksum = Crc32::default();
    table_checksum.update(&header[..32]);
    table_checksum.update(records);
    if table_checksum.finish() != table_crc_stored {
        return Err(attribution_fault(
            "page table CRC mismatch (page attribution cannot be trusted)",
            table_offset + 32,
        ));
    }
    if table_crc_stored != declared_table_crc {
        return Err(attribution_fault(
            "page table CRC differs from the group/directory body CRC",
            table_offset + 24,
        ));
    }

    let mut pages = Vec::with_capacity(count as usize);
    let mut cursor = payload_start;
    for (position, chunk) in records.chunks_exact(PAGE_RECORD_SIZE).enumerate() {
        let record_at = table_offset + PAGE_TABLE_HEADER_SIZE as u64
            + (position * PAGE_RECORD_SIZE) as u64;
        let record = PageRecord::decode(chunk.try_into().expect("record is fixed size"), record_at)?;
        if record.index as usize != position {
            return Err(Fault::new(Code::Layout, "page records are not in index order")
                .at(record_at + 16));
        }
        if record.len == 0 {
            return Err(Fault::new(Code::Layout, "page record has zero length").at(record_at + 8));
        }
        if record.start != cursor {
            return Err(Fault::new(
                Code::Layout,
                "page extents do not tile the row payload contiguously",
            )
            .at(record_at));
        }
        let page_end = record.end().ok_or_else(|| {
            Fault::new(Code::Layout, "page extent overflows the file address space").at(record_at)
        })?;
        if page_end > table_offset {
            return Err(Fault::new(Code::Layout, "page data runs into the page table")
                .at(record_at + 8));
        }
        cursor = page_end;
        pages.push(record);
    }
    if cursor != table_offset {
        return Err(Fault::new(
            Code::Layout,
            "page extents do not cover the complete row payload",
        )
        .at(table_offset));
    }
    if payload_len == 0 && count != 0 {
        return Err(Fault::new(Code::Layout, "empty row payload must have no pages")
            .at(table_offset + 8));
    }

    Ok(PagedMap {
        payload_start,
        payload_len,
        page_size_hint,
        stride,
        descriptor_crc: descriptor_crc_declared,
        table_crc: table_crc_stored,
        table_offset,
        pages,
    })
}

/// Incrementally builds per-page CRC records while a writer streams row bytes.
/// The byte stream is the concatenation of encoded rows, so rows may freely
/// cross page boundaries.
pub struct PagePacer {
    page_size: usize,
    payload_start: u64,
    fed: u64,
    current_crc: Crc32,
    current_len: u32,
    current_start: u64,
    pages: Vec<PageRecord>,
}

impl PagePacer {
    pub fn new(page_size: usize, payload_start: u64) -> Result<Self> {
        if page_size == 0 {
            return Err(Fault::new(Code::Budget, "paged archive page size must be positive"));
        }
        Ok(Self {
            page_size,
            payload_start,
            fed: 0,
            current_crc: Crc32::default(),
            current_len: 0,
            current_start: payload_start,
            pages: Vec::new(),
        })
    }

    pub fn feed(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let room = self.page_size - self.current_len as usize;
            let take = room.min(bytes.len());
            let chunk = &bytes[..take];
            self.current_crc.update(chunk);
            self.current_len = self.current_len.saturating_add(take as u32);
            self.fed = self.fed.saturating_add(take as u64);
            bytes = &bytes[take..];
            if self.current_len as usize == self.page_size {
                self.pages.push(PageRecord {
                    index: self.pages.len() as u32,
                    start: self.current_start,
                    len: self.current_len,
                    crc: self.current_crc.finish(),
                });
                self.current_crc = Crc32::default();
                self.current_len = 0;
                self.current_start = self.payload_start + self.fed;
            }
        }
    }

    /// Flush the final partial page (if any) and return all records.
    pub fn finish(mut self) -> Vec<PageRecord> {
        if self.current_len > 0 {
            self.pages.push(PageRecord {
                index: self.pages.len() as u32,
                start: self.current_start,
                len: self.current_len,
                crc: self.current_crc.finish(),
            });
        }
        self.pages
    }
}

/// Encode the page-table header and record block. Returns the complete table
/// bytes and the table CRC stored in the header and copied to the group/directory
/// body CRC field.
pub fn encode_table(
    stride: u32,
    payload_len: u64,
    page_size_hint: u32,
    descriptor_crc: u32,
    records: &[PageRecord],
) -> (Vec<u8>, u32) {
    let count = records.len() as u32;
    let mut table = vec![0u8; table_length(count)];
    table[0..4].copy_from_slice(&PAGE_TABLE_MAGIC);
    table[4..8].copy_from_slice(&PAGE_TABLE_VERSION.to_le_bytes());
    table[8..12].copy_from_slice(&count.to_le_bytes());
    table[12..16].copy_from_slice(&(PAGE_RECORD_SIZE as u32).to_le_bytes());
    table[16..20].copy_from_slice(&page_size_hint.to_le_bytes());
    table[20..24].copy_from_slice(&stride.to_le_bytes());
    table[24..28].copy_from_slice(&(payload_len as u32).to_le_bytes());
    table[28..32].copy_from_slice(&descriptor_crc.to_le_bytes());
    // table[32..36] is the table CRC, filled below; table[36..40] stays zero.
    let mut record_bytes = Vec::with_capacity(count as usize * PAGE_RECORD_SIZE);
    for record in records {
        record_bytes.extend_from_slice(&record.encode());
    }
    let mut checksum = Crc32::default();
    checksum.update(&table[..32]);
    checksum.update(&record_bytes);
    let table_crc = checksum.finish();
    table[32..36].copy_from_slice(&table_crc.to_le_bytes());
    table[PAGE_TABLE_HEADER_SIZE..].copy_from_slice(&record_bytes);
    (table, table_crc)
}
