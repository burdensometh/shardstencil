use crate::archive::{Archive, ArchiveWriter};
use crate::model::{Code, Fault, Group, Layout, Limits, Result, Selection};
use std::collections::BTreeSet;
use std::io::{Read, Seek, Write};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SliceMode {
    #[default]
    KeepAncestors,
    Standalone,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SliceSummary {
    pub groups: u64,
    pub rows: u64,
    pub structural_ancestors: u64,
}

pub fn slice<R: Read + Seek>(
    archive: &mut Archive<R>,
    output: impl Write + Seek,
    limits: Limits,
    selection: &Selection,
    mode: SliceMode,
) -> Result<SliceSummary> {
    let mut writer = ArchiveWriter::new(output, archive.version(), limits)?;
    let selected: BTreeSet<_> = archive
        .directory()
        .select(selection.scope)?
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    let mut all = selected.clone();
    if mode == SliceMode::KeepAncestors {
        for &id in &selected {
            let path = archive.directory().path(id).ok_or_else(|| {
                Fault::new(Code::Hierarchy, "selected group has no hierarchy path").in_group(id)
            })?;
            all.extend(path);
        }
    }
    let entries = archive.directory().entries().to_vec();
    let mut result = SliceSummary::default();
    for entry in entries.into_iter().filter(|entry| all.contains(&entry.id)) {
        let mut reader = archive.group(entry.id)?;
        let data = selected.contains(&entry.id);
        let original = &reader.metadata().specification;
        if data {
            selection
                .check_channels(&original.layout)
                .map_err(|fault| fault.in_group(entry.id).at(entry.start))?;
        }
        let columns = if data {
            selection.columns(&original.layout)
        } else {
            Vec::new()
        };
        let layout = if columns.is_empty() {
            original.layout.clone()
        } else {
            let projected = columns
                .iter()
                .map(|&index| original.layout.channels()[index])
                .collect();
            Layout::new(projected)?
        };
        let parent = entry.parent.filter(|id| all.contains(id));
        writer.begin(Group::new(entry.id, parent, entry.order, layout)?)?;
        if data && !columns.is_empty() {
            for row in selection.rows.within(entry.rows) {
                let decoded = reader.row(row, &columns)?;
                let words = decoded
                    .cells
                    .into_iter()
                    .map(|cell| cell.raw)
                    .collect::<Vec<_>>();
                writer.row(&words)?;
                result.rows += 1;
            }
        }
        writer.end()?;
        result.groups += 1;
        if !data {
            result.structural_ancestors += 1;
        }
    }
    writer.finish()?;
    Ok(result)
}
