use super::Crc32;
use crate::model::{Layout, Signedness};

/// Domain separation prefix so a calibration seal can never be mistaken for a
/// body CRC computed over the same numeric value.
const SEAL_PREFIX: &[u8; 8] = b"SSW-CAL1";

/// Independent per-group calibration seal used by SSW3.
///
/// The seal covers every channel's scale declaration (places, gain, bias) plus
/// the identity fields that bind the scale to its channel. It is stored in the
/// group's directory entry, whose bytes are protected by the directory CRC in
/// the file header. The group body CRC lives inside the group span instead, so
/// the two checksums are physically independent: rewriting a group's decimal
/// scale and recomputing its body CRC leaves the directory seal stale.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CalibrationSeal;

/// Fixed width of one sealed channel record.
pub const SEAL_RECORD_SIZE: usize = 31;

impl CalibrationSeal {
    pub fn digest(layout: &Layout) -> u32 {
        let mut checksum = Crc32::default();
        checksum.update(SEAL_PREFIX);
        let mut record = [0; SEAL_RECORD_SIZE];
        for channel in layout.channels() {
            record[..4].copy_from_slice(&channel.id.to_le_bytes());
            record[4] = channel.width.bytes();
            record[5] = u8::from(channel.signedness == Signedness::Signed);
            record[6] = channel.calibration.places();
            record[8..16].copy_from_slice(&channel.calibration.gain().to_le_bytes());
            record[16..24].copy_from_slice(&channel.calibration.bias().to_le_bytes());
            record[24..26].copy_from_slice(&channel.unit.to_le_bytes());
            checksum.update(&record);
        }
        checksum.finish()
    }

    pub fn verify(layout: &Layout, expected: u32) -> bool {
        Self::digest(layout) == expected
    }
}
