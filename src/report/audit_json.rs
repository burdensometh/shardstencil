use super::{AuditSummary, Issue};
use crate::archive::{Archive, VerifiedGroup};
use crate::model::{Fault, Result, Scope};
use std::fmt::Write as _;
use std::io::{Read, Seek, Write};

/// A JSONL audit keeps the group state and location in machine-readable fields.
pub fn audit_json<R: Read + Seek>(
    archive: &mut Archive<R>,
    scope: Scope,
    mut output: impl Write,
    layout: bool,
) -> Result<AuditSummary> {
    let entries = archive.directory().select(scope)?;
    writeln!(
        output,
        "{{\"kind\":\"archive\",\"version\":{},\"bytes\":{},\"selected\":{},\"calibration\":\"{}\"}}",
        archive.version().number(),
        archive.file_size(),
        entries.len(),
        if archive.version().sealed() { "sealed" } else { "unsealed" },
    )?;
    if !archive.version().sealed() {
        writeln!(
            output,
            "{{\"kind\":\"notice\",\"detail\":\"group scale declarations lack an independent calibration seal (dialect version {})\"}}",
            archive.version().number()
        )?;
    }
    let mut summary = AuditSummary::default();
    for entry in entries {
        let path = archive
            .directory()
            .path(entry.id)
            .expect("trusted directory id");
        match archive.group(entry.id) {
            Ok(reader) => {
                let metadata = reader.metadata();
                write_group(&mut output, metadata, &path)?;
                if layout {
                    write_channels(&mut output, metadata)?;
                }
                summary.healthy += 1;
                summary.healthy_rows += u64::from(entry.rows);
            }
            Err(fault) => {
                let issue = Issue::localized(entry, fault)?;
                write_fault(&mut output, &issue.fault)?;
                summary.rejected.push(issue);
            }
        }
    }
    writeln!(
        output,
        "{{\"kind\":\"summary\",\"healthy\":{},\"rejected\":{},\"rows\":{}}}",
        summary.healthy,
        summary.rejected.len(),
        summary.healthy_rows,
    )?;
    Ok(summary)
}

fn write_group(out: &mut impl Write, group: &VerifiedGroup, path: &[u32]) -> Result<()> {
    let entry = group.entry;
    let end = entry.end().expect("trusted extent");
    write!(
        out,
        "{{\"kind\":\"group\",\"group\":{},\"status\":\"healthy\",\"path\":[",
        entry.id
    )?;
    for (position, part) in path.iter().enumerate() {
        if position != 0 {
            out.write_all(b",")?;
        }
        write!(out, "{part}")?;
    }
    writeln!(out,
        "],\"order\":\"{}\",\"rows\":{},\"channels\":{},\"start\":{},\"end\":{end},\"first_row\":{},\"stride\":{},\"crc32\":\"{:08x}\",\"calibration\":\"{}\"}}",
        entry.order.name(), entry.rows, entry.channels, entry.start, group.first_row,
        group.specification.layout.stride(), entry.crc,
        if entry.seal != 0 { "sealed" } else { "unsealed" })?;
    Ok(())
}

fn write_channels(out: &mut impl Write, group: &VerifiedGroup) -> Result<()> {
    let layout = &group.specification.layout;
    for (column, channel) in layout.channels().iter().enumerate() {
        let scale = channel.calibration;
        let offset = layout.offset(column).expect("trusted column");
        writeln!(out,
            "{{\"kind\":\"channel\",\"group\":{},\"channel\":{},\"word\":\"{}\",\"row_offset\":{offset},\"gain\":\"{}\",\"bias\":\"{}\",\"places\":{},\"unit\":{}}}",
            group.entry.id, channel.id, channel.word_type(), scale.gain(), scale.bias(),
            scale.places(), channel.unit)?;
    }
    Ok(())
}

fn write_fault(out: &mut impl Write, fault: &Fault) -> Result<()> {
    let detail = quoted(&fault.detail);
    let group = nullable(fault.group);
    let offset = nullable(fault.offset);
    writeln!(out, "{{\"kind\":\"group\",\"status\":\"rejected\",\"group\":{group},\"code\":\"{}\",\"offset\":{offset},\"detail\":{detail}}}",
        fault.code.name())?;
    Ok(())
}

fn nullable(value: Option<impl ToString>) -> String {
    value.map_or_else(|| "null".to_owned(), |value| value.to_string())
}

fn quoted(input: &str) -> String {
    let mut output = String::with_capacity(input.len() + 2);
    output.push('"');
    for character in input.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            c if c <= '\u{1f}' => write!(output, "\\u{:04x}", c as u32).expect("string formatting"),
            c => output.push(c),
        }
    }
    output.push('"');
    output
}
