use crate::model::{Channel, Code, Decimal, Fault, Group, Result, Word};
use crate::wire::decode_word;

#[derive(Clone, Copy, Debug)]
pub struct Cell {
    pub channel: Channel,
    pub offset: u64,
    pub raw: Word,
}

impl Cell {
    pub fn exact(self) -> Decimal {
        self.channel.calibration.apply(self.raw)
    }

    /// True when this word is the channel's declared failure code, so the
    /// calibrated value must not be treated as a measurement.
    pub fn invalid(self) -> bool {
        self.channel.invalid(self.raw)
    }
}

#[derive(Debug)]
pub struct DecodedRow {
    pub group: u32,
    pub row: u32,
    pub cells: Vec<Cell>,
}

pub(super) fn decode_columns(
    group: &Group,
    columns: &[usize],
    bytes: &[u8],
    start: u64,
) -> Result<Vec<Cell>> {
    let mut cells = Vec::with_capacity(columns.len());
    let layout = &group.layout;
    for &column in columns {
        let channel =
            layout.channels().get(column).copied().ok_or_else(|| {
                Fault::new(Code::Selection, format!("unknown column index {column}"))
            })?;
        let delta = layout.offset(column).expect("validated column index") as usize;
        let end = delta + usize::from(channel.width.bytes());
        let absolute = start + delta as u64;
        let raw = decode_word(&bytes[delta..end], channel, group.order)
            .map_err(|fault| fault.at(absolute))?;
        cells.push(Cell {
            channel,
            offset: absolute,
            raw,
        });
    }
    Ok(cells)
}
