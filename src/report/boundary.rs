//! Reporting and delivery for boundary-list verification.
//!
//! Three deliveries share one scan:
//! * [`write_boundary_report`] renders the per-entry adoption decisions and the
//!   evidence (basis) behind them as human text or JSONL;
//! * [`export_boundaries`] emits measurement words with their **original**
//!   absolute physical offsets, and boundary JSONL records carry the adopted
//!   basis;
//! * [`recover_boundaries`] writes a fresh standard archive containing every
//!   independently confirmed group, detaching children whose parents were not
//!   confirmed so no confirmable group is dropped.

use crate::archive::{ArchiveWriter, DecodedRow};
use crate::boundary::{
    list_path, scope_indices, BoundaryConfirmation, BoundaryRejection, BoundaryScan,
    BoundaryScanResult, BoundaryList, EntryVerdict, RejectReason,
};
use crate::model::{Code, Fault, Limits, MeasurementRange, Result, Scope, Selection};
use crate::report::{ExportFormat, ExportSummary, Health, Issue, LocationRequest, Recovery};
use std::io::{Read, Seek, Write};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BoundaryReportFormat {
    #[default]
    Text,
    Jsonl,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BoundaryReportSummary {
    pub listed: u64,
    pub adopted: u64,
    pub rejected: u64,
    pub list_issues: u64,
    pub rows: u64,
    pub digest_match: u64,
    pub digest_mismatch: u64,
}

impl BoundaryReportSummary {
    pub fn health(self) -> Health {
        Health::from_issues((self.rejected + self.list_issues) as usize)
    }
}

fn json_quote(input: &str) -> String {
    let mut output = String::with_capacity(input.len() + 2);
    output.push('"');
    for character in input.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            c if c <= '\u{1f}' => {
                use std::fmt::Write as _;
                let _ = write!(output, "\\u{:04x}", c as u32);
            }
            c => output.push(c),
        }
    }
    output.push('"');
    output
}

fn nullable(value: Option<impl ToString>) -> String {
    value.map_or_else(|| "null".to_owned(), |value| value.to_string())
}

fn path_tokens(path: &[u32]) -> String {
    path.iter().map(u32::to_string).collect::<Vec<_>>().join("/")
}

fn json_path(path: &[u32]) -> String {
    let mut out = String::from("[");
    for (index, id) in path.iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        out.push_str(&id.to_string());
    }
    out.push(']');
    out
}

fn basis_json(confirmed: &BoundaryConfirmation) -> String {
    let basis = &confirmed.basis;
    let binding = if basis.digest_recorded.is_some() {
        if basis.digest_match { "match" } else { "mismatch" }
    } else {
        "unrecorded"
    };
    let checks = basis
        .checks
        .iter()
        .map(|check| json_quote(check))
        .collect::<Vec<_>>()
        .join(",");
    let recorded = basis
        .digest_recorded
        .map(|digest| format!("\"{digest:016x}\""))
        .unwrap_or_else(|| "null".to_owned());
    format!(
        "{{\"list_line\":{},\"start\":{},\"end\":{},\"list_crc32\":\"{:08x}\",\"body_crc32\":\"{:08x}\",\"span_fnv1a64_recorded\":{recorded},\"span_fnv1a64_observed\":\"{:016x}\",\"archive_binding\":\"{binding}\",\"checks\":[{checks}]}}",
        basis.list_line,
        basis.start,
        basis.end,
        basis.list_crc,
        basis.body_crc,
        basis.digest_observed,
    )
}

