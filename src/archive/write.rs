use super::page::{self, encode_table, page_count, PagePacer};
use crate::index::DirectoryBuilder;
use crate::model::{Code, Fault, Group, Limits, Result, Version, Word};
use crate::wire::{
    encode_channel, encode_word, Crc32, Entry, FileHeader, GroupHeader, PageTag, CHANNEL_SIZE,
    ENTRY_SIZE, FILE_HEADER_SIZE, GROUP_HEADER_SIZE,
};
use std::io::{Seek, SeekFrom, Write};

struct Active {
    group: Group,
    header: GroupHeader,
    position: u64,
    row: Vec<u8>,
    checksum: Crc32,
    descriptor_crc: u32,
    pager: Option<PagePacer>,
}

pub struct ArchiveWriter<W> {
    output: W,
    version: Version,
    limits: Limits,
    page_size: Option<usize>,
    directory: DirectoryBuilder,
    active: Option<Active>,
    failed: bool,
}

impl<W: Write + Seek> ArchiveWriter<W> {
    /// Create a legacy archive whose groups use one whole-group body CRC.
    pub fn new(output: W, version: Version, limits: Limits) -> Result<Self> {
        Self::new_inner(output, version, limits, None)
    }

    /// Create an archive whose groups store rows in independently checksummed
    /// pages of roughly `page_size` payload bytes (final page may be shorter).
    pub fn new_paged(
        output: W,
        version: Version,
        limits: Limits,
        page_size: usize,
    ) -> Result<Self> {
        if page_size == 0 {
            return Err(Fault::new(Code::Budget, "paged page size must be positive"));
        }
        if page_size > u32::MAX as usize {
            return Err(Fault::new(Code::Budget, "paged page size exceeds u32 range"));
        }
        Self::new_inner(output, version, limits, Some(page_size))
    }

    fn new_inner(
        mut output: W,
        version: Version,
        limits: Limits,
        page_size: Option<usize>,
    ) -> Result<Self> {
        limits.validate()?;
        if output.seek(SeekFrom::End(0))? != 0 {
            return Err(Fault::new(Code::Conflict, "output stream must be empty"));
        }
        Limits::bound("file bytes", FILE_HEADER_SIZE as u64, limits.file_bytes)?;
        output.write_all(&[0; FILE_HEADER_SIZE])?;
        Ok(Self {
            output,
            version,
            limits,
            page_size,
            directory: DirectoryBuilder::default(),
            active: None,
            failed: false,
        })
    }

    pub fn begin(&mut self, group: Group) -> Result<()> {
        let group_id = group.id;
        self.do_begin(group)
            .map_err(|fault| fault.in_group(group_id))
    }

    fn do_begin(&mut self, group: Group) -> Result<()> {
        self.ensure_writable()?;
        if self.active.is_some() {
            return Err(Fault::new(Code::Conflict, "previous group must be closed"));
        }
        self.directory
            .check_group(group.id, group.parent, self.limits.depth)?;
        let total = self.directory.count() + 1;
        Limits::bound("groups", u64::from(total), u64::from(self.limits.groups))?;
        let page_tag = if self.page_size.is_some() {
            PageTag::Paged
        } else {
            PageTag::Whole
        };
        let header = GroupHeader {
            id: group.id,
            parent: group.parent,
            order: group.order,
            rows: 0,
            channels: group.layout.channels().len() as u16,
            shared_places: group.layout.check_version(self.version)?,
            stride: group.layout.stride(),
            crc: 0,
            page_tag,
        };
        // A paged group always appends at least the 40-byte table header, even
        // when it has zero rows and therefore zero page records.
        let initial_length = header.known_size()
            + if page_tag == PageTag::Paged {
                page::table_length(0) as u64
            } else {
                0
            };
        self.limits.group(initial_length, header.channels, 0)?;
        let position = self.directory.next_start();
        self.check_footprint(position, initial_length, total)?;
        let mut checksum = Crc32::default();
        let mut descriptor_checksum = Crc32::default();
        self.failed = true;
        self.output.write_all(&[0; GROUP_HEADER_SIZE])?;
        for &channel in group.layout.channels() {
            let bytes = encode_channel(channel, self.version);
            self.output.write_all(&bytes)?;
            checksum.update(&bytes);
            descriptor_checksum.update(&bytes);
        }
        let payload_start =
            position + GROUP_HEADER_SIZE as u64 + u64::from(header.channels) * CHANNEL_SIZE as u64;
        let pager = match self.page_size {
            Some(page_size) => Some(PagePacer::new(page_size, payload_start)?),
            None => None,
        };
        self.active = Some(Active {
            row: vec![0; header.stride as usize],
            group,
            header,
            position,
            checksum,
            descriptor_crc: descriptor_checksum.finish(),
            pager,
        });
        self.failed = false;
        Ok(())
    }

