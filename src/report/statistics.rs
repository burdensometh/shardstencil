use super::{Health, Issue};
use crate::archive::{Archive, Cell};
use crate::model::{Channel, MeasurementRange, Result, Selection};
use std::io::{Read, Seek, Write};

#[derive(Debug, Default)]
pub struct StatisticsSummary {
    pub emitted_channels: u64,
    pub visited_rows: u64,
    pub rejected: Vec<Issue>,
}

impl StatisticsSummary {
    pub fn health(&self) -> Health {
        Health::from_issues(self.rejected.len())
    }
}

struct Accumulator {
    channel: Channel,
    count: u64,
    invalid: u64,
    min: Option<(Cell, u32)>,
    max: Option<(Cell, u32)>,
    zero: u64,
    changed: u64,
    previous: Option<Cell>,
}

impl Accumulator {
    fn new(channel: Channel) -> Self {
        Self {
            channel,
            count: 0,
            invalid: 0,
            min: None,
            max: None,
            zero: 0,
            changed: 0,
            previous: None,
        }
    }

    fn update(&mut self, cell: Cell, row: u32) {
        // The monotonic affine calibration keeps every cell in a channel at one scale.
        let coefficient = cell.exact().coefficient();
        if self
            .min
            .is_none_or(|(previous, _)| coefficient < previous.exact().coefficient())
        {
            self.min = Some((cell, row));
        }
        if self
            .max
            .is_none_or(|(previous, _)| coefficient > previous.exact().coefficient())
        {
            self.max = Some((cell, row));
        }
        self.changed += u64::from(
            self.previous
                .is_some_and(|previous| cell.raw != previous.raw),
        );
        self.zero += u64::from(coefficient == 0);
        self.count += 1;
        self.previous = Some(cell);
    }

    fn write(self, mut output: impl Write, group: u32) -> Result<()> {
        write!(
            output,
            "group={group} channel={} unit={} count={} invalid={} zero={} changed={}",
            self.channel.id, self.channel.unit, self.count, self.invalid, self.zero, self.changed
        )?;
        if let (Some((min, min_row)), Some((max, max_row))) = (self.min, self.max) {
            write!(
                output,
                " min={} min-row={min_row} min-offset={} max={} max-row={max_row} max-offset={}",
                min.exact(),
                min.offset,
                max.exact(),
                max.offset
            )?;
        }
        writeln!(output)?;
        Ok(())
    }
}

pub fn statistics<R: Read + Seek>(
    archive: &mut Archive<R>,
    selection: &Selection,
    output: impl Write,
) -> Result<StatisticsSummary> {
    statistics_where(archive, selection, output, MeasurementRange::default())
}

pub fn statistics_where<R: Read + Seek>(
    archive: &mut Archive<R>,
    selection: &Selection,
    mut output: impl Write,
    predicate: MeasurementRange,
) -> Result<StatisticsSummary> {
    let mut result = StatisticsSummary::default();
    for entry in archive.directory().select(selection.scope)? {
        let mut group = match archive.group(entry.id) {
            Ok(group) => group,
            Err(fault) => {
                result.rejected.push(Issue::localized(entry, fault)?);
                continue;
            }
        };
        let layout = &group.metadata().specification.layout;
        if let Err(fault) = selection.check_channels(layout) {
            let fault = fault.in_group(entry.id).at(entry.start);
            result.rejected.push(Issue::localized(entry, fault)?);
            continue;
        }
        let mut columns = selection.columns(layout);
        columns.retain(|&column| predicate.matches_unit(layout.channels()[column].unit));
        let mut stats = columns
            .iter()
            .map(|&column| Accumulator::new(layout.channels()[column]))
            .collect::<Vec<_>>();
        if columns.is_empty() {
            continue;
        }
        for row in selection.rows.within(entry.rows) {
            let decoded = group.row(row, &columns)?;
            result.visited_rows += 1;
            for (accumulator, cell) in stats.iter_mut().zip(decoded.cells) {
                if !predicate.matches_unit(cell.channel.unit) {
                    continue;
                }
                if cell.invalid() {
                    // A failed measurement is counted as invalid and never
                    // enters extrema, zero counts or change detection. It has
                    // no value, so numeric bounds cannot admit it either.
                    accumulator.invalid += 1;
                    continue;
                }
                if predicate.matches(cell.exact(), cell.channel.unit) {
                    accumulator.update(cell, row);
                }
            }
        }
        for accumulator in stats {
            accumulator.write(&mut output, entry.id)?;
            result.emitted_channels += 1;
        }
    }
    Ok(result)
}
