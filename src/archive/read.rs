use super::page::{
    self, PageScan, PagedMap, RowRangeRejection, PAGE_TABLE_HEADER_SIZE,
};
use super::input::Input;
use super::row::{decode_columns, Cell, DecodedRow};
use crate::index::Directory;
use crate::model::{Code, Fault, Group, Layout, Limits, Meter, Result, Selection, Version, Word};
use crate::wire::{
    decode_channel, Crc32, Entry, FileHeader, GroupHeader, PageTag, CHANNEL_SIZE,
    FILE_HEADER_SIZE, GROUP_HEADER_SIZE,
};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

pub struct Archive<R> {
    input: Input<R>,
    header: FileHeader,
    directory: Directory,
    page: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct VerifiedGroup {
    pub entry: Entry,
    pub specification: Group,
    pub first_row: u64,
    pub body: Body,
}

/// Integrity organization of a verified group body.
#[derive(Clone, Debug)]
pub enum Body {
    /// Legacy whole-group CRC; the complete payload was confirmed at open.
    Whole,
    /// Pages with independent CRCs and a CRC-protected attribution table.
    Paged(PagedMap),
}

impl Body {
    pub fn paged(&self) -> Option<&PagedMap> {
        match self {
            Self::Whole => None,
            Self::Paged(map) => Some(map),
        }
    }
}

impl Archive<File> {
    pub fn open(path: impl AsRef<Path>, limits: Limits) -> Result<Self> {
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(Fault::new(Code::Io, "archive input must be a regular file"));
        }
        Self::with_reader(file, limits)
    }
}

impl<R: Read + Seek> Archive<R> {
    pub fn with_reader(reader: R, limits: Limits) -> Result<Self> {
        let mut input = Input::new(reader, limits)?;
        let mut header = [0; FILE_HEADER_SIZE];
        input.read_at(0, &mut header)?;
        let header = FileHeader::decode(&header)?;
        let size = Directory::inspect_header(header, input.len(), limits)?;
        let mut bytes = vec![0; size];
        input.read_at(header.directory_start, &mut bytes)?;
        let directory = Directory::from_bytes(header, input.len(), &bytes, limits)?;
        Ok(Self {
            input,
            header,
            directory,
            page: vec![0; limits.page_bytes],
        })
    }

    pub const fn version(&self) -> Version {
        self.header.version
    }

    pub const fn file_size(&self) -> u64 {
        self.input.len()
    }

    pub const fn meter(&self) -> Meter {
        self.input.meter
    }

    pub const fn directory(&self) -> &Directory {
        &self.directory
    }