    pub fn row(&mut self, words: &[Word]) -> Result<()> {
        self.ensure_writable()?;
        let active = self
            .active
            .as_mut()
            .ok_or_else(|| Fault::new(Code::Conflict, "no group is open"))?;
        let id = active.group.id;
        let group_error = |fault: Fault| fault.in_group(id);
        let rows = active.header.rows + 1;
        let stride = u64::from(active.header.stride);
        let payload_bytes = u64::from(rows) * stride;
        let table_reserve = match &active.pager {
            Some(_) => page::table_length(page_count(payload_bytes, self.page_size.unwrap())) as u64,
            None => 0,
        };
        let size = GROUP_HEADER_SIZE as u64
            + u64::from(active.header.channels) * CHANNEL_SIZE as u64
            + payload_bytes
            + table_reserve;
        self.limits
            .group(size, active.header.channels, rows)
            .map_err(group_error)?;
        let directory_cost = u64::from(self.directory.count() + 1) * ENTRY_SIZE as u64;
        Limits::bound(
            "file bytes",
            active.position + size + directory_cost,
            self.limits.file_bytes,
        )
        .map_err(group_error)?;
        active
            .group
            .layout
            .validate_row(words)
            .map_err(group_error)?;
        let mut cursor = 0;
        for (&channel, &word) in active.group.layout.channels().iter().zip(words) {
            let end = cursor + usize::from(channel.width.bytes());
            encode_word(
                word,
                channel,
                active.header.order,
                &mut active.row[cursor..end],
            )
            .map_err(group_error)?;
            cursor = end;
        }
        self.failed = true;
        self.output.write_all(&active.row)?;
        active.checksum.update(&active.row);
        if let Some(pager) = active.pager.as_mut() {
            pager.feed(&active.row);
        }
        active.header.rows = rows;
        self.failed = false;
        Ok(())
    }

    pub fn end(&mut self) -> Result<()> {
        self.ensure_writable()?;
        let mut active = self
            .active
            .take()
            .ok_or_else(|| Fault::new(Code::Conflict, "no group is open"))?;
        let legacy_length = active.header.known_size();
        let entry_crc;
        let total_length;
        if let Some(pager) = active.pager.take() {
            let records = pager.finish();
            let page_size_hint = self.page_size.expect("paged writer has a page size") as u32;
            let payload_len = u64::from(active.header.rows) * u64::from(active.header.stride);
            let (table, table_crc) = encode_table(
                active.header.stride,
                payload_len,
                page_size_hint,
                active.descriptor_crc,
                &records,
            );
            entry_crc = table_crc;
            active.header.crc = table_crc;
            active.header.page_tag = PageTag::Paged;
            total_length = legacy_length + table.len() as u64;
            self.failed = true;
            // The output cursor is already at the end of the row payload.
            self.output.write_all(&table)?;
        } else {
            entry_crc = active.checksum.finish();
            active.header.crc = entry_crc;
            total_length = legacy_length;
        }
        let entry = Entry {
            id: active.group.id,
            parent: active.group.parent,
            start: active.position,
            length: total_length,
            rows: active.header.rows,
            channels: active.header.channels,
            order: active.group.order,
            crc: entry_crc,
        };
        self.failed = true;
        self.directory.add(entry, self.limits.depth)?;
        self.output.seek(SeekFrom::Start(active.position))?;
        self.output.write_all(&active.header.encode())?;
        self.output
            .seek(SeekFrom::Start(active.position + total_length))?;
        self.failed = false;
        Ok(())
    }

    pub fn finish(mut self) -> Result<W> {
        self.ensure_writable()?;
        if self.active.is_some() {
            return Err(Fault::new(
                Code::Conflict,
                "cannot publish while a group is open",
            ));
        }
        let count = self.directory.count();
        let directory_start = self.directory.next_start();
        let directory_length = u64::from(count) * ENTRY_SIZE as u64;
        let directory_crc = self.directory.write(&mut self.output)?;
        let header = FileHeader {
            version: self.version,
            count,
            directory_start,
            directory_length,
            directory_crc,
        };
        self.output.seek(SeekFrom::Start(0))?;
        self.output.write_all(&header.encode())?;
        self.output.flush()?;
        self.output
            .seek(SeekFrom::Start(directory_start + directory_length))?;
        Ok(self.output)
    }

    fn ensure_writable(&self) -> Result<()> {
        if self.failed {
            return Err(Fault::new(
                Code::Conflict,
                "writer was invalidated by a failed group write",
            ));
        }
        Ok(())
    }

    fn check_footprint(&self, start: u64, length: u64, count: u32) -> Result<()> {
        Limits::bound(
            "file bytes",
            start + length + u64::from(count) * ENTRY_SIZE as u64,
            self.limits.file_bytes,
        )
    }
}