/// Write the verification report for the selected scope.
pub fn write_boundary_report<R: Read + Seek>(
    scan: &BoundaryScan<R>,
    result: &BoundaryScanResult,
    list: &BoundaryList,
    list_label: &str,
    archive_label: &str,
    format: BoundaryReportFormat,
    scope: Scope,
    layout: bool,
    mut output: impl Write,
) -> Result<BoundaryReportSummary> {
    let selected = scope_indices(list, scope)?;
    let scope_name = match scope {
        Scope::All => "all".to_owned(),
        Scope::Group(id) => format!("group:{id}"),
        Scope::Subtree(id) => format!("subtree:{id}"),
    };
    // Counts describe the reported scope; the scan itself always analyzes the
    // whole list so global span conflicts are detected before filtering.
    let mut summary = BoundaryReportSummary::default();
    for &index in &selected {
        summary.listed += 1;
        match &result.verdicts[index] {
            EntryVerdict::Adopted(confirmed) => {
                summary.adopted += 1;
                summary.rows += u64::from(confirmed.entry.rows);
                if confirmed.basis.digest_match && confirmed.basis.digest_recorded.is_some() {
                    summary.digest_match += 1;
                }
            }
            EntryVerdict::Rejected(rejected) => {
                summary.rejected += 1;
                if rejected.reasons.contains(&RejectReason::SpanDigest) {
                    summary.digest_mismatch += 1;
                }
            }
        }
    }
    summary.list_issues = result.parse_issues.len() as u64;

    match format {
        BoundaryReportFormat::Text => {
            writeln!(
                output,
                "boundary-scan list={} archive={} version={} bytes={} entries={} format=shardboundaries-1 scope={scope_name}",
                list_label,
                archive_label,
                result.version.number(),
                scan.file_size(),
                summary.listed,
            )?;
            for (index, verdict) in result.verdicts.iter().enumerate() {
                if !selected.contains(&index) {
                    continue;
                }
                match verdict {
                    EntryVerdict::Adopted(confirmed) => {
                        write_text_adopted(&mut output, list, confirmed, layout)?;
                    }
                    EntryVerdict::Rejected(rejected) => {
                        write_text_rejected(&mut output, rejected)?;
                    }
                }
            }
            for issue in &result.parse_issues {
                writeln!(output, "boundary-list-issue line={} {}", issue.line, issue.detail)?;
            }
            writeln!(
                output,
                "boundary-summary listed={} adopted={} rejected={} list-issues={} rows={} digest-match={} digest-mismatch={}",
                summary.listed,
                summary.adopted,
                summary.rejected,
                summary.list_issues,
                summary.rows,
                summary.digest_match,
                summary.digest_mismatch,
            )?;
        }
        BoundaryReportFormat::Jsonl => {
            writeln!(
                output,
                "{{\"kind\":\"boundary-scan\",\"list\":{},\"archive\":{},\"version\":{},\"bytes\":{},\"entries\":{},\"scope\":{}}}",
                json_quote(list_label),
                json_quote(archive_label),
                result.version.number(),
                scan.file_size(),
                summary.listed,
                json_quote(&scope_name),
            )?;
            for (index, verdict) in result.verdicts.iter().enumerate() {
                if !selected.contains(&index) {
                    continue;
                }
                match verdict {
                    EntryVerdict::Adopted(confirmed) => {
                        write_json_adopted(&mut output, list, confirmed, layout)?;
                    }
                    EntryVerdict::Rejected(rejected) => {
                        write_json_rejected(&mut output, rejected)?;
                    }
                }
            }
            for issue in &result.parse_issues {
                writeln!(
                    output,
                    "{{\"kind\":\"boundary-list-issue\",\"line\":{},\"detail\":{}}}",
                    issue.line,
                    json_quote(&issue.detail),
                )?;
            }
            writeln!(
                output,
                "{{\"kind\":\"boundary-summary\",\"listed\":{},\"adopted\":{},\"rejected\":{},\"list_issues\":{},\"rows\":{},\"digest_match\":{},\"digest_mismatch\":{}}}",
                summary.listed,
                summary.adopted,
                summary.rejected,
                summary.list_issues,
                summary.rows,
                summary.digest_match,
                summary.digest_mismatch,
            )?;
        }
    }
    output.flush()?;
    Ok(summary)
}

