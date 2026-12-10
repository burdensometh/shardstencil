use super::args::{Operation, Request};
use super::{help, output};
use crate::archive::{Archive, AtomicFile};
use crate::boundary::{BoundaryList, BoundaryScan};
use crate::exchange;
use crate::model::{Code, Fault, Result};
use crate::report::{self, BoundaryReportFormat, Health, Issue};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::Path;

const OK: u8 = 0;
const USAGE: u8 = 2;
const REJECTED: u8 = 3;
const DIFFERENT: u8 = 4;

pub(super) fn exit_for(fault: &Fault) -> u8 {
    if fault.code == Code::Selection {
        USAGE
    } else {
        REJECTED
    }
}

fn status(health: Health) -> u8 {
    match health {
        Health::Clean => OK,
        Health::Partial => REJECTED,
    }
}

fn issues(output: &mut impl Write, rejected: &[Issue]) -> Result<()> {
    for issue in rejected {
        issue.line(&mut *output)?;
    }
    Ok(())
}

/// Load a boundary list and scan an archive through the directory-free path.
fn open_boundary_scan(
    archive: &Path,
    list_path: &Path,
    limits: crate::model::Limits,
) -> Result<(BoundaryList, BoundaryScan<File>, crate::boundary::BoundaryScanResult)> {
    let list = BoundaryList::load(list_path, limits)?;
    let mut scan = BoundaryScan::open(archive, limits)?;
    let result = scan.scan(&list)?;
    Ok((list, scan, result))
}

fn boundary_exit(report: report::BoundaryReportSummary, extra_rejected: usize) -> u8 {
    if report.health() == Health::Clean && extra_rejected == 0 {
        OK
    } else {
        REJECTED
    }
}

