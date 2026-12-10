use super::bytes::{i64_at, put, require_zero, u16_at, u32_at, u64_at};
use crate::model::{
    Calibration, Channel, Code, Fault, Result, Signedness, Version, Width, Word,
};

pub const CHANNEL_SIZE: usize = 32;
/// Bytes appended to a channel descriptor when the group declares reserved codes:
/// one presence byte and the raw code's little-endian bit pattern.
pub const CHANNEL_RESERVED_SIZE: usize = 9;
pub const CHANNEL_EXTENDED_SIZE: usize = CHANNEL_SIZE + CHANNEL_RESERVED_SIZE;

pub const fn channel_size(extended: bool) -> usize {
    if extended {
        CHANNEL_EXTENDED_SIZE
    } else {
        CHANNEL_SIZE
    }
}

pub fn encode_channel(channel: Channel, version: Version, extended: bool) -> Vec<u8> {
    let mut bytes = vec![0; channel_size(extended)];
    put(&mut bytes, 0, &channel.id.to_le_bytes());
    bytes[4] = channel.width.bytes();
    bytes[5] = u8::from(channel.signedness == Signedness::Signed);
    if version == Version::V2 {
        bytes[6] = channel.calibration.places();
    }
    put(&mut bytes, 8, &channel.calibration.gain().to_le_bytes());
    put(&mut bytes, 16, &channel.calibration.bias().to_le_bytes());
    put(&mut bytes, 24, &channel.unit.to_le_bytes());
    if extended {
        let mask = width_mask(channel.width);
        match channel.reserved {
            None => bytes[CHANNEL_SIZE] = 0,
            Some(reserved) => {
                bytes[CHANNEL_SIZE] = 1;
                let bits = (reserved.value() as u64) & mask;
                put(&mut bytes, CHANNEL_SIZE + 1, &bits.to_le_bytes());
            }
        }
    }
    bytes
}

pub fn decode_channel(
    bytes: &[u8],
    version: Version,
    shared_places: u8,
    at: u64,
) -> Result<Channel> {
    if bytes.len() != CHANNEL_SIZE && bytes.len() != CHANNEL_EXTENDED_SIZE {
        return Err(Fault::new(Code::Layout, "channel descriptor has wrong length").at(at));
    }
    let id = u32_at(bytes, 0);
    if id == 0 {
        return Err(Fault::new(Code::Layout, "channel id is zero").at(at));
    }
    let width = Width::from_bytes(bytes[4]).map_err(|fault| fault.at(at + 4))?;
    let signedness = match bytes[5] {
        0 => Signedness::Unsigned,
        1 => Signedness::Signed,
        _ => return Err(Fault::new(Code::Layout, "invalid signedness byte").at(at + 5)),
    };
    let places = match version {
        Version::V1 => {
            require_zero(&bytes[6..7], Code::Scale, at + 6)?;
            shared_places
        }
        Version::V2 => bytes[6],
    };
    require_zero(&bytes[7..8], Code::Layout, at + 7)?;
    require_zero(&bytes[26..32], Code::Layout, at + 26)?;
    let gain = i64_at(bytes, 8);
    let bias = i64_at(bytes, 16);
    let scale_offset = if gain == 0 { at + 8 } else { at + 6 };
    let calibration =
        Calibration::new(gain, bias, places).map_err(|fault| fault.at(scale_offset))?;
    let reserved = if bytes.len() == CHANNEL_EXTENDED_SIZE {
        decode_reserved(bytes, width, signedness, at + CHANNEL_SIZE as u64)?
    } else {
        None
    };
    Ok(Channel {
        id,
        width,
        signedness,
        calibration,
        unit: u16_at(bytes, 24),
        reserved,
    })
}

fn width_mask(width: Width) -> u64 {
    match width.bits() {
        64 => u64::MAX,
        bits => (1_u64 << bits) - 1,
    }
}

fn decode_reserved(
    bytes: &[u8],
    width: Width,
    signedness: Signedness,
    at: u64,
) -> Result<Option<Word>> {
    match bytes[CHANNEL_SIZE] {
        0 => {
            let rest = &bytes[CHANNEL_SIZE + 1..CHANNEL_EXTENDED_SIZE];
            require_zero(rest, Code::Layout, at + 1)?;
            Ok(None)
        }
        1 => {
            let mask = width_mask(width);
            let bits = u64_at(bytes, CHANNEL_SIZE + 1) & mask;
            let mut value = i128::from(bits);
            if signedness == Signedness::Signed {
                let sign = 1_u64 << (u32::from(width.bits()) - 1);
                if bits & sign != 0 {
                    value -= 1_i128 << width.bits();
                }
            }
            Word::new(value).map(Some).map_err(|fault| fault.at(at))
        }
        _ => Err(Fault::new(Code::Layout, "invalid reserved-code presence byte").at(at)),
    }
}