fn write_text_adopted(
    output: &mut impl Write,
    list: &BoundaryList,
    confirmed: &BoundaryConfirmation,
    layout: bool,
) -> Result<()> {
    let entry = &confirmed.entry;
    let basis = &confirmed.basis;
    let path = list_path(list, entry.id);
    let parent = entry
        .parent
        .map_or_else(|| "-".to_owned(), |id| id.to_string());
    let binding = if basis.digest_recorded.is_some() {
        if basis.digest_match {
            "match"
        } else {
            "mismatch"
        }
    } else {
        "unrecorded"
    };
    writeln!(
        output,
        "boundary-adopted line={} group={} path={} parent={parent} order={} rows={} channels={} start={} end={} first_row={} stride={} crc={:08x} span-fnv={:016x} binding={binding} basis={}",
        basis.list_line,
        entry.id,
        path_tokens(&path),
        entry.order.name(),
        entry.rows,
        entry.channels,
        basis.start,
        basis.end,
        confirmed.group.first_row,
        confirmed.group.specification.layout.stride(),
        basis.body_crc,
        basis.digest_observed,
        basis.checks.join(","),
    )?;
    if layout {
        for (column, channel) in confirmed.group.specification.layout.channels().iter().enumerate()
        {
            let offset = confirmed.group.specification.layout.offset(column).expect("column");
            let scale = channel.calibration;
            writeln!(
                output,
                "boundary-channel line={} group={} id={} word={} row_offset={} gain={} bias={} places={} unit={}",
                basis.list_line,
                entry.id,
                channel.id,
                channel.word_type(),
                offset,
                scale.gain(),
                scale.bias(),
                scale.places(),
                channel.unit,
            )?;
        }
    }
    Ok(())
}

fn write_json_adopted(
    output: &mut impl Write,
    list: &BoundaryList,
    confirmed: &BoundaryConfirmation,
    layout: bool,
) -> Result<()> {
    let entry = &confirmed.entry;
    let basis = &confirmed.basis;
    let path = list_path(list, entry.id);
    let parent = nullable(entry.parent);
    let checks = basis
        .checks
        .iter()
        .map(|check| json_quote(check))
        .collect::<Vec<_>>()
        .join(",");
    let binding = if basis.digest_recorded.is_some() {
        if basis.digest_match {
            "match"
        } else {
            "mismatch"
        }
    } else {
        "unrecorded"
    };
    writeln!(
        output,
        "{{\"kind\":\"boundary-group\",\"status\":\"adopted\",\"line\":{},\"group\":{},\"parent\":{parent},\"path\":{},\"order\":\"{}\",\"rows\":{},\"channels\":{},\"start\":{},\"end\":{},\"first_row\":{},\"stride\":{},\"crc32\":\"{:08x}\",\"span_fnv1a64\":\"{:016x}\",\"archive_binding\":\"{binding}\",\"checks\":[{checks}]}}",
        basis.list_line,
        entry.id,
        json_path(&path),
        entry.order.name(),
        entry.rows,
        entry.channels,
        basis.start,
        basis.end,
        confirmed.group.first_row,
        confirmed.group.specification.layout.stride(),
        basis.body_crc,
        basis.digest_observed,
    )?;
    if layout {
        for (column, channel) in confirmed.group.specification.layout.channels().iter().enumerate()
        {
            let offset = confirmed.group.specification.layout.offset(column).expect("column");
            let scale = channel.calibration;
            writeln!(output,
                "{{\"kind\":\"boundary-channel\",\"line\":{},\"group\":{},\"channel\":{},\"word\":\"{}\",\"row_offset\":{},\"gain\":\"{}\",\"bias\":\"{}\",\"places\":{},\"unit\":{}}}",
                basis.list_line, entry.id, channel.id, channel.word_type(), offset,
                scale.gain(), scale.bias(), scale.places(), channel.unit)?;
        }
    }
    Ok(())
}

fn write_text_rejected(output: &mut impl Write, rejected: &BoundaryRejection) -> Result<()> {
    let reasons = rejected
        .reasons
        .iter()
        .map(|reason| reason.slug())
        .collect::<Vec<_>>()
        .join(",");
    let group = rejected
        .id
        .map_or_else(|| "-".to_owned(), |id| id.to_string());
    let offset = rejected
        .fault
        .offset
        .map_or_else(|| "-".to_owned(), |offset| offset.to_string());
    writeln!(
        output,
        "boundary-rejected line={} group={group} reasons={reasons} code={} offset={offset}: {}",
        rejected.line,
        rejected.fault.code.name(),
        rejected.fault.detail,
    )?;
    Ok(())
}

fn write_json_rejected(output: &mut impl Write, rejected: &BoundaryRejection) -> Result<()> {
    let reasons = rejected
        .reasons
        .iter()
        .map(|reason| json_quote(reason.slug()))
        .collect::<Vec<_>>()
        .join(",");
    let primary = json_quote(rejected.primary_reason().slug());
    let group = nullable(rejected.id);
    let offset = nullable(rejected.fault.offset);
    writeln!(
        output,
        "{{\"kind\":\"boundary-group\",\"status\":\"rejected\",\"line\":{},\"group\":{group},\"reason\":{primary},\"reasons\":[{reasons}],\"code\":\"{}\",\"offset\":{offset},\"detail\":{}}}",
        rejected.line,
        rejected.fault.code.name(),
        json_quote(&rejected.fault.detail),
    )?;
    Ok(())
}

