use super::Hierarchy;
use crate::model::{Code, Fault, Limits, Result, Scope, Version};
use crate::wire::{Crc32, Entry, FileHeader, ENTRY_SIZE, FILE_HEADER_SIZE, GROUP_HEADER_SIZE};
use std::io::Write;

#[derive(Debug)]
pub struct Directory {
    entries: Vec<Entry>,
    hierarchy: Hierarchy,
}

impl Directory {
    pub fn inspect_header(header: FileHeader, len: u64, limits: Limits) -> Result<usize> {
        // Count is checked before allocation or conversion into host sizes.
        Limits::bound("file bytes", len, limits.file_bytes)?;
        Limits::bound(
            "directory entries",
            u64::from(header.count),
            u64::from(limits.groups),
        )
        .map_err(|fault| fault.at(4))?;
        let expected = u64::from(header.count) * ENTRY_SIZE as u64;
        if header.directory_length != expected {
            return Err(
                Fault::new(Code::Directory, "directory length does not match count").at(16),
            );
        }
        if header.directory_start < FILE_HEADER_SIZE as u64 {
            return Err(
                Fault::new(Code::Directory, "directory does not terminate at file end").at(8),
            );
        }
        let directory_end = header
            .directory_start
            .checked_add(expected)
            .ok_or_else(|| Fault::new(Code::Directory, "directory extent overflows").at(8))?;
        if header.version == Version::V3 {
            // The stencil section follows the directory and runs to file end.
            if header.stencil_start() != directory_end {
                return Err(Fault::new(
                    Code::Directory,
                    "stencil section must begin immediately after the directory",
                )
                .at(8));
            }
            if header.stencil_start() >= len {
                return Err(Fault::new(
                    Code::Directory,
                    "archive ends before the stencil section",
                )
                .at(8));
            }
        } else if directory_end != len {
            return Err(
                Fault::new(Code::Directory, "directory does not terminate at file end").at(8),
            );
        }
        Ok(expected as usize)
    }

    pub fn from_bytes(
        header: FileHeader,
        actual_length: u64,
        raw: &[u8],
        limits: Limits,
    ) -> Result<Self> {
        let expected = Self::inspect_header(header, actual_length, limits)?;
        if raw.len() != expected || Crc32::digest(raw) != header.directory_crc {
            return Err(Fault::new(Code::Directory, "unconfirmed directory bytes")
                .at(header.directory_start));
        }
        let mut builder = DirectoryBuilder::default();
        for (position, piece) in raw.chunks_exact(ENTRY_SIZE).enumerate() {
            let offset = header.directory_start + (position * ENTRY_SIZE) as u64;
            let entry = Entry::decode(piece.try_into().expect("directory record"), offset)?;
            builder
                .add(entry, limits.depth)
                .map_err(|fault| fault.at(offset))?;
            if builder.next_start() > header.directory_start {
                return Err(
                    Fault::new(Code::Directory, "group crosses directory start").at(offset + 16)
                );
            }
        }
        if builder.next_start() != header.directory_start {
            return Err(
                Fault::new(Code::Directory, "unclaimed bytes before directory")
                    .at(builder.next_start()),
            );
        }
        Ok(builder.finish())
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn entry(&self, group: u32) -> Option<Entry> {
        self.hierarchy
            .position(group)
            .map(|position| self.entries[position])
    }

    pub fn select(&self, scope: Scope) -> Result<Vec<Entry>> {
        let positions = self
            .hierarchy
            .ordered_positions(scope, self.entries.len())?;
        Ok(positions
            .into_iter()
            .map(|position| self.entries[position])
            .collect())
    }

    pub fn path(&self, group: u32) -> Option<Vec<u32>> {
        self.hierarchy.path(group)
    }
}

#[derive(Default)]
pub struct DirectoryBuilder {
    entries: Vec<Entry>,
    hierarchy: Hierarchy,
}

impl DirectoryBuilder {
    pub fn next_start(&self) -> u64 {
        self.entries
            .last()
            .and_then(|entry| entry.end())
            .unwrap_or(FILE_HEADER_SIZE as u64)
    }

    pub fn add(&mut self, entry: Entry, depth: u16) -> Result<()> {
        if entry.length < GROUP_HEADER_SIZE as u64
            || entry.start != self.next_start()
            || entry.end().is_none()
        {
            return Err(Fault::new(
                Code::Directory,
                "group does not cover its next physical interval",
            )
            .in_group(entry.id));
        }
        self.hierarchy.insert(entry.id, entry.parent, depth)?;
        self.entries.push(entry);
        Ok(())
    }

    pub fn count(&self) -> u32 {
        self.entries.len() as u32
    }

    pub fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.entries.iter().map(|entry| entry.id)
    }

    pub fn check_group(&self, id: u32, parent: Option<u32>, depth: u16) -> Result<()> {
        self.hierarchy.depth_for(id, parent, depth)?;
        Ok(())
    }

    pub fn write(&self, mut output: impl Write) -> Result<u32> {
        let mut checksum = Crc32::default();
        for entry in &self.entries {
            let bytes = entry.encode();
            output.write_all(&bytes)?;
            checksum.update(&bytes);
        }
        Ok(checksum.finish())
    }

    pub fn finish(self) -> Directory {
        Directory {
            entries: self.entries,
            hierarchy: self.hierarchy,
        }
    }
}
