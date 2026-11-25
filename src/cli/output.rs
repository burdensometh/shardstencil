use crate::archive::AtomicFile;
use crate::model::{Meter, Result};
use std::io::{BufWriter, Write};
use std::path::Path;

pub(super) fn destination<T>(
    path: Option<&Path>,
    stdout: &mut impl Write,
    write: impl FnOnce(&mut dyn Write) -> Result<T>,
) -> Result<T> {
    if let Some(path) = path {
        let mut file = AtomicFile::create(path)?;
        let result = {
            let mut output = BufWriter::new(file.file());
            let result = write(&mut output)?;
            output.flush()?;
            result
        };
        file.publish()?;
        return Ok(result);
    }
    write(stdout)
}

pub(super) fn meter(side: &str, output: &mut impl Write, value: Meter) -> Result<()> {
    writeln!(
        output,
        "meter side={side} bytes={} reads={} seeks={} groups={} rows={} words={} largest-read={}",
        value.physical_bytes,
        value.read_calls,
        value.seeks,
        value.groups_verified,
        value.rows_decoded,
        value.words_decoded,
        value.largest_read
    )?;
    Ok(())
}