/// Position-preserving measurement export driven by confirmed boundary groups.
pub fn export_boundaries<R: Read + Seek>(
    scan: &mut BoundaryScan<R>,
    result: &BoundaryScanResult,
    list: &BoundaryList,
    selection: &Selection,
    mut output: impl Write,
    format: ExportFormat,
    display_places: Option<u8>,
    predicate: MeasurementRange,
) -> Result<ExportSummary> {
    if display_places.is_some_and(|places| places > 18) {
        return Err(Fault::new(Code::Scale, "display exceeds 18 places"));
    }
    let selected = scope_indices(list, selection.scope)?;
    if format == ExportFormat::Csv {
        writeln!(output, "group,row,channel,offset,raw,value,unit")?;
    }
    let mut summary = ExportSummary::default();
    for (index, verdict) in result.verdicts.iter().enumerate() {
        if !selected.contains(&index) {
            continue;
        }
        let confirmed = match verdict {
            EntryVerdict::Adopted(confirmed) => confirmed,
            EntryVerdict::Rejected(rejected) => {
                summary.rejected.push(Issue {
                    group: rejected.id.unwrap_or(0),
                    fault: rejected.fault.clone(),
                });
                continue;
            }
        };
        if let Err(fault) = selection.check_channels(&confirmed.group.specification.layout) {
            let fault = fault.in_group(confirmed.entry.id).at(confirmed.entry.start);
            summary
                .rejected
                .push(Issue::localized(confirmed.group.entry, fault)?);
            continue;
        }
        summary.confirmed_groups += 1;
        scan.visit(confirmed, selection, |row: DecodedRow| {
            let mut emitted = 0usize;
            for cell in &row.cells {
                if !predicate.matches(cell.exact(), cell.channel.unit) {
                    continue;
                }
                let value = cell.exact().render(display_places)?;
                match format {
                    ExportFormat::Csv => {
                        writeln!(
                            output,
                            "{},{},{},{},{},{},{}",
                            row.group,
                            row.row,
                            cell.channel.id,
                            cell.offset,
                            cell.raw.value(),
                            value,
                            cell.channel.unit,
                        )?;
                    }
                    ExportFormat::JsonLines => {
                        let basis_json = basis_json(confirmed);
                        writeln!(
                            output,
                            "{{\"group\":{},\"row\":{},\"channel\":{},\"offset\":{},\"end\":{},\"raw\":\"{}\",\"value\":\"{}\",\"unit\":{},\"order\":\"{}\",\"basis\":{basis_json}}}",
                            row.group,
                            row.row,
                            cell.channel.id,
                            cell.offset,
                            cell.offset + u64::from(cell.channel.width.bytes()),
                            cell.raw.value(),
                            value,
                            cell.channel.unit,
                            confirmed.entry.order.name(),
                        )?;
                    }
                }
                emitted += 1;
                summary.emitted_words += 1;
            }
            summary.emitted_rows += u64::from(emitted > 0);
            Ok(())
        })?;
    }
    output.flush()?;
    Ok(summary)
}

