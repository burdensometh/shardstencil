use super::{Health, Issue};
use crate::archive::{Archive, ArchiveWriter};
use crate::exchange::TextWriter;
use crate::model::{Code, Fault, Group, Layout, Limits, Result, Version};
use std::collections::BTreeSet;
use std::io::{Read, Seek, Write};

#[derive(Clone, Copy, Debug, Default)]
pub struct Conversion {
    pub groups: u64,
    pub rows: u64,
}

#[derive(Debug, Default)]
pub struct Recovery {
    pub converted: Conversion,
    pub skipped: Vec<Issue>,
}

impl Recovery {
    pub fn health(&self) -> Health {
        Health::from_issues(self.skipped.len())
    }
}

pub fn unpack<R: Read + Seek>(archive: &mut Archive<R>, output: impl Write) -> Result<Conversion> {
    let entries = archive.directory().entries().to_vec();
    let mut sink = TextWriter::new(output, archive.version())?;
    let mut summary = Conversion::default();
    for entry in entries {
        let mut reader = archive.group(entry.id)?;
        sink.begin(&reader.metadata().specification)?;
        for row in 0..entry.rows {
            sink.row(&reader.raw_row(row)?)?;
        }
        sink.end()?;
        summary.groups += 1;
        summary.rows += u64::from(entry.rows);
    }
    sink.finish()?;
    Ok(summary)
}

pub fn transcode<R: Read + Seek>(
    archive: &mut Archive<R>,
    output: impl Write + Seek,
    version: Version,
    limits: Limits,
    target_places: Option<u8>,
) -> Result<Conversion> {
    let mut summary = Conversion::default();
    let mut writer = ArchiveWriter::new(output, version, limits)?;
    let entries = archive.directory().entries().to_vec();
    for entry in entries {
        let stencil = archive.stencils().get(entry.id).cloned();
        let mut reader = archive.group(entry.id)?;
        let specification = at_scale(&reader.metadata().specification, target_places)
            .map_err(|fault| fault.in_group(entry.id).at(entry.start))?;
        writer.begin(specification)?;
        for row in 0..entry.rows {
            writer.row(&reader.raw_row(row)?)?;
        }
        writer.end()?;
        // Transcoding preserves rows, channels and their positions; carry the
        // provenance across when both dialects support stencils (SSW3 -> SSW3).
        if version == Version::V3 {
            if let Some(stencil) = stencil {
                writer.stencil(stencil)?;
            }
        }
        summary.groups += 1;
        summary.rows += u64::from(entry.rows);
    }
    writer.finish()?;
    Ok(summary)
}

fn at_scale(specification: &Group, scale: Option<u8>) -> Result<Group> {
    let Some(places) = scale else {
        return Ok(specification.clone());
    };
    let mut channels = specification.layout.channels().to_vec();
    for channel in &mut channels {
        channel.calibration =
            channel
                .calibration
                .at_equivalent_places(places)
                .map_err(|fault| {
                    Fault::new(
                        fault.code,
                        format!("channel {}: {}", channel.id, fault.detail),
                    )
                })?;
    }
    Group::new(
        specification.id,
        specification.parent,
        specification.order,
        Layout::new(channels)?,
    )
}

pub fn recover<R: Read + Seek>(
    archive: &mut Archive<R>,
    output: impl Write + Seek,
    limits: Limits,
) -> Result<Recovery> {
    let entries = archive.directory().entries().to_vec();
    let mut writer = ArchiveWriter::new(output, archive.version(), limits)?;
    let mut result = Recovery::default();
    let mut retained = BTreeSet::new();
    for entry in entries {
        if let Some(parent) = entry.parent.filter(|parent| !retained.contains(parent)) {
            result.skipped.push(Issue {
                group: entry.id,
                fault: Fault::new(
                    Code::Hierarchy,
                    format!("parent {parent} omitted from recovered archive"),
                )
                .at(entry.start)
                .in_group(entry.id),
            });
            continue;
        }
        let stencil = archive.stencils().get(entry.id).cloned();
        let mut reader = match archive.group(entry.id) {
            Ok(reader) => reader,
            Err(fault) => {
                result.skipped.push(Issue::localized(entry, fault)?);
                continue;
            }
        };
        writer.begin(reader.metadata().specification.clone())?;
        for row in 0..entry.rows {
            writer.row(&reader.raw_row(row)?)?;
        }
        writer.end()?;
        if let Some(stencil) = stencil {
            writer.stencil(stencil)?;
        }
        retained.insert(entry.id);
        result.converted.groups += 1;
        result.converted.rows += u64::from(entry.rows);
    }
    writer.finish()?;
    Ok(result)
}
