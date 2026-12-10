use super::TextWriter;
use crate::model::{
    Calibration, Channel, ChannelOrder, Group, Layout, Order, Result, Signedness, Version, Width,
    Word,
};
use std::io::Write;

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub version: Version,
    pub extra_rows: u32,
}

fn channel(
    id: u32,
    width: Width,
    signedness: Signedness,
    scale: Calibration,
    unit: u16,
) -> Channel {
    Channel {
        id,
        width,
        signedness,
        calibration: scale,
        unit,
        // The demonstration board keeps every channel on its group order.
        order: ChannelOrder::Inherit,
    }
}

pub fn sample(output: impl Write, options: Sample) -> Result<()> {
    let mut text = TextWriter::new(output, options.version)?;
    let narrow = Calibration::new(1, 0, 1)?;
    let wide = Calibration::new(-13, 21, if options.version == Version::V1 { 1 } else { 3 })?;
    let little = Group::new(
        30,
        None,
        Order::Little,
        Layout::new(vec![
            channel(2, Width::W24, Signedness::Signed, narrow, 41),
            channel(8, Width::W64, Signedness::Unsigned, wide, 50),
            channel(3, Width::W8, Signedness::Unsigned, narrow, 7),
        ])?,
    )?;
    text.begin(&little)?;
    raw(&mut text, &[-8_388_608, i128::from(u64::MAX), 255])?;
    raw(&mut text, &[-25, 0, 1])?;
    raw(&mut text, &[-15, 257, 2])?;
    raw(&mut text, &[25, 1, 0])?;
    for index in 0..options.extra_rows {
        let value = i128::from(index);
        raw(
            &mut text,
            &[(value % 16_777_216) - 8_388_608, value * 65537, value % 256],
        )?;
    }
    text.end()?;
    let big = Group::new(
        12,
        Some(30),
        Order::Big,
        Layout::new(vec![
            channel(2, Width::W64, Signedness::Signed, narrow, 41),
            channel(8, Width::W16, Signedness::Unsigned, narrow, 50),
            channel(6, Width::W48, Signedness::Unsigned, narrow, 63),
        ])?,
    )?;
    text.begin(&big)?;
    raw(&mut text, &[i128::from(i64::MIN), 258, (1_i128 << 48) - 1])?;
    raw(&mut text, &[i128::from(i64::MAX), 65407, 0x0102_0304_0506])?;
    text.end()?;
    let empty = Group::new(
        91,
        Some(12),
        Order::Little,
        Layout::new(vec![channel(2, Width::W32, Signedness::Signed, narrow, 41)])?,
    )?;
    text.begin(&empty)?;
    text.end()?;
    let independent = Group::new(
        77,
        None,
        Order::Big,
        Layout::new(vec![channel(
            3,
            Width::W24,
            Signedness::Unsigned,
            Calibration::IDENTITY,
            7,
        )])?,
    )?;
    text.begin(&independent)?;
    raw(&mut text, &[0x00de_adbe])?;
    text.end()?;
    text.finish()?;
    Ok(())
}

fn raw(text: &mut TextWriter<impl Write>, values: &[i128]) -> Result<()> {
    let words = values
        .iter()
        .copied()
        .map(Word::new)
        .collect::<Result<Vec<_>>>()?;
    text.row(&words)
}