/// Build a standard archive from every confirmed group. Confirmed children
/// whose parent was not confirmed are detached into roots; every confirmed
/// measurement word is still copied with its original raw value.
pub fn recover_boundaries<R: Read + Seek>(
    scan: &mut BoundaryScan<R>,
    result: &BoundaryScanResult,
    output: impl Write + Seek,
    limits: Limits,
) -> Result<Recovery> {
    let version = result.version;
    let mut writer = ArchiveWriter::new(output, version, limits)?;
    let mut recovery = Recovery::default();
    let adopted: Vec<&BoundaryConfirmation> = result.adopted().collect();
    let adopted_ids: std::collections::BTreeSet<u32> =
        adopted.iter().map(|confirmed| confirmed.entry.id).collect();
    let order_index: std::collections::BTreeMap<u32, usize> = result
        .verdicts
        .iter()
        .enumerate()
        .filter_map(|(index, verdict)| match verdict {
            EntryVerdict::Adopted(confirmed) => Some((confirmed.entry.id, index)),
            EntryVerdict::Rejected(_) => None,
        })
        .collect();
    // Keep the list's physical order as far as the parent-before-child rule
    // allows: repeatedly scan list order and emit every node whose parent is
    // already emitted or was not confirmed (it will be detached). This yields
    // the saved directory order for ordinary lists instead of moving an
    // unrelated root ahead of a pending subtree.
    let mut list_order = adopted;
    list_order.sort_by_key(|confirmed| order_index.get(&confirmed.entry.id).copied().unwrap_or(usize::MAX));
    let mut emitted: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    let mut ordered: Vec<&BoundaryConfirmation> = Vec::with_capacity(list_order.len());
    while ordered.len() < list_order.len() {
        let mut progressed = false;
        for confirmed in &list_order {
            let id = confirmed.entry.id;
            if emitted.contains(&id) {
                continue;
            }
            let parent_ready = confirmed
                .entry
                .parent
                .is_none_or(|parent| !adopted_ids.contains(&parent) || emitted.contains(&parent));
            if parent_ready {
                emitted.insert(id);
                ordered.push(*confirmed);
                progressed = true;
            }
        }
        if !progressed {
            // A cyclic parent graph in an external list: deliver the rest in
            // list order, detaching whatever cannot be ordered.
            for confirmed in &list_order {
                if emitted.insert(confirmed.entry.id) {
                    ordered.push(*confirmed);
                }
            }
            break;
        }
    }

    let mut written: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    for confirmed in ordered {
        let entry = &confirmed.entry;
        // Only keep the parent link when the parent was actually written first;
        // otherwise detach so the ArchiveWriter hierarchy stays valid.
        let parent = entry.parent.filter(|parent| written.contains(parent));
        if entry.parent.is_some() && parent.is_none() {
            let missing = entry.parent.expect("checked");
            recovery.skipped.push(Issue {
                group: entry.id,
                fault: Fault::new(
                    Code::Hierarchy,
                    format!(
                        "parent {missing} is not confirmed ahead of group {}; group {} written as a detached root",
                        entry.id, entry.id
                    ),
                )
                .at(entry.start)
                .in_group(entry.id),
            });
        }
        let specification = confirmed.group.specification.clone();
        let group = crate::model::Group::new(entry.id, parent, entry.order, specification.layout)?;
        writer.begin(group)?;
        for row in 0..entry.rows {
            let words = scan.raw_row(confirmed, row)?;
            writer.row(&words)?;
        }
        writer.end()?;
        written.insert(entry.id);
        recovery.converted.groups += 1;
        recovery.converted.rows += u64::from(entry.rows);
    }
    writer.finish()?;
    Ok(recovery)
}

/// Position-level description of one confirmed word, mirroring `locate`
/// output while adding the boundary-list provenance.
pub fn describe_boundary_word<R: Read + Seek>(
    scan: &mut BoundaryScan<R>,
    result: &BoundaryScanResult,
    list: &BoundaryList,
    request: LocationRequest,
    detail: bool,
    mut output: impl Write,
) -> Result<()> {
    let confirmed = result
        .adopted()
        .find(|confirmed| confirmed.entry.id == request.group)
        .ok_or_else(|| {
            Fault::new(
                Code::Selection,
                "requested group is not confirmed by the boundary list",
            )
            .in_group(request.group)
        })?;
    let layout = &confirmed.group.specification.layout;
    let column = layout.column(request.channel).ok_or_else(|| {
        Fault::new(
            Code::Selection,
            format!("channel {} is absent", request.channel),
        )
        .in_group(request.group)
    })?;
    let (cell, wire) = scan.measure_word(confirmed, request.row, column)?;
    let path = list_path(list, request.group);
    let path = path_tokens(&path);
    let width = u64::from(cell.channel.width.bytes());
    writeln!(
        output,
        "group={} path={path} row={} channel={} start={} end={} order={} kind={} raw={} value={} unit={} boundary-line={} crc={:08x}",
        request.group,
        request.row,
        request.channel,
        cell.offset,
        cell.offset + width,
        confirmed.entry.order.name(),
        cell.channel.word_type(),
        cell.raw.value(),
        cell.exact(),
        cell.channel.unit,
        confirmed.basis.list_line,
        confirmed.basis.body_crc,
    )?;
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
            exact.places(),
        )?;
    }
    Ok(())
}
