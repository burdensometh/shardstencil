use super::{Code, Fault, Result};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub file_bytes: u64,
    pub group_bytes: u64,
    pub groups: u32,
    pub channels: u16,
    pub rows: u32,
    pub depth: u16,
    pub work_bytes: u64,
    pub page_bytes: usize,
    pub text_line_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            file_bytes: 1024 * 1024 * 1024,
            group_bytes: 32 * 1024 * 1024,
            groups: 16_384,
            channels: 256,
            rows: 4_000_000,
            depth: 32,
            work_bytes: 2 * 1024 * 1024 * 1024,
            page_bytes: 64 * 1024,
            text_line_bytes: 32 * 1024,
        }
    }
}

impl Limits {
    pub fn validate(self) -> Result<Self> {
        let ceilings = Self::default();
        if self.page_bytes == 0
            || self.page_bytes > ceilings.page_bytes
            || self.text_line_bytes == 0
            || self.text_line_bytes > ceilings.text_line_bytes
            || self.groups > ceilings.groups
            || self.file_bytes > ceilings.file_bytes
            || self.group_bytes > ceilings.group_bytes
            || self.channels > ceilings.channels
            || self.rows > ceilings.rows
            || self.depth > ceilings.depth
            || self.work_bytes > ceilings.work_bytes
        {
            return Err(Fault::new(
                Code::Budget,
                "limits exceed supported ceilings or require a nonzero buffer",
            ));
        }
        Ok(self)
    }

    pub fn bound(label: &str, actual: u64, limit: u64) -> Result<()> {
        if actual > limit {
            return Err(Fault::new(
                Code::Budget,
                format!("{label} {actual} exceeds limit {limit}"),
            ));
        }
        Ok(())
    }

    pub fn group(self, bytes: u64, channels: u16, rows: u32) -> Result<()> {
        Self::bound("group bytes", bytes, self.group_bytes)?;
        Self::bound("channels", u64::from(channels), u64::from(self.channels))?;
        Self::bound("rows", u64::from(rows), u64::from(self.rows))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Meter {
    pub physical_bytes: u64,
    pub read_calls: u64,
    pub seeks: u64,
    pub groups_verified: u64,
    pub rows_decoded: u64,
    pub words_decoded: u64,
    pub largest_read: usize,
}

impl Meter {
    pub fn charge(&mut self, bytes: usize, limit: u64) -> Result<()> {
        let updated = self.physical_bytes.saturating_add(bytes as u64);
        Limits::bound("read work", updated, limit)?;
        self.physical_bytes = updated;
        self.read_calls += 1;
        self.largest_read = self.largest_read.max(bytes);
        Ok(())
    }
}