pub(super) fn dispatch(
    request: Request,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> Result<u8> {
    let Request {
        operation,
        limits,
        meter,
    } = request;
    let code = match operation {
        Operation::Help(topic) => {
            help::print(&mut *stdout, topic.as_deref())?;
            OK
        }
        Operation::Version => {
            writeln!(stdout, "shardstencil {}", env!("CARGO_PKG_VERSION"))?;
            OK
        }
        Operation::Sample {
            output: path,
            sample,
        } => {
            crate::model::Limits::bound(
                "sample rows",
                u64::from(sample.extra_rows) + 4,
                u64::from(limits.rows),
            )?;
            output::destination(path.as_deref(), stdout, |out| exchange::sample(out, sample))?;
            OK
        }
        Operation::Pack {
            input,
            output: path,
            version,
        } => {
            let mut file = AtomicFile::create(path)?;
            let summary = if input.as_os_str() == OsStr::new("-") {
                exchange::pack(io::stdin().lock(), file.file(), version, limits)?
            } else {
                let source = File::open(input)?;
                exchange::pack(BufReader::new(source), file.file(), version, limits)?
            };
            file.publish()?;
            writeln!(
                stderr,
                "packed version={} groups={} rows={} text-bytes={}",
                summary.version.number(),
                summary.groups,
                summary.rows,
                summary.text_bytes
            )?;
            OK
        }
        Operation::Audit {
            input,
            scope,
            layout,
            json,
            boundaries,
        } => {
            if let Some(list_path) = boundaries {
                let (list, scan, result) =
                    open_boundary_scan(&input, &list_path, limits)?;
                let format = if json {
                    BoundaryReportFormat::Jsonl
                } else {
                    BoundaryReportFormat::Text
                };
                let summary = report::write_boundary_report(
                    &scan,
                    &result,
                    &list,
                    &list.source.clone().unwrap_or_else(|| list_path.display().to_string()),
                    &input.display().to_string(),
                    format,
                    scope,
                    layout,
                    stdout,
                )?;
                if meter {
                    output::meter("archive", stderr, scan.meter())?;
                }
                return Ok(boundary_exit(summary, 0));
            }
            let mut archive = Archive::open(input, limits)?;
            let summary = if json {
                report::audit_json(&mut archive, scope, stdout, layout)?
            } else {
                report::audit(&mut archive, scope, stdout, layout)?
            };
            if meter {
                output::meter("archive", stderr, archive.meter())?;
            }
            status(summary.health())
        }
        Operation::Export {
            input,
            output: path,
            selection,
            format,
            display,
            predicate,
            boundaries,
        } => {
            if let Some(list_path) = boundaries {
                let (list, mut scan, result) =
                    open_boundary_scan(&input, &list_path, limits)?;
                let result = output::destination(path.as_deref(), stdout, |out| {
                    report::export_boundaries(
                        &mut scan,
                        &result,
                        &list,
                        &selection,
                        out,
                        format,
                        display,
                        predicate,
                    )
                })?;
                issues(stderr, &result.rejected)?;
                if meter {
                    output::meter("archive", stderr, scan.meter())?;
                }
                return Ok(status(result.health()));
            }
            let mut archive = Archive::open(input, limits)?;
            let result = output::destination(path.as_deref(), stdout, |out| {
                report::export_where(&mut archive, &selection, out, format, display, predicate)
            })?;
            issues(stderr, &result.rejected)?;
            if meter {
                output::meter("archive", stderr, archive.meter())?;
            }
            status(result.health())
        }
        Operation::Statistics {
            input,
            selection,
            predicate,
        } => {
            let mut archive = Archive::open(input, limits)?;
            let result = report::statistics_where(&mut archive, &selection, stdout, predicate)?;
            issues(stderr, &result.rejected)?;
            if meter {
                output::meter("archive", stderr, archive.meter())?;
            }
            status(result.health())
        }
        Operation::Compare {
            left,
            right,
            mode,
            scope,
            limit,
        } => {
            let mut left = Archive::open(left, limits)?;
            let mut right = Archive::open(right, limits)?;
            let result = report::compare_scoped(&mut left, &mut right, mode, scope, limit, stdout)?;
            if meter {
                output::meter("left", stderr, left.meter())?;
                output::meter("right", stderr, right.meter())?;
            }
            if result.rejected > 0 {
                REJECTED
            } else if result.differences > 0 {
                DIFFERENT
            } else {
                OK
            }
        }
        Operation::Locate {
            input,
            location,
            detail,
            boundaries,
        } => {
            if let Some(list_path) = boundaries {
                let (list, mut scan, result) =
                    open_boundary_scan(&input, &list_path, limits)?;
                report::describe_boundary_word(
                    &mut scan,
                    &result,
                    &list,
                    location,
                    detail,
                    stdout,
                )?;
                if meter {
                    output::meter("archive", stderr, scan.meter())?;
                }
                return Ok(OK);
            }
            let mut archive = Archive::open(input, limits)?;
            report::describe_word(&mut archive, location, stdout, detail)?;
            if meter {
                output::meter("archive", stderr, archive.meter())?;
            }
            OK
        }
        Operation::Unpack {
            input,
            output: path,
        } => {
            let mut archive = Archive::open(input, limits)?;
            output::destination(path.as_deref(), stdout, |out| {
                report::unpack(&mut archive, out)
            })?;
            if meter {
                output::meter("archive", stderr, archive.meter())?;
            }
            OK
        }
        Operation::Convert {
            input,
            output: path,
            version,
            scale,
        } => {
            let mut archive = Archive::open(input, limits)?;
            let mut file = AtomicFile::create(path)?;
            let result = report::transcode(&mut archive, file.file(), version, limits, scale)?;
            file.publish()?;
            writeln!(
                stderr,
                "converted groups={} rows={}",
                result.groups, result.rows
            )?;
            if meter {
                output::meter("archive", stderr, archive.meter())?;
            }
            OK
        }
        Operation::Recover {
            input,
            output: path,
            boundaries,
        } => {
            if let Some(list_path) = boundaries {
                let (list, mut scan, result) =
                    open_boundary_scan(&input, &list_path, limits)?;
                let report_summary = report::write_boundary_report(
                    &scan,
                    &result,
                    &list,
                    &list.source.clone().unwrap_or_else(|| list_path.display().to_string()),
                    &input.display().to_string(),
                    BoundaryReportFormat::Text,
                    crate::model::Scope::All,
                    false,
                    stdout,
                )?;
                let mut file = AtomicFile::create(&path)?;
                let recovered = report::recover_boundaries(&mut scan, &result, file.file(), limits)?;
                file.publish()?;
                issues(stderr, &recovered.skipped)?;
                writeln!(
                    stderr,
                    "boundary-recovered groups={} rows={} detached-notices={} listed={} adopted={} rejected={}",
                    recovered.converted.groups,
                    recovered.converted.rows,
                    recovered.skipped.len(),
                    result.listed_count(),
                    result.adopted_count(),
                    result.rejected_count() + result.parse_issues.len(),
                )?;
                if meter {
                    output::meter("archive", stderr, scan.meter())?;
                }
                return Ok(boundary_exit(report_summary, recovered.skipped.len()));
            }
            let mut archive = Archive::open(input, limits)?;
            let mut file = AtomicFile::create(path)?;
            let result = report::recover(&mut archive, file.file(), limits)?;
            file.publish()?;
            issues(stderr, &result.skipped)?;
            writeln!(
                stderr,
                "recovered groups={} rows={} skipped={}",
                result.converted.groups,
                result.converted.rows,
                result.skipped.len()
            )?;
            if meter {
                output::meter("archive", stderr, archive.meter())?;
            }
            status(result.health())
        }
        Operation::Boundaries { input, output: path } => {
            let mut archive = Archive::open(input, limits)?;
            let list = BoundaryList::from_archive(&mut archive)?;
            let group_count = list.entries.len();
            output::destination(path.as_deref(), stdout, |out| list.write(out))?;
            writeln!(
                stderr,
                "boundaries saved groups={} bytes={} format=shardboundaries-1",
                group_count,
                archive.file_size(),
            )?;
            if meter {
                output::meter("archive", stderr, archive.meter())?;
            }
            OK
        }
        Operation::BoundaryVerify {
            input,
            list: list_path,
            report: report_path,
            format,
            layout,
            export: export_path,
            export_format,
            recover: recover_path,
            selection,
            predicate,
            display,
        } => {
            let (list, mut scan, result) =
                open_boundary_scan(&input, &list_path, limits)?;
            let list_label = list
                .source
                .clone()
                .unwrap_or_else(|| list_path.display().to_string());
            let report_summary = output::destination(report_path.as_deref(), stdout, |out| {
                report::write_boundary_report(
                    &scan,
                    &result,
                    &list,
                    &list_label,
                    &input.display().to_string(),
                    format,
                    // The verification report covers the whole list; selection
                    // only narrows the optional word export below.
                    crate::model::Scope::All,
                    layout,
                    out,
                )
            })?;
            let mut extra_rejected = 0usize;
            if let Some(export_path) = export_path {
                let export_result = output::destination(Some(&export_path), stdout, |out| {
                    report::export_boundaries(
                        &mut scan,
                        &result,
                        &list,
                        &selection,
                        out,
                        export_format,
                        display,
                        predicate,
                    )
                })?;
                issues(stderr, &export_result.rejected)?;
                extra_rejected += export_result.rejected.len();
                writeln!(
                    stderr,
                    "boundary-export groups={} words={} rows={} rejected={}",
                    export_result.confirmed_groups,
                    export_result.emitted_words,
                    export_result.emitted_rows,
                    export_result.rejected.len(),
                )?;
            }
            if let Some(recover_path) = recover_path {
                let mut file = AtomicFile::create(&recover_path)?;
                let recovered =
                    report::recover_boundaries(&mut scan, &result, file.file(), limits)?;
                file.publish()?;
                issues(stderr, &recovered.skipped)?;
                extra_rejected += recovered.skipped.len();
                writeln!(
                    stderr,
                    "boundary-recovered groups={} rows={} detached-notices={}",
                    recovered.converted.groups,
                    recovered.converted.rows,
                    recovered.skipped.len(),
                )?;
            }
            if meter {
                output::meter("archive", stderr, scan.meter())?;
            }
            boundary_exit(report_summary, extra_rejected)
        }
        Operation::Profile {
            input,
            scope,
            output: path,
        } => {
            let mut archive = Archive::open(input, limits)?;
            output::destination(path.as_deref(), stdout, |out| {
                report::show_profile(&mut archive, scope, out)
            })?;
            if meter {
                output::meter("archive", stderr, archive.meter())?;
            }
            OK
        }
        Operation::Reprofile {
            input,
            profile,
            output: path,
            mode,
        } => {
            let plan = exchange::ProfilePlan::parse(BufReader::new(File::open(profile)?), limits)?;
            let mut archive = Archive::open(input, limits)?;
            let mut file = AtomicFile::create(path)?;
            let summary = report::reprofile(&mut archive, file.file(), limits, &plan, mode)?;
            file.publish()?;
            writeln!(
                stderr,
                "reprofiled groups={} rows={} recoded-words={} changed-orders={}",
                summary.groups, summary.rows, summary.recoded_words, summary.physical_changes
            )?;
            if meter {
                output::meter("archive", stderr, archive.meter())?;
            }
            OK
        }
        Operation::Slice {
            input,
            output: path,
            selection,
            mode,
        } => {
            let mut archive = Archive::open(input, limits)?;
            let mut file = AtomicFile::create(path)?;
            let result = report::slice(&mut archive, file.file(), limits, &selection, mode)?;
            file.publish()?;
            writeln!(
                stderr,
                "sliced groups={} rows={} structural-ancestors={}",
                result.groups, result.rows, result.structural_ancestors
            )?;
            if meter {
                output::meter("archive", stderr, archive.meter())?;
            }
            OK
        }
    };
    Ok(code)
}
