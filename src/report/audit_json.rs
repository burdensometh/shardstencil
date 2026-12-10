use super::{AuditSummary, Issue};
use crate::archive::{Archive, PageScan, RowRangeRejection, VerifiedGroup};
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
        "{{\"kind\":\"archive\",\"version\":{},\"bytes\":{},\"selected\":{}}}",
        archive.version().number(),
        archive.file_size(),
        entries.len(),
    )?;
    let mut summary = AuditSummary::default();
    for entry in entries {
        let path = archive
            .directory()
            .path(entry.id)
            .expect("trusted directory id");
        match archive.group(entry.id) {
            Ok(mut reader) => {
                let scan = reader.scan_page_ranges()?;
                let metadata = reader.metadata();
                write_group(&mut output, metadata, &path, Some(&scan))?;
                if layout {
                    write_channels(&mut output, metadata)?;
                }
                for range in &scan.ranges {
                    write_row_range(&mut output, range)?;
                    let issue = Issue::localized(entry, range.fault.clone())?;
                    summary.rejected.push(issue);
                }
                summary.healthy += 1;
                summary.healthy_rows += scan.confirmed_rows;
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

fn write_group(
    out: &mut impl Write,
    group: &VerifiedGroup,
    path: &[u32],
    scan: Option<&PageScan>,
) -> Result<()> {
    let entry = group.entry;
    let end = entry.end().expect("trusted extent");
    let page_fields = scan
        .filter(|scan| scan.total_pages > 0)
        .map(|scan| {
            format!(
                ",\"pages\":{},\"bad_pages\":{},\"confirmed_rows\":{}",
                scan.total_pages, scan.bad_pages, scan.confirmed_rows
            )
        })
        .unwrap_or_default();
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
        "],\"order\":\"{}\",\"rows\":{},\"channels\":{},\"start\":{},\"end\":{end},\"first_row\":{},\"stride\":{},\"crc32\":\"{:08x}\"{page_fields}}}",
        entry.order.name(), entry.rows, entry.channels, entry.start, group.first_row,
        group.specification.layout.stride(), entry.crc)?;
    Ok(())
}

fn write_row_range(out: &mut impl Write, range: &RowRangeRejection) -> Result<()> {
    let fault = &range.fault;
    let detail = quoted(&fault.detail);
    let offset = nullable(fault.offset);
    writeln!(out,
        "{{\"kind\":\"row-range\",\"group\":{},\"start_row\":{},\"end_row\":{},\"page\":{},\"code\":\"{}\",\"offset\":{offset},\"detail\":{detail}}}",
        range.group, range.start_row, range.end_row, range.page, fault.code.name())?;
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
