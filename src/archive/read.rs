use super::input::Input;
use super::row::{decode_columns, Cell, DecodedRow};
use crate::index::Directory;
use crate::model::{Code, Fault, Group, Layout, Limits, Meter, Result, Selection, Version, Word};
use crate::wire::{
    decode_channel, Crc32, Entry, FileHeader, GroupHeader, StencilRegistry, CHANNEL_SIZE,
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
    stencils: StencilRegistry,
    page: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct VerifiedGroup {
    pub entry: Entry,
    pub specification: Group,
    pub first_row: u64,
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
        let stencils = read_stencils(&mut input, header, &directory)?;
        Ok(Self {
            input,
            header,
            directory,
            stencils,
            page: vec![0; limits.page_bytes],
        })
    }

    pub const fn stencils(&self) -> &StencilRegistry {
        &self.stencils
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
        Ok(GroupReader {
            archive: self,
            group,
            row_bytes: vec![0; row_size],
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
        self.check_payload(first_row, end, checksum, entry.crc)?;
        let specification = Group::new(entry.id, entry.parent, entry.order, layout)?;
        self.input.meter.groups_verified += 1;
        Ok(VerifiedGroup {
            entry,
            specification,
            first_row,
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
}

pub struct GroupReader<'a, R> {
    archive: &'a mut Archive<R>,
    group: VerifiedGroup,
    row_bytes: Vec<u8>,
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

    pub fn visit(
        &mut self,
        selection: &Selection,
        mut consume: impl FnMut(DecodedRow) -> Result<()>,
    ) -> Result<()> {
        let columns = selection.columns(&self.group.specification.layout);
        if columns.is_empty() {
            return Ok(());
        }
        let rows = selection.rows.within(self.group.entry.rows);
        let stride = self.row_bytes.len();
        if stride > self.archive.page.len() {
            for row in rows {
                consume(self.row(row, &columns)?)?;
            }
            return Ok(());
        }
        let id = self.group.entry.id;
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
        Ok(())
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

fn read_stencils<R: Read + Seek>(
    input: &mut Input<R>,
    header: FileHeader,
    directory: &Directory,
) -> Result<StencilRegistry> {
    if header.version != Version::V3 {
        return Ok(StencilRegistry::default());
    }
    let stencil_start = header.stencil_start();
    let end = input.len();
    let length = end.checked_sub(stencil_start).ok_or_else(|| {
        Fault::new(Code::Directory, "stencil section starts beyond the file").at(stencil_start)
    })?;
    let mut bytes = vec![0u8; usize::try_from(length).map_err(|_| {
        Fault::new(Code::Directory, "stencil section is too large to decode").at(stencil_start)
    })?];
    input.read_at(stencil_start, &mut bytes)?;
    let registry = StencilRegistry::decode(&bytes, stencil_start)?;
    // Every stencil must name a group the directory knows; an orphan record
    // would describe an origin that cannot belong to this archive.
    for record in registry.iter() {
        if directory.entry(record.group).is_none() {
            return Err(Fault::new(
                Code::Directory,
                format!("stencil names unknown group {}", record.group),
            )
            .in_group(record.group)
            .at(stencil_start));
        }
    }
    Ok(registry)
}
