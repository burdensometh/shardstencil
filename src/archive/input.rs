use crate::model::{Code, Fault, Limits, Meter, Result};
use std::io::{ErrorKind, Read, Seek, SeekFrom};

pub struct Input<R> {
    reader: R,
    pos: u64,
    len: u64,
    pub(crate) limits: Limits,
    pub(crate) meter: Meter,
}

impl<R: Read + Seek> Input<R> {
    pub fn new(mut reader: R, limits: Limits) -> Result<Self> {
        let limits = limits.validate()?;
        let len = reader.seek(SeekFrom::End(0))?;
        Limits::bound("file bytes", len, limits.file_bytes)?;
        Ok(Self {
            reader,
            pos: len,
            len,
            limits,
            meter: Meter {
                seeks: 1,
                ..Meter::default()
            },
        })
    }

    pub const fn len(&self) -> u64 {
        self.len
    }

    pub const fn limits(&self) -> Limits {
        self.limits
    }

    pub const fn meter(&self) -> Meter {
        self.meter
    }

    pub fn note_decoded(&mut self, rows: u64, words: u64) {
        self.meter.rows_decoded += rows;
        self.meter.words_decoded += words;
    }

    pub fn read_at(&mut self, start: u64, output: &mut [u8]) -> Result<()> {
        let length = output.len() as u64;
        if start > self.len || length > self.len - start {
            return Err(
                Fault::new(Code::Truncated, "input ends inside requested extent")
                    .at(self.len.min(start)),
            );
        }
        if length == 0 {
            return Ok(());
        }
        let projected = self.meter.physical_bytes.saturating_add(length);
        Limits::bound("read work", projected, self.limits.work_bytes)
            .map_err(|fault| Fault::new(Code::WorkBudget, fault.detail).at(start))?;
        if self.pos != start {
            self.meter.seeks += 1;
            self.pos = self
                .reader
                .seek(SeekFrom::Start(start))
                .map_err(|e| Fault::from(e).at(start))?;
            if self.pos != start {
                return Err(
                    Fault::new(Code::Io, "input seek landed at a different offset").at(start),
                );
            }
        }
        for page in output.chunks_mut(self.limits.page_bytes) {
            self.read_page(page)?;
        }
        Ok(())
    }

    fn read_page(&mut self, mut bytes: &mut [u8]) -> Result<()> {
        while !bytes.is_empty() {
            match self.reader.read(bytes) {
                Ok(0) => {
                    return Err(Fault::new(
                        Code::Truncated,
                        "short read inside trusted file length",
                    )
                    .at(self.pos));
                }
                Ok(count) => {
                    self.meter.charge(count, self.limits.work_bytes)?;
                    self.pos += count as u64;
                    bytes = &mut bytes[count..];
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(Fault::from(error).at(self.pos)),
            }
        }
        Ok(())
    }
}
