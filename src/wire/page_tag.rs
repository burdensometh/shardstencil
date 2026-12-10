use crate::model::{Code, Fault, Result};

/// Marker stored in group-header bytes 28..32 for a paged group.
///
/// The four reserved bytes of a [`super::GroupHeader`] are zero in every legacy
/// SSW1/SSW2 archive. A little-endian word equal to `PG1!` selects the
/// independently checksummed page encoding documented in FORMAT.md.
pub const GROUP_PAGE_MARKER: u32 = u32::from_le_bytes(*b"PG1!");

/// Storage encoding of a group body, selected by the group-header marker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageTag {
    /// Legacy encoding: one CRC-32 over channel descriptors and every row byte.
    Whole,
    /// Paged encoding: per-page CRCs plus a CRC-protected attribution table.
    Paged,
}

impl PageTag {
    pub const fn marker(self) -> u32 {
        match self {
            Self::Whole => 0,
            Self::Paged => GROUP_PAGE_MARKER,
        }
    }

    pub fn from_marker(value: u32, at: u64) -> Result<Self> {
        match value {
            0 => Ok(Self::Whole),
            GROUP_PAGE_MARKER => Ok(Self::Paged),
            _ => Err(Fault::new(
                Code::GroupHeader,
                format!("unsupported group page layout marker {value:08x}"),
            )
            .at(at)),
        }
    }
}
