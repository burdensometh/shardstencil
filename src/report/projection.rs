use super::{Health, Issue};
use crate::archive::{Archive, Cell, DecodedRow};
use crate::model::{Code, Fault, MeasurementRange, Result, Selection};
use std::io::{Read, Seek, Write};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExportFormat {
    #[default]
    Csv,
    JsonLines,
}

#[derive(Debug, Default)]
pub struct ExportSummary {
    pub confirmed_groups: u64,
    pub emitted_rows: u64,
    pub emitted_words: u64,
    pub rejected: Vec<Issue>,
}

impl ExportSummary {
    pub fn health(&self) -> Health {
        Health::from_issues(self.rejected.len())
    }
}

struct ColumnWriter<W> {
    output: W,
    format: ExportFormat,
    places: Option<u8>,
}

impl<W: Write> ColumnWriter<W> {
    fn new(mut output: W, format: ExportFormat, places: Option<u8>) -> Result<Self> {
        if places.is_some_and(|value| value > 18) {
            return Err(Fault::new(Code::Scale, "display exceeds 18 places"));
        }
        if format == ExportFormat::Csv {
            output.write_all(b"group,row,channel,offset,raw,value,unit\n")?;
        }
        Ok(Self {
            output,
            format,
            places,
        })
    }

    fn row(&mut self, row: &DecodedRow, predicate: MeasurementRange) -> Result<usize> {
        let mut emitted = 0;
        for &cell in &row.cells {
            if !self.admits(cell, predicate) {
                continue;
            }
            self.cell(row.group, row.row, cell)?;
            emitted += 1;
        }
        Ok(emitted)
    }

    /// A failed measurement is never a value: numeric bounds exclude it. It
    /// stays selectable by unit alone and is then delivered with its raw bytes.
    fn admits(&self, cell: Cell, predicate: MeasurementRange) -> bool {
        if cell.invalid() {
            predicate.matches_unit(cell.channel.unit) && !predicate.has_numeric_bounds()
        } else {
            predicate.matches(cell.exact(), cell.channel.unit)
        }
    }

    fn cell(&mut self, group: u32, row: u32, cell: Cell) -> Result<()> {
        let id = cell.channel.id;
        let unit = cell.channel.unit;
        let raw = cell.raw.value();
        let offset = cell.offset;
        let invalid = cell.invalid();
        let value = if invalid {
            "invalid".to_owned()
        } else {
            cell.exact().render(self.places)?
        };
        match self.format {
            ExportFormat::Csv => writeln!(
                self.output,
                "{group},{row},{id},{offset},{raw},{value},{unit}"
            )?,
            ExportFormat::JsonLines => {
                // Exact values are strings so a JSON consumer cannot round them to binary floats.
                writeln!(self.output, "{{\"group\":{group},\"row\":{row},\"channel\":{id},\"offset\":{offset},\"raw\":\"{raw}\",\"value\":\"{value}\",\"unit\":{unit},\"invalid\":{invalid}}}")?;
            }
        }
        Ok(())
    }
}

pub fn export<R: Read + Seek>(
    archive: &mut Archive<R>,
    selection: &Selection,
    output: impl Write,
    format: ExportFormat,
    display_places: Option<u8>,
) -> Result<ExportSummary> {
    export_where(
        archive,
        selection,
        output,
        format,
        display_places,
        MeasurementRange::default(),
    )
}

pub fn export_where<R: Read + Seek>(
    archive: &mut Archive<R>,
    selection: &Selection,
    output: impl Write,
    format: ExportFormat,
    display_places: Option<u8>,
    predicate: MeasurementRange,
) -> Result<ExportSummary> {
    let entries = archive.directory().select(selection.scope)?;
    let mut writer = ColumnWriter::new(output, format, display_places)?;
    let mut summary = ExportSummary::default();
    for entry in entries {
        let mut group = match archive.group(entry.id) {
            Ok(group) => group,
            Err(fault) => {
                summary.rejected.push(Issue::localized(entry, fault)?);
                continue;
            }
        };
        if let Err(fault) = selection.check_channels(&group.metadata().specification.layout) {
            let fault = fault.in_group(entry.id).at(entry.start);
            summary.rejected.push(Issue::localized(entry, fault)?);
            continue;
        }
        summary.confirmed_groups += 1;
        group.visit(selection, |row| {
            let emitted = writer.row(&row, predicate)?;
            summary.emitted_rows += u64::from(emitted > 0);
            summary.emitted_words += emitted as u64;
            Ok(())
        })?;
    }
    writer.output.flush()?;
    Ok(summary)
}
