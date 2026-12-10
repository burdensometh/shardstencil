use super::Issue;
use crate::archive::{Archive, Cell, GroupReader};
use crate::index::Directory;
use crate::model::{Code, Fault, Group, Result, Scope};
use crate::wire::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, Write};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CompareMode {
    #[default]
    Measurement,
    Representation,
}

#[derive(Debug, Default)]
pub struct Comparison {
    pub matched_groups: u64,
    pub compared_words: u64,
    pub differences: u64,
    pub rejected: u64,
    pub reported: usize,
}

struct Reporter<W> {
    output: W,
    limit: usize,
    result: Comparison,
}

impl<W: Write> Reporter<W> {
    fn difference(&mut self, kind: &str, group: u32, detail: impl std::fmt::Display) -> Result<()> {
        self.result.differences += 1;
        self.emit(format_args!("{kind} group={group} {detail}"))
    }

    fn rejection(&mut self, side: &str, issue: Issue) -> Result<()> {
        self.result.rejected += 1;
        self.emit(format_args!("rejected side={side} {}", issue.fault))
    }

    fn emit(&mut self, line: impl std::fmt::Display) -> Result<()> {
        if self.result.reported < self.limit {
            writeln!(self.output, "{line}")?;
            self.result.reported += 1;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Comparison> {
        writeln!(
            self.output,
            "compared groups={} words={} differences={} rejected={} reported={}",
            self.result.matched_groups,
            self.result.compared_words,
            self.result.differences,
            self.result.rejected,
            self.result.reported
        )?;
        Ok(self.result)
    }
}

pub fn compare<L: Read + Seek, R: Read + Seek>(
    left: &mut Archive<L>,
    right: &mut Archive<R>,
    mode: CompareMode,
    report_limit: usize,
    output: impl Write,
) -> Result<Comparison> {
    compare_scoped(left, right, mode, Scope::All, report_limit, output)
}

pub fn compare_scoped<L: Read + Seek, R: Read + Seek>(
    left: &mut Archive<L>,
    right: &mut Archive<R>,
    mode: CompareMode,
    scope: Scope,
    report_limit: usize,
    output: impl Write,
) -> Result<Comparison> {
    let left_selected = scoped_entries(left.directory(), scope)?;
    let right_selected = scoped_entries(right.directory(), scope)?;
    if left_selected.is_empty() && right_selected.is_empty() {
        match scope {
            Scope::Group(id) | Scope::Subtree(id) => {
                return Err(Fault::new(
                    Code::Selection,
                    "requested group is absent in both archives",
                )
                .in_group(id));
            }
            Scope::All => {}
        }
    }
    let mut report = Reporter {
        output,
        limit: report_limit,
        result: Comparison::default(),
    };
    let mut ids = BTreeSet::new();
    ids.extend(left_selected.keys().copied());
    ids.extend(right_selected.keys().copied());
    if mode == CompareMode::Representation && left.version() != right.version() {
        report.difference(
            "version",
            0,
            format_args!(
                "left={} right={}",
                left.version().number(),
                right.version().number()
            ),
        )?;
    }
    for id in ids {
        let left_entry = left_selected.get(&id).copied();
        let right_entry = right_selected.get(&id).copied();
        let (Some(left_entry), Some(right_entry)) = (left_entry, right_entry) else {
            let (only, entry) = if let Some(entry) = left_entry {
                ("left", entry)
            } else {
                ("right", right_entry.expect("union of group ids"))
            };
            report.difference(
                "group-presence",
                id,
                format_args!("only={only} start={}", entry.start),
            )?;
            let verified = if only == "left" {
                left.group(id).map(|_| ())
            } else {
                right.group(id).map(|_| ())
            };
            if let Err(fault) = verified {
                report.rejection(only, Issue::localized(entry, fault)?)?;
            }
            continue;
        };
        let mut left_group = left
            .group(id)
            .map_err(|fault| Issue::localized(left_entry, fault));
        let mut right_group = right
            .group(id)
            .map_err(|fault| Issue::localized(right_entry, fault));
        match (&mut left_group, &mut right_group) {
            (Ok(left_group), Ok(right_group)) => {
                compare_group(left_group, right_group, mode, &mut report)?
            }
            _ => {
                if let Err(issue) = left_group {
                    report.rejection("left", issue?)?;
                }
                if let Err(issue) = right_group {
                    report.rejection("right", issue?)?;
                }
            }
        }
    }
    report.finish()
}

fn scoped_entries(directory: &Directory, scope: Scope) -> Result<BTreeMap<u32, Entry>> {
    let present = match scope {
        Scope::All => true,
        Scope::Group(id) | Scope::Subtree(id) => directory.entry(id).is_some(),
    };
    if !present {
        return Ok(BTreeMap::new());
    }
    Ok(directory
        .select(scope)?
        .into_iter()
        .map(|entry| (entry.id, entry))
        .collect())
}

fn compare_group<L: Read + Seek, R: Read + Seek>(
    left: &mut GroupReader<'_, L>,
    right: &mut GroupReader<'_, R>,
    mode: CompareMode,
    report: &mut Reporter<impl Write>,
) -> Result<()> {
    let l = left.metadata();
    let r = right.metadata();
    let id = l.entry.id;
    report.result.matched_groups += 1;
    if l.entry.rows != r.entry.rows {
        report.difference(
            "row-count",
            id,
            format_args!("left={} right={}", l.entry.rows, r.entry.rows),
        )?;
    }
    if l.entry.parent != r.entry.parent {
        report.difference(
            "parent",
            id,
            format_args!(
                "left={} right={}",
                l.entry.parent.unwrap_or(0),
                r.entry.parent.unwrap_or(0)
            ),
        )?;
    }
    if mode == CompareMode::Representation && l.entry.order != r.entry.order {
        report.difference(
            "byte-order",
            id,
            format_args!(
                "left={} right={}",
                l.entry.order.name(),
                r.entry.order.name()
            ),
        )?;
    }
    if mode == CompareMode::Representation {
        let left_end = l.entry.end().expect("trusted left group range");
        let right_end = r.entry.end().expect("trusted right group range");
        if (l.entry.start, left_end) != (r.entry.start, right_end) {
            report.difference(
                "extent",
                id,
                format_args!(
                    "left={}..{left_end} right={}..{right_end}",
                    l.entry.start, r.entry.start
                ),
            )?;
        }
    }
    let column_pairs = pair_channels(&l.specification, &r.specification, mode, report)?;
    if column_pairs.is_empty() {
        return Ok(());
    }
    let (left_columns, right_columns): (Vec<_>, Vec<_>) = column_pairs.into_iter().unzip();
    let rows = l.entry.rows.min(r.entry.rows);
    for row in 0..rows {
        let l = left.row(row, &left_columns)?;
        let r = right.row(row, &right_columns)?;
        for (l, r) in l.cells.into_iter().zip(r.cells) {
            report.result.compared_words += 1;
            compare_cell(l, r, id, row, mode, report)?;
        }
    }
    Ok(())
}

fn pair_channels(
    left: &Group,
    right: &Group,
    mode: CompareMode,
    report: &mut Reporter<impl Write>,
) -> Result<Vec<(usize, usize)>> {
    let id = left.id;
    let mut columns = BTreeMap::<u32, (Option<usize>, Option<usize>)>::new();
    for (index, channel) in left.layout.channels().iter().enumerate() {
        columns.entry(channel.id).or_default().0 = Some(index);
    }
    for (index, channel) in right.layout.channels().iter().enumerate() {
        columns.entry(channel.id).or_default().1 = Some(index);
    }
    let mut paired = Vec::new();
    for (channel, (l, r)) in columns {
        match (l, r) {
            (Some(l), Some(r)) => {
                let l_schema = left.layout.channels()[l];
                let r_schema = right.layout.channels()[r];
                if l_schema.unit != r_schema.unit {
                    report.difference(
                        "unit",
                        id,
                        format_args!(
                            "channel={channel} left={} right={}",
                            l_schema.unit, r_schema.unit
                        ),
                    )?;
                } else {
                    paired.push((l, r));
                }
                if mode == CompareMode::Representation && (l != r || l_schema != r_schema) {
                    report.difference(
                        "layout",
                        id,
                        format_args!("channel={channel} left-column={l} right-column={r}"),
                    )?;
                }
            }
            (Some(_), None) => report.difference(
                "channel-presence",
                id,
                format_args!("channel={channel} only=left"),
            )?,
            (None, Some(_)) => report.difference(
                "channel-presence",
                id,
                format_args!("channel={channel} only=right"),
            )?,
            (None, None) => {
                return Err(Fault::new(
                    Code::Layout,
                    "channel union contains empty slot",
                ))
            }
        }
    }
    Ok(paired)
}

fn compare_cell(
    l: Cell,
    r: Cell,
    id: u32,
    row: u32,
    mode: CompareMode,
    report: &mut Reporter<impl Write>,
) -> Result<()> {
    let channel = l.channel.id;
    let left_invalid = l.invalid();
    let right_invalid = r.invalid();
    if left_invalid != right_invalid {
        report.difference(
            "measurement",
            id,
            format_args!(
                "row={row} channel={channel} left={} right={} left-offset={} right-offset={}",
                if left_invalid { "invalid" } else { "measured" },
                if right_invalid { "invalid" } else { "measured" },
                l.offset,
                r.offset
            ),
        )?;
    } else if !left_invalid {
        let left_value = l.exact();
        let right_value = r.exact();
        if left_value != right_value {
            report.difference("measurement", id, format_args!("row={row} channel={channel} left={left_value} right={right_value} left-offset={} right-offset={}", l.offset, r.offset))?;
        } else if mode == CompareMode::Representation && l.raw != r.raw {
            report.difference(
                "raw",
                id,
                format_args!(
                    "row={row} channel={channel} left={} right={} left-offset={} right-offset={}",
                    l.raw.value(),
                    r.raw.value(),
                    l.offset,
                    r.offset
                ),
            )?;
        }
    } else if mode == CompareMode::Representation && l.raw != r.raw {
        report.difference(
            "raw",
            id,
            format_args!(
                "row={row} channel={channel} left={} right={} left-offset={} right-offset={}",
                l.raw.value(),
                r.raw.value(),
                l.offset,
                r.offset
            ),
        )?;
    }
    Ok(())
}
