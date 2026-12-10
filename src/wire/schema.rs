use super::bytes::{channel_order, i64_at, put, require_zero, u16_at, u32_at};
use crate::model::{Calibration, Channel, Code, Fault, Result, Signedness, Version, Width};

pub const CHANNEL_SIZE: usize = 32;

pub fn encode_channel(channel: Channel, version: Version) -> [u8; CHANNEL_SIZE] {
    let mut bytes = [0; CHANNEL_SIZE];
    put(&mut bytes, 0, &channel.id.to_le_bytes());
    bytes[4] = channel.width.bytes();
    bytes[5] = u8::from(channel.signedness == Signedness::Signed);
    if version == Version::V2 {
        bytes[6] = channel.calibration.places();
    }
    // Offset 7 carries the per-channel order code; 0 is legacy "inherit".
    bytes[7] = channel.order.code();
    put(&mut bytes, 8, &channel.calibration.gain().to_le_bytes());
    put(&mut bytes, 16, &channel.calibration.bias().to_le_bytes());
    put(&mut bytes, 24, &channel.unit.to_le_bytes());
    bytes
}

pub fn decode_channel(
    bytes: &[u8; CHANNEL_SIZE],
    version: Version,
    shared_places: u8,
    at: u64,
) -> Result<Channel> {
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
    // Byte 7 is the channel order selector. An out-of-range value is reported
    // at this descriptor byte and fails only the group that owns the channel.
    let order = channel_order(bytes[7], at + 7)?;
    require_zero(&bytes[26..32], Code::Layout, at + 26)?;
    let gain = i64_at(bytes, 8);
    let bias = i64_at(bytes, 16);
    let scale_offset = if gain == 0 { at + 8 } else { at + 6 };
    let calibration =
        Calibration::new(gain, bias, places).map_err(|fault| fault.at(scale_offset))?;
    Ok(Channel {
        id,
        width,
        signedness,
        calibration,
        unit: u16_at(bytes, 24),
        order,
    })
}
