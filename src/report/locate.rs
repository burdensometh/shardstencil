use crate::archive::Archive;
use crate::model::{Code, Fault, Result};
use std::io::{Read, Seek, Write};

#[derive(Clone, Copy, Debug)]
pub struct LocationRequest {
    pub group: u32,
    pub row: u32,
    pub channel: u32,
}

pub fn locate<R: Read + Seek>(
    archive: &mut Archive<R>,
    request: LocationRequest,
    output: impl Write,
) -> Result<()> {
    describe_word(archive, request, output, false)
}

pub fn describe_word<R: Read + Seek>(
    archive: &mut Archive<R>,
    request: LocationRequest,
    mut output: impl Write,
    detail: bool,
) -> Result<()> {
    let path = archive.directory().path(request.group).ok_or_else(|| {
        Fault::new(Code::Selection, "requested group is absent").in_group(request.group)
    })?;
    let mut reader = archive.group(request.group)?;
    let layout = &reader.metadata().specification.layout;
    let column = layout.column(request.channel).ok_or_else(|| {
        Fault::new(
            Code::Selection,
            format!("channel {} is absent", request.channel),
        )
        .in_group(request.group)
    })?;
    let (cell, wire) = reader.measure_word(request.row, column)?;
    let invalid = cell.invalid();
    let value = if invalid {
        "invalid".to_owned()
    } else {
        cell.exact().to_string()
    };
    let path = path
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join("/");
    writeln!(output, "group={} path={path} row={} channel={} start={} end={} order={} kind={} raw={} value={value} invalid={invalid} unit={}",
        request.group, request.row, request.channel, cell.offset, cell.offset + u64::from(cell.channel.width.bytes()),
        reader.metadata().entry.order.name(), cell.channel.word_type(), cell.raw.value(), cell.channel.unit)?;
    if detail {
        write!(output, "bytes=")?;
        for byte in wire {
            write!(output, "{byte:02x}")?;
        }
        let exact = cell.exact();
        let calibration = cell.channel.calibration;
        writeln!(
            output,
            " gain={} bias={} coefficient={} places={}",
            calibration.gain(),
            calibration.bias(),
            exact.coefficient(),
            exact.places()
        )?;
        if invalid {
            writeln!(
                output,
                "note=reserved failure code; the calibrated coefficient is shown only for the raw word"
            )?;
        }
    }
    Ok(())
}
