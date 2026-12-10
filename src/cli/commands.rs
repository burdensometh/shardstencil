use super::args::{Operation, Request};
use super::{help, output};
use crate::archive::{Archive, AtomicFile};
use crate::exchange;
use crate::model::{Code, Fault, Result};
use crate::report::{self, Health, Issue};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufReader, Write};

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
            page_size,
        } => {
            let mut file = AtomicFile::create(path)?;
            let summary = if input.as_os_str() == OsStr::new("-") {
                let stdin = io::stdin().lock();
                match page_size {
                    Some(page_size) => {
                        exchange::pack_paged(stdin, file.file(), version, limits, page_size)?
                    }
                    None => exchange::pack(stdin, file.file(), version, limits)?,
                }
            } else {
                let source = File::open(input)?;
                let reader = BufReader::new(source);
                match page_size {
                    Some(page_size) => {
                        exchange::pack_paged(reader, file.file(), version, limits, page_size)?
                    }
                    None => exchange::pack(reader, file.file(), version, limits)?,
                }
            };
            file.publish()?;
            writeln!(
                stderr,
                "packed version={} groups={} rows={} text-bytes={} pages={}",
                summary.version.number(),
                summary.groups,
                summary.rows,
                summary.text_bytes,
                page_size.map_or_else(|| "whole-crc".to_owned(), |size| size.to_string()),
            )?;
            OK
        }
        Operation::Audit {
            input,
            scope,
            layout,
            json,
        } => {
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
        } => {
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
        } => {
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
        } => {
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
