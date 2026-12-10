use crate::index::DirectoryBuilder;
use crate::model::{Code, Fault, Group, Limits, Result, Version, Word};
use crate::wire::{
    encode_channel, encode_word, CalibrationSeal, Crc32, Entry, FileHeader, GroupHeader,
    CHANNEL_SIZE, ENTRY_SIZE, FILE_HEADER_SIZE, GROUP_HEADER_SIZE,
};
use std::io::{Seek, SeekFrom, Write};

struct Active {
    group: Group,
    header: GroupHeader,
    position: u64,
    row: Vec<u8>,
    checksum: Crc32,
}

pub struct ArchiveWriter<W> {
    output: W,
    version: Version,
    limits: Limits,
    directory: DirectoryBuilder,
    active: Option<Active>,
    failed: bool,
}

impl<W: Write + Seek> ArchiveWriter<W> {
    pub fn new(mut output: W, version: Version, limits: Limits) -> Result<Self> {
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
        let header = GroupHeader {
            id: group.id,
            parent: group.parent,
            order: group.order,
            rows: 0,
            channels: group.layout.channels().len() as u16,
            shared_places: group.layout.check_version(self.version)?,
            stride: group.layout.stride(),
            crc: 0,
        };
        self.limits.group(header.known_size(), header.channels, 0)?;
        let position = self.directory.next_start();
        self.check_footprint(position, header.known_size(), total)?;
        let mut checksum = Crc32::default();
        self.failed = true;
        self.output.write_all(&[0; GROUP_HEADER_SIZE])?;
        for &channel in group.layout.channels() {
            let bytes = encode_channel(channel, self.version);
            self.output.write_all(&bytes)?;
            checksum.update(&bytes);
        }
        self.active = Some(Active {
            row: vec![0; header.stride as usize],
            group,
            header,
            position,
            checksum,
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
        let size = GROUP_HEADER_SIZE as u64
            + u64::from(active.header.channels) * CHANNEL_SIZE as u64
            + u64::from(rows) * stride;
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
        active.header.crc = active.checksum.finish();
        let length = active.header.known_size();
        let seal = if self.version.sealed() {
            CalibrationSeal::digest(&active.group.layout)
        } else {
            0
        };
        let entry = Entry {
            id: active.group.id,
            parent: active.group.parent,
            start: active.position,
            length,
            rows: active.header.rows,
            channels: active.header.channels,
            order: active.group.order,
            crc: active.header.crc,
            seal,
        };
        self.failed = true;
        self.directory.add(entry, self.limits.depth)?;
        self.output.seek(SeekFrom::Start(active.position))?;
        self.output.write_all(&active.header.encode())?;
        self.output
            .seek(SeekFrom::Start(active.position + length))?;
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