    pub fn group(&mut self, id: u32) -> Result<GroupReader<'_, R>> {
        let entry = self
            .directory
            .entry(id)
            .ok_or_else(|| Fault::new(Code::Selection, "requested group is absent").in_group(id))?;
        let group = self.verify(entry).map_err(|fault| fault.in_group(id))?;
        let row_size = group.specification.layout.stride() as usize;
        let page_states = match &group.body {
            Body::Whole => Vec::new(),
            Body::Paged(map) => vec![PageState::Unknown; map.pages.len()],
        };
        Ok(GroupReader {
            archive: self,
            group,
            row_bytes: vec![0; row_size],
            page_states,
        })
    }

    fn verify(&mut self, entry: Entry) -> Result<VerifiedGroup> {
        self.input
            .limits
            .group(entry.length, entry.channels, entry.rows)
            .map_err(|fault| fault.at(entry.start))?;
        let mut header = [0; GROUP_HEADER_SIZE];
        self.input.read_at(entry.start, &mut header)?;
        let header = GroupHeader::decode(&header, entry.start)?;
        header.check(entry, self.header.version)?;
        let mut checksum = Crc32::default();
        let layout = self.read_layout(entry, header, &mut checksum)?;
        let first_row = header.row_start(entry.start);
        let end = entry.end().expect("trusted directory extent");
        let body = match header.page_tag {
            PageTag::Whole => {
                self.check_payload(first_row, end, checksum, entry.crc)?;
                Body::Whole
            }
            PageTag::Paged => {
                // `checksum` has streamed every channel descriptor. Crc32 is Copy,
                // so finishing it here leaves the stream state untouched.
                let descriptor_crc = checksum.finish();
                let map = self.read_page_table(entry, &header, first_row, end, descriptor_crc)?;
                Body::Paged(map)
            }
        };
        let specification = Group::new(entry.id, entry.parent, entry.order, layout)?;
        self.input.meter.groups_verified += 1;
        Ok(VerifiedGroup {
            entry,
            specification,
            first_row,
            body,
        })
    }

    fn read_layout(
        &mut self,
        entry: Entry,
        header: GroupHeader,
        checksum: &mut Crc32,
    ) -> Result<Layout> {
        let mut channels = Vec::with_capacity(usize::from(header.channels));
        let mut ids = BTreeSet::new();
        let mut section = [0; CHANNEL_SIZE];
        let mut position = entry.start + GROUP_HEADER_SIZE as u64;
        for _ in 0..header.channels {
            self.input.read_at(position, &mut section)?;
            checksum.update(&section);
            let channel = decode_channel(&section, self.version(), header.shared_places, position)?;
            if !ids.insert(channel.id) {
                return Err(
                    Fault::new(Code::Layout, format!("repeated channel {}", channel.id))
                        .at(position),
                );
            }
            channels.push(channel);
            position += CHANNEL_SIZE as u64;
        }
        let layout = Layout::new(channels)?;
        if layout.stride() != header.stride {
            return Err(
                Fault::new(Code::Layout, "declared stride differs from channel widths")
                    .at(entry.start + 20),
            );
        }
        Ok(layout)
    }

    fn check_payload(
        &mut self,
        start: u64,
        end: u64,
        mut checksum: Crc32,
        expected: u32,
    ) -> Result<()> {
        let mut cursor = start;
        while cursor < end {
            let size = (end - cursor).min(self.page.len() as u64) as usize;
            let page = &mut self.page[..size];
            self.input.read_at(cursor, page)?;
            checksum.update(page);
            cursor += size as u64;
        }
        if checksum.finish() != expected {
            return Err(Fault::new(
                Code::Integrity,
                "group body CRC mismatch (precise differing byte unknown)",
            )
            .at(start));
        }
        Ok(())
    }

    /// Read and validate the tail page table of a paged group. The table's own
    /// CRC and structural tiling establish the basis for page attribution.
    fn read_page_table(
        &mut self,
        entry: Entry,
        header: &GroupHeader,
        first_row: u64,
        end: u64,
        descriptor_crc: u32,
    ) -> Result<PagedMap> {
        let payload_len = u64::from(header.rows) * u64::from(header.stride);
        let table_offset = first_row.checked_add(payload_len).ok_or_else(|| {
            Fault::new(Code::Layout, "row payload extent overflows address space")
                .at(first_row)
        })?;
        let mut table_header = [0; PAGE_TABLE_HEADER_SIZE];
        self.input.read_at(table_offset, &mut table_header)?;
        let count = u32::from_le_bytes(table_header[8..12].try_into().expect("fixed field"));
        let record_bytes = count as usize * page::PAGE_RECORD_SIZE;
        let table_total = PAGE_TABLE_HEADER_SIZE + record_bytes;
        let table_region = end.checked_sub(table_offset).ok_or_else(|| {
            Fault::new(Code::Layout, "page table starts outside its group interval")
                .at(table_offset)
        })?;
        // Bound the allocation by the trusted group extent (itself capped by
        // the group byte limit) before touching the record area.
        if table_total as u64 != table_region {
            return Err(Fault::new(
                Code::Layout,
                "page table length disagrees with the group tail interval",
            )
            .at(table_offset + 8));
        }
        let mut records = vec![0u8; record_bytes];
        if record_bytes != 0 {
            self.input.read_at(
                table_offset + PAGE_TABLE_HEADER_SIZE as u64,
                &mut records,
            )?;
        }
        page::parse_table(
            &table_header,
            &records,
            first_row,
            table_offset,
            end,
            header.rows,
            header.stride,
            descriptor_crc,
            header.crc,
        )
        .map_err(|fault| fault.in_group(entry.id))
    }
}

pub struct GroupReader<'a, R> {
    archive: &'a mut Archive<R>,
    group: VerifiedGroup,
    row_bytes: Vec<u8>,
    page_states: Vec<PageState>,
}

#[derive(Clone, Debug)]
enum PageState {
    Unknown,
    Good,
    Bad(Fault),
}

