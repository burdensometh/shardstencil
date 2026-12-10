use crate::archive::{Archive, VerifiedGroup};
use crate::model::{Code, Fault, Result, Scope};
use crate::wire::Entry;
use std::io::{Read, Seek, Write};

#[derive(Clone, Debug)]
pub struct Issue {
    pub group: u32,
    pub fault: Fault,
}

impl Issue {
    pub fn localized(entry: Entry, fault: Fault) -> Result<Self> {
        match fault.code {
            Code::GroupHeader
            | Code::Layout
            | Code::Projection
            | Code::Integrity
            | Code::Budget
            | Code::Scale
            | Code::Calibration
            | Code::Hierarchy => Ok(Self {
                group: entry.id,
                fault,
            }),
            _ => Err(fault),
        }
    }

    pub fn line(&self, mut output: impl Write) -> Result<()> {
        writeln!(output, "rejected {}", self.fault)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Health {
    #[default]
    Clean,
    Partial,
}

impl Health {
    pub fn from_issues(count: usize) -> Self {
        if count == 0 {
            Self::Clean
        } else {
            Self::Partial
        }
    }
}

#[derive(Debug, Default)]
pub struct AuditSummary {
    pub healthy: u64,
    pub healthy_rows: u64,
    pub rejected: Vec<Issue>,
}

impl AuditSummary {
    pub fn health(&self) -> Health {
        Health::from_issues(self.rejected.len())
    }
}

fn describe_metadata(output: &mut impl Write, group: &VerifiedGroup, path: &[u32]) -> Result<()> {
    let entry = group.entry;
    let path = path
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join("/");
    let calibration = if entry.seal != 0 {
        "sealed"
    } else {
        "unsealed"
    };
    writeln!(output,
        "healthy group={} path={path} order={} rows={} channels={} start={} end={} first_row={} stride={} crc={:08x} calibration={calibration}",
        entry.id,
        entry.order.name(),
        entry.rows,
        entry.channels,
        entry.start,
        entry.end().expect("trusted extent"),
        group.first_row,
        group.specification.layout.stride(),
        entry.crc,
    )?;
    Ok(())
}

fn describe_channel(output: &mut impl Write, group: &VerifiedGroup) -> Result<()> {
    for (column, channel) in group.specification.layout.channels().iter().enumerate() {
        let calibration = channel.calibration;
        let shift = group
            .specification
            .layout
            .offset(column)
            .expect("layout column");
        writeln!(
            output,
            "channel group={} id={} word={} row_offset={} gain={} bias={} places={} unit={}",
            group.entry.id,
            channel.id,
            channel.word_type(),
            shift,
            calibration.gain(),
            calibration.bias(),
            calibration.places(),
            channel.unit
        )?;
    }
    Ok(())
}

pub fn audit<R: Read + Seek>(
    archive: &mut Archive<R>,
    scope: Scope,
    mut output: impl Write,
    layout: bool,
) -> Result<AuditSummary> {
    let entries = archive.directory().select(scope)?;
    let calibration_protection = if archive.version().sealed() {
        "sealed"
    } else {
        "unsealed"
    };
    writeln!(
        output,
        "archive version={} bytes={} selected={} calibration={}",
        archive.version().number(),
        archive.file_size(),
        entries.len(),
        calibration_protection,
    )?;
    if !archive.version().sealed() {
        writeln!(
            output,
            "notice group scale declarations lack an independent calibration seal (dialect version {})",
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
            Ok(group) => {
                describe_metadata(&mut output, group.metadata(), &path)?;
                if layout {
                    describe_channel(&mut output, group.metadata())?;
                }
                summary.healthy += 1;
                summary.healthy_rows += u64::from(entry.rows);
            }
            Err(fault) => {
                let issue = Issue::localized(entry, fault)?;
                issue.line(&mut output)?;
                summary.rejected.push(issue);
            }
        }
    }
    writeln!(
        output,
        "checked healthy={} rejected={} rows={}",
        summary.healthy,
        summary.rejected.len(),
        summary.healthy_rows
    )?;
    Ok(summary)
}
