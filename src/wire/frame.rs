use super::bytes::{order_code, parent_id, put, require_zero, u16_at, u32_at, u64_at, word_order};
use super::{channel_size, Crc32};
use crate::model::{Code, Fault, Order, Result, Version};

pub const FILE_HEADER_SIZE: usize = 40;
pub const ENTRY_SIZE: usize = 40;
pub const GROUP_HEADER_SIZE: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileHeader {
    pub version: Version,
    pub count: u32,
    pub directory_start: u64,
    pub directory_length: u64,
    pub directory_crc: u32,
}

impl FileHeader {
    pub fn encode(self) -> [u8; FILE_HEADER_SIZE] {
        let mut bytes = [0; FILE_HEADER_SIZE];
        let magic = match self.version {
            Version::V1 => b"SSW1",
            Version::V2 => b"SSW2",
        };
        put(&mut bytes, 0, magic);
        put(&mut bytes, 4, &self.count.to_le_bytes());
        put(&mut bytes, 8, &self.directory_start.to_le_bytes());
        put(&mut bytes, 16, &self.directory_length.to_le_bytes());
        put(&mut bytes, 24, &self.directory_crc.to_le_bytes());
        let checksum = Crc32::digest(&bytes[..32]);
        put(&mut bytes, 32, &checksum.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8; FILE_HEADER_SIZE]) -> Result<Self> {
        let version = match &bytes[..4] {
            b"SSW1" => Version::V1,
            b"SSW2" => Version::V2,
            _ => return Err(Fault::new(Code::FileHeader, "unrecognized format signature").at(0)),
        };
        if Crc32::digest(&bytes[..32]) != u32_at(bytes, 32) {
            return Err(Fault::new(Code::FileHeader, "header CRC mismatch").at(32));
        }
        require_zero(&bytes[28..32], Code::FileHeader, 28)?;
        require_zero(&bytes[36..40], Code::FileHeader, 36)?;
        Ok(Self {
            version,
            count: u32_at(bytes, 4),
            directory_start: u64_at(bytes, 8),
            directory_length: u64_at(bytes, 16),
            directory_crc: u32_at(bytes, 24),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Entry {
    pub id: u32,
    pub parent: Option<u32>,
    pub start: u64,
    pub length: u64,
    pub rows: u32,
    pub channels: u16,
    pub order: Order,
    pub crc: u32,
}

impl Entry {
    pub fn encode(self) -> [u8; ENTRY_SIZE] {
        let mut bytes = [0; ENTRY_SIZE];
        put(&mut bytes, 0, &self.id.to_le_bytes());
        put(&mut bytes, 4, &self.parent.unwrap_or(0).to_le_bytes());
        put(&mut bytes, 8, &self.start.to_le_bytes());
        put(&mut bytes, 16, &self.length.to_le_bytes());
        put(&mut bytes, 24, &self.rows.to_le_bytes());
        put(&mut bytes, 28, &self.channels.to_le_bytes());
        bytes[30] = order_code(self.order);
        put(&mut bytes, 32, &self.crc.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8; ENTRY_SIZE], at: u64) -> Result<Self> {
        require_zero(&bytes[31..32], Code::Directory, at + 31)?;
        require_zero(&bytes[36..40], Code::Directory, at + 36)?;
        Ok(Self {
            id: u32_at(bytes, 0),
            parent: parent_id(u32_at(bytes, 4)),
            start: u64_at(bytes, 8),
            length: u64_at(bytes, 16),
            rows: u32_at(bytes, 24),
            channels: u16_at(bytes, 28),
            order: word_order(bytes[30], Code::Directory, at + 30)?,
            crc: u32_at(bytes, 32),
        })
    }

    pub fn end(self) -> Option<u64> {
        self.start.checked_add(self.length)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GroupHeader {
    pub id: u32,
    pub parent: Option<u32>,
    pub rows: u32,
    pub channels: u16,
    pub order: Order,
    pub shared_places: u8,
    pub stride: u32,
    pub crc: u32,
    /// Byte 28 is one when channel descriptors carry reserved failure codes,
    /// extending each descriptor by `CHANNEL_RESERVED_SIZE` bytes. Legacy
    /// archives leave it zero and use the base descriptor layout.
    pub extended: bool,
}

impl GroupHeader {
    pub fn encode(self) -> [u8; GROUP_HEADER_SIZE] {
        let mut bytes = [0; GROUP_HEADER_SIZE];
        put(&mut bytes, 0, b"GRP!");
        put(&mut bytes, 4, &self.id.to_le_bytes());
        put(&mut bytes, 8, &self.parent.unwrap_or(0).to_le_bytes());
        put(&mut bytes, 12, &self.rows.to_le_bytes());
        put(&mut bytes, 16, &self.channels.to_le_bytes());
        bytes[18] = order_code(self.order);
        bytes[19] = self.shared_places;
        put(&mut bytes, 20, &self.stride.to_le_bytes());
        put(&mut bytes, 24, &self.crc.to_le_bytes());
        bytes[28] = u8::from(self.extended);
        bytes
    }

    pub fn decode(bytes: &[u8; GROUP_HEADER_SIZE], start: u64) -> Result<Self> {
        if &bytes[..4] != b"GRP!" {
            return Err(Fault::new(Code::GroupHeader, "invalid group signature").at(start));
        }
        let extended = match bytes[28] {
            0 => false,
            1 => true,
            _ => {
                return Err(Fault::new(
                    Code::GroupHeader,
                    "invalid reserved-code layout flag",
                )
                .at(start + 28))
            }
        };
        require_zero(&bytes[29..32], Code::GroupHeader, start + 29)?;
        Ok(Self {
            id: u32_at(bytes, 4),
            parent: parent_id(u32_at(bytes, 8)),
            rows: u32_at(bytes, 12),
            channels: u16_at(bytes, 16),
            order: word_order(bytes[18], Code::GroupHeader, start + 18)?,
            shared_places: bytes[19],
            stride: u32_at(bytes, 20),
            crc: u32_at(bytes, 24),
            extended,
        })
    }

    pub fn row_start(self, group_start: u64) -> u64 {
        group_start
            + GROUP_HEADER_SIZE as u64
            + u64::from(self.channels) * self.channel_size() as u64
    }

    pub fn known_size(self) -> u64 {
        self.row_start(0) + u64::from(self.rows) * u64::from(self.stride)
    }

    pub const fn channel_size(self) -> usize {
        channel_size(self.extended)
    }

    pub fn check(self, entry: Entry, version: Version) -> Result<()> {
        let fault = |code, detail, displacement| {
            Fault::new(code, detail)
                .in_group(entry.id)
                .at(entry.start + displacement)
        };
        for (matches, label, displacement) in [
            (self.id == entry.id, "group id", 4),
            (self.parent == entry.parent, "parent id", 8),
            (self.rows == entry.rows, "row count", 12),
            (self.channels == entry.channels, "channel count", 16),
            (self.order == entry.order, "word order", 18),
            (self.crc == entry.crc, "body CRC", 24),
        ] {
            if !matches {
                return Err(fault(Code::GroupHeader, label, displacement));
            }
        }
        let valid_scale = match version {
            Version::V1 => self.shared_places <= 18,
            Version::V2 => self.shared_places == 0,
        };
        if !valid_scale {
            return Err(fault(Code::Scale, "invalid group scale", 19));
        }
        // The width sum also bounds subsequent size arithmetic.
        if self.channels == 0
            || !(u32::from(self.channels)..=u32::from(self.channels) * 8).contains(&self.stride)
        {
            return Err(fault(
                Code::Layout,
                "stride outside channel width bounds",
                20,
            ));
        }
        if self.known_size() != entry.length {
            return Err(fault(
                Code::Layout,
                "group size disagrees with trusted interval",
                20,
            ));
        }
        Ok(())
    }
}
