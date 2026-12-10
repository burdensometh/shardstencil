use crate::archive::Archive;
use crate::model::{Code, Fault, Result};
use crate::report::{resolve_origin, GroupGeometry};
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
    let path = path
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join("/");
    writeln!(output, "group={} path={path} row={} channel={} start={} end={} order={} kind={} raw={} value={} unit={}",
        request.group, request.row, request.channel, cell.offset, cell.offset + u64::from(cell.channel.width.bytes()),
        reader.metadata().entry.order.name(), cell.channel.word_type(), cell.raw.value(), cell.exact(), cell.channel.unit)?;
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
    }

    // Provenance is reported only after the current word has been located and
    // CRC-verified normally. A stencil that cannot be reconciled with this
    // archive fails the whole command rather than printing a false origin.
    let metadata = reader.metadata().clone();
    let geometry = GroupGeometry::from_verified(&metadata);
    let row_count = metadata.entry.rows;
    if let Some(trace) =
        resolve_origin(archive, &geometry, request.group, request.row, request.channel, row_count)?
    {
        for (index, hop) in trace.hops.iter().enumerate() {
            writeln!(
                output,
                "origin hop={} group={} row={} channel-offset={} start={} end={}",
                index, hop.group, hop.row, hop.channel_offset, hop.start, hop.end
            )?;
        }
        let root = trace.original();
        writeln!(
            output,
            "original group={} row={} channel-offset={} start={} end={} hops={}",
            root.group,
            root.row,
            root.channel_offset,
            root.start,
            root.end,
            trace.depth()
        )?;
    }
    Ok(())
}
