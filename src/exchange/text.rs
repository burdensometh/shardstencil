use crate::model::{Code, Fault, Group, Layout, Result, Version, Word};
use std::io::Write;

pub struct TextWriter<W> {
    output: W,
    version: Version,
    open: Option<Layout>,
}

impl<W: Write> TextWriter<W> {
    pub fn new(mut output: W, version: Version) -> Result<Self> {
        // SSW3 adds only an archive-level stencil section; its group and channel
        // text representation is identical to shardtext 2.
        let text_version = if version == Version::V3 {
            Version::V2
        } else {
            version
        };
        writeln!(output, "shardtext {}", text_version.number())?;
        Ok(Self {
            output,
            version,
            open: None,
        })
    }

    pub fn begin(&mut self, group: &Group) -> Result<()> {
        if self.open.is_some() {
            return Err(Fault::new(Code::Conflict, "previous group is still open"));
        }
        group.layout.check_version(self.version)?;
        let parent = group
            .parent
            .map_or_else(|| "-".to_owned(), |id| id.to_string());
        writeln!(
            self.output,
            "group {} {parent} {}",
            group.id,
            group.order.name()
        )?;
        for channel in group.layout.channels() {
            let scale = channel.calibration;
            writeln!(
                self.output,
                "channel {} {} {} {} {} {}",
                channel.id,
                channel.word_type(),
                scale.gain(),
                scale.bias(),
                scale.places(),
                channel.unit
            )?;
        }
        writeln!(self.output, "data")?;
        self.open = Some(group.layout.clone());
        Ok(())
    }

    pub fn row(&mut self, words: &[Word]) -> Result<()> {
        let layout = self
            .open
            .as_ref()
            .ok_or_else(|| Fault::new(Code::Conflict, "no text group is open"))?;
        layout.validate_row(words)?;
        write!(self.output, "row")?;
        for &word in words {
            write!(self.output, " {}", word.value())?;
        }
        self.output.write_all(b"\n")?;
        Ok(())
    }

    pub fn end(&mut self) -> Result<()> {
        if self.open.take().is_none() {
            return Err(Fault::new(Code::Conflict, "no text group is open"));
        }
        writeln!(self.output, "end")?;
        Ok(())
    }

    pub fn finish(mut self) -> Result<W> {
        if self.open.is_some() {
            return Err(Fault::new(
                Code::Conflict,
                "cannot finalize a partial text group",
            ));
        }
        self.output.flush()?;
        Ok(self.output)
    }
}
