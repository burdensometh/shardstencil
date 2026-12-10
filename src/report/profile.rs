use crate::archive::{Archive, ArchiveWriter};
use crate::exchange::{ProfileMode, ProfilePlan};
use crate::model::{Limits, Result, Scope};
use std::io::{Read, Seek, Write};
#[derive(Clone, Copy, Debug, Default)]
pub struct ProfileSummary {
    pub groups: u64,
    pub rows: u64,
    pub recoded_words: u64,
    pub physical_changes: u64,
}

pub fn show_profile<R: Read + Seek>(
    archive: &mut Archive<R>,
    scope: Scope,
    mut output: impl Write,
) -> Result<()> {
    let entries = archive.directory().select(scope)?;
    writeln!(output, "shardprofile 1")?;
    for entry in entries {
        let reader = archive.group(entry.id)?;
        ProfilePlan::write_group(&mut output, &reader.metadata().specification)?;
    }
    output.flush()?;
    Ok(())
}

pub fn reprofile<R: Read + Seek>(
    archive: &mut Archive<R>,
    output: impl Write + Seek,
    limits: Limits,
    plan: &ProfilePlan,
    mode: ProfileMode,
) -> Result<ProfileSummary> {
    let entries = archive.directory().entries().to_vec();
    plan.check_groups(entries.iter().map(|entry| entry.id))?;
    let mut writer = ArchiveWriter::new(output, archive.version(), limits)?;
    let mut summary = ProfileSummary::default();
    for entry in entries {
        // Capture provenance before the mutable group reader borrows archive.
        let stencil = archive.stencils().get(entry.id).cloned();
        let mut reader = archive.group(entry.id)?;
        let profile = plan.apply(&reader.metadata().specification, mode)?;
        if profile.source.order != profile.target.order {
            summary.physical_changes += 1;
        }
        writer.begin(profile.target.clone())?;
        let columns: Vec<_> = (0..profile.source.layout.channels().len()).collect();
        for row in 0..entry.rows {
            let decoded = reader.row(row, &columns)?;
            let mut words = Vec::with_capacity(decoded.cells.len());
            for (column, cell) in decoded.cells.into_iter().enumerate() {
                let recoded = profile
                    .word(column, cell.raw)
                    .map_err(|fault| fault.at(cell.offset))?;
                summary.recoded_words += u64::from(recoded != cell.raw);
                words.push(recoded);
            }
            writer.row(&words)?;
            summary.rows += 1;
        }
        writer.end()?;
        // Reprofiling re-encodes the same rows and channels in place, so any
        // provenance the input carried still describes this group exactly.
        if let Some(stencil) = stencil {
            writer.stencil(stencil)?;
        }
        summary.groups += 1;
    }
    writer.finish()?;
    Ok(summary)
}