impl<R: Read + Seek> GroupReader<'_, R> {
    pub const fn metadata(&self) -> &VerifiedGroup {
        &self.group
    }

    pub fn raw_row(&mut self, row: u32) -> Result<Vec<Word>> {
        let columns: Vec<usize> = (0..self.group.specification.layout.channels().len()).collect();
        Ok(self
            .row(row, &columns)?
            .cells
            .into_iter()
            .map(|cell| cell.raw)
            .collect())
    }

    pub fn row(&mut self, row: u32, columns: &[usize]) -> Result<DecodedRow> {
        let id = self.group.entry.id;
        if row >= self.group.entry.rows {
            return Err(Fault::new(Code::Selection, "requested row is absent").in_group(id));
        }
        // The integrity gate covers the COMPLETE row stride, independent of the
        // projected columns: selecting one channel still requires every page the
        // whole row touches to be confirmable.
        if self.group.body.paged().is_some() {
            for index in self.covering_pages(row) {
                if let Some(fault) = self.ensure_page(index)? {
                    return Err(fault);
                }
            }
        }
        let start = self.group.first_row + u64::from(row) * self.row_bytes.len() as u64;
        let geometry = &self.group.specification;
        self.archive
            .input
            .read_at(start, &mut self.row_bytes)
            .map_err(|fault| fault.in_group(id))?;
        let cells = decode_columns(geometry, columns, &self.row_bytes, start)
            .map_err(|fault| fault.in_group(id))?;
        self.archive.input.meter.rows_decoded += 1;
        self.archive.input.meter.words_decoded += cells.len() as u64;
        Ok(DecodedRow {
            group: id,
            row,
            cells,
        })
    }

    /// Stream-verify one page against its independent CRC.
    ///
    /// Returns `Ok(Some(fault))` when the page CRC fails (the failure is cached
    /// so later rows reuse the verdict); `Ok(None)` when the page is good.
    /// Underlying I/O or budget errors propagate immediately.
    fn ensure_page(&mut self, index: usize) -> Result<Option<Fault>> {
        let Some(map) = self.group.body.paged() else {
            return Ok(None);
        };
        let state = self.page_states[index].clone();
        match state {
            PageState::Good => Ok(None),
            PageState::Bad(fault) => Ok(Some(fault)),
            PageState::Unknown => {
                let record = map.pages[index];
                let mut checksum = Crc32::default();
                let mut cursor = record.start;
                let mut remaining = u64::from(record.len);
                while remaining > 0 {
                    let size = (remaining as usize).min(self.archive.page.len());
                    let buffer = &mut self.archive.page[..size];
                    self.archive.input.read_at(cursor, buffer)?;
                    checksum.update(buffer);
                    cursor += size as u64;
                    remaining -= size as u64;
                }
                if checksum.finish() == record.crc {
                    self.page_states[index] = PageState::Good;
                    Ok(None)
                } else {
                    let fault = Fault::new(
                        Code::Integrity,
                        format!(
                            "page {} CRC mismatch: its independent integrity could not be confirmed",
                            record.index
                        ),
                    )
                    .at(record.start)
                    .in_group(self.group.entry.id);
                    self.page_states[index] = PageState::Bad(fault.clone());
                    Ok(Some(fault))
                }
            }
        }
    }

    /// All page indices covering the full byte interval of `row`.
    fn covering_pages(&self, row: u32) -> std::ops::Range<usize> {
        let Some(map) = self.group.body.paged() else {
            return 0..0;
        };
        map.covering_pages(row)
    }

    /// Verify every page and summarize confirmed rows and per-page ranges.
    pub fn scan_page_ranges(&mut self) -> Result<PageScan> {
        let Some(map) = self.group.body.paged().cloned() else {
            return Ok(PageScan {
                total_pages: 0,
                bad_pages: 0,
                confirmed_rows: u64::from(self.group.entry.rows),
                ranges: Vec::new(),
            });
        };
        let row_count = self.group.entry.rows;
        let mut ranges = Vec::new();
        let mut blocked: Vec<(u32, u32)> = Vec::new();
        for index in 0..map.pages.len() {
            if let Some(fault) = self.ensure_page(index)? {
                let record = map.pages[index];
                let (start, end) =
                    record.covered_rows(map.payload_start, map.stride, row_count);
                let annotated = annotate_range(
                    fault,
                    start,
                    end,
                    record.index,
                    "rows covered by this page",
                );
                ranges.push(RowRangeRejection {
                    group: self.group.entry.id,
                    start_row: start,
                    end_row: end,
                    page: record.index,
                    fault: annotated,
                });
                if start < end {
                    blocked.push((start, end));
                }
            }
        }
        blocked.sort_unstable();
        let mut blocked_rows = 0u64;
        let mut current: Option<(u32, u32)> = None;
        for (start, end) in blocked {
            match current {
                None => current = Some((start, end)),
                Some((cur_start, cur_end)) if start <= cur_end => {
                    current = Some((cur_start, cur_end.max(end)));
                }
                Some((cur_start, cur_end)) => {
                    blocked_rows += u64::from(cur_end - cur_start);
                    current = Some((start, end));
                }
            }
        }
        if let Some((start, end)) = current {
            blocked_rows += u64::from(end - start);
        }
        Ok(PageScan {
            total_pages: map.pages.len() as u32,
            bad_pages: ranges.len() as u32,
            confirmed_rows: u64::from(row_count) - blocked_rows,
            ranges,
        })
    }

    pub fn visit(
        &mut self,
        selection: &Selection,
        consume: impl FnMut(DecodedRow) -> Result<()>,
    ) -> Result<()> {
        self.visit_ranges(selection, consume)?;
        Ok(())
    }

    /// Visit selected rows, delivering only rows whose complete page set is
    /// confirmed. Consecutive undeliverable rows are coalesced into returned
    /// [`RowRangeRejection`]s; good rows are handed to `consume` with their
    /// original group row number, physical offsets and exact cells.
    pub fn visit_ranges(
        &mut self,
        selection: &Selection,
        mut consume: impl FnMut(DecodedRow) -> Result<()>,
    ) -> Result<Vec<RowRangeRejection>> {
        let columns = selection.columns(&self.group.specification.layout);
        if columns.is_empty() {
            return Ok(Vec::new());
        }
        let rows = selection.rows.within(self.group.entry.rows);
        let stride = self.row_bytes.len();
        let id = self.group.entry.id;

        // Legacy encoding: the whole-group CRC was confirmed at open, so the
        // original buffered batch path is exact and unchanged.
        if self.group.body.paged().is_none() {
            if stride > self.archive.page.len() {
                for row in rows {
                    consume(self.row(row, &columns)?)?;
                }
                return Ok(Vec::new());
            }
            let geometry = &self.group.specification;
            let batch_size = (self.archive.page.len() / stride) as u32;
            let mut cursor = rows.start;
            while cursor < rows.end {
                let count = batch_size.min(rows.end - cursor);
                let start = self.group.first_row + u64::from(cursor) * stride as u64;
                let page = &mut self.archive.page[..count as usize * stride];
                self.archive
                    .input
                    .read_at(start, page)
                    .map_err(|fault| fault.in_group(id))?;
                for (position, bytes) in page.chunks_exact(stride).enumerate() {
                    let row = cursor + position as u32;
                    let at = start + (position * stride) as u64;
                    let cells = decode_columns(geometry, &columns, bytes, at)
                        .map_err(|fault| fault.in_group(id))?;
                    self.archive.input.meter.rows_decoded += 1;
                    self.archive.input.meter.words_decoded += cells.len() as u64;
                    consume(DecodedRow {
                        group: id,
                        row,
                        cells,
                    })?;
                }
                cursor += count;
            }
            return Ok(Vec::new());
        }

        // Paged encoding: gate every row on all pages of its full stride.
        let mut rejections = Vec::new();
        let row_end = rows.end;
        let mut run_start: Option<u32> = None;
        let mut run_fault: Option<Fault> = None;
        let mut run_page = 0u32;
        for row in rows {
            let mut blocked: Option<(Fault, u32)> = None;
            for index in self.covering_pages(row) {
                if let Some(fault) = self.ensure_page(index)? {
                    let page_index = self.group.body.paged().expect("paged body").pages[index].index;
                    blocked = Some((fault, page_index));
                    break;
                }
            }
            match blocked {
                Some((fault, page)) => {
                    if run_start.is_none() {
                        run_start = Some(row);
                        run_fault = Some(fault);
                        run_page = page;
                    }
                }
                None => {
                    if let Some(start) = run_start.take() {
                        let fault = run_fault.take().expect("run fault");
                        rejections.push(RowRangeRejection {
                            group: id,
                            start_row: start,
                            end_row: row,
                            page: run_page,
                            fault: annotate_range(fault, start, row, run_page, "undeliverable row run"),
                        });
                    }
                    consume(self.row(row, &columns)?)?;
                }
            }
        }
        if let Some(start) = run_start.take() {
            let fault = run_fault.expect("run fault");
            rejections.push(RowRangeRejection {
                group: id,
                start_row: start,
                end_row: row_end,
                page: run_page,
                fault: annotate_range(
                    fault,
                    start,
                    row_end,
                    run_page,
                    "undeliverable row run",
                ),
            });
        }
        Ok(rejections)
    }

    pub fn measure_word(&mut self, row: u32, column: usize) -> Result<(Cell, Vec<u8>)> {
        let cell = self.row(row, &[column])?.cells[0];
        let shift = self
            .group
            .specification
            .layout
            .offset(column)
            .expect("decoded column") as usize;
        let length = usize::from(cell.channel.width.bytes());
        Ok((cell, self.row_bytes[shift..shift + length].to_vec()))
    }
}

fn annotate_range(fault: Fault, start: u32, end: u32, page: u32, context: &str) -> Fault {
    Fault {
        code: fault.code,
        offset: fault.offset,
        group: fault.group,
        line: fault.line,
        detail: format!(
            "{context} rows {start}..{end} (page {page}): {}",
            fault.detail
        ),
    }
}
