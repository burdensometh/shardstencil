use super::{Calibration, Code, Fault, Result};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Version {
    V1,
    V2,
}

impl Version {
    pub const fn number(self) -> u8 {
        match self {
            Self::V1 => 1,
            Self::V2 => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Order {
    Little,
    Big,
}

impl Order {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Little => "le",
            Self::Big => "be",
        }
    }
}

/// Byte-order declaration attached to a single channel.
///
/// A channel may inherit the byte order declared by its group (the legacy
/// behavior), or fix itself to little or big endian independently of the
/// acquisition board's group order. The channel descriptor order byte uses
/// codes `0`, `1`, `2`; code `0` is the reserved zero byte found in every
/// archive written before per-channel orders existed, so old archives keep
/// their original interpretation as inheritance.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ChannelOrder {
    #[default]
    Inherit,
    Little,
    Big,
}

impl ChannelOrder {
    pub const INHERIT_CODE: u8 = 0;
    pub const LITTLE_CODE: u8 = 1;
    pub const BIG_CODE: u8 = 2;

    pub const fn code(self) -> u8 {
        match self {
            Self::Inherit => Self::INHERIT_CODE,
            Self::Little => Self::LITTLE_CODE,
            Self::Big => Self::BIG_CODE,
        }
    }

    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            Self::INHERIT_CODE => Some(Self::Inherit),
            Self::LITTLE_CODE => Some(Self::Little),
            Self::BIG_CODE => Some(Self::Big),
            _ => None,
        }
    }

    /// Resolve the declaration against the group order that is in effect when
    /// the channel inherits.
    pub const fn resolve(self, group: Order) -> Order {
        match self {
            Self::Inherit => group,
            Self::Little => Order::Little,
            Self::Big => Order::Big,
        }
    }

    /// Canonical token used by the text and profile writers.
    pub const fn token(self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::Little => "le",
            Self::Big => "be",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Signedness {
    Signed,
    Unsigned,
}

impl Signedness {
    pub const fn token(self) -> char {
        match self {
            Self::Signed => 'i',
            Self::Unsigned => 'u',
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Width {
    W8,
    W16,
    W24,
    W32,
    W48,
    W64,
}

impl Width {
    pub fn from_bytes(bytes: u8) -> Result<Self> {
        match bytes {
            1 => Ok(Self::W8),
            2 => Ok(Self::W16),
            3 => Ok(Self::W24),
            4 => Ok(Self::W32),
            6 => Ok(Self::W48),
            8 => Ok(Self::W64),
            _ => Err(Fault::new(
                Code::Layout,
                format!("unsupported width {bytes} bytes"),
            )),
        }
    }

    pub const fn bytes(self) -> u8 {
        match self {
            Self::W8 => 1,
            Self::W16 => 2,
            Self::W24 => 3,
            Self::W32 => 4,
            Self::W48 => 6,
            Self::W64 => 8,
        }
    }

    pub const fn bits(self) -> u8 {
        self.bytes() * 8
    }

    pub const fn bounds(self, signedness: Signedness) -> (i128, i128) {
        let bits = self.bits();
        match signedness {
            Signedness::Signed => {
                let half = 1_i128 << (bits - 1);
                (-half, half - 1)
            }
            Signedness::Unsigned => (0, (1_i128 << bits) - 1),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Word(i128);

impl Word {
    pub fn new(raw: i128) -> Result<Self> {
        if raw < i128::from(i64::MIN) || raw > i128::from(u64::MAX) {
            return Err(Fault::new(
                Code::WordRange,
                "value is outside the global word domain",
            ));
        }
        Ok(Self(raw))
    }

    pub const fn value(self) -> i128 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Channel {
    pub id: u32,
    pub width: Width,
    pub signedness: Signedness,
    pub calibration: Calibration,
    pub unit: u16,
    pub order: ChannelOrder,
}

impl Channel {
    pub fn validate_word(self, word: Word) -> Result<()> {
        let (min, max) = self.width.bounds(self.signedness);
        if !(min..=max).contains(&word.value()) {
            return Err(Fault::new(
                Code::WordRange,
                format!(
                    "channel {} value {} outside {min}..={max}",
                    self.id,
                    word.value()
                ),
            ));
        }
        Ok(())
    }

    pub fn word_type(self) -> String {
        format!("{}{}", self.signedness.token(), self.width.bits())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Layout {
    channels: Vec<Channel>,
    starts: Vec<u32>,
    by_id: BTreeMap<u32, usize>,
    stride: u32,
}

impl Layout {
    pub fn new(channels: Vec<Channel>) -> Result<Self> {
        if channels.is_empty() || channels.len() > u16::MAX as usize {
            return Err(Fault::new(Code::Layout, "invalid channel count"));
        }
        let mut starts = Vec::with_capacity(channels.len());
        let mut by_id = BTreeMap::new();
        let mut stride = 0;
        for (column, channel) in channels.iter().enumerate() {
            if channel.id == 0 || by_id.insert(channel.id, column).is_some() {
                return Err(Fault::new(
                    Code::Layout,
                    format!("invalid or repeated channel {}", channel.id),
                ));
            }
            starts.push(stride);
            stride += u32::from(channel.width.bytes());
        }
        Ok(Self {
            channels,
            starts,
            by_id,
            stride,
        })
    }

    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }

    pub const fn stride(&self) -> u32 {
        self.stride
    }

    pub fn column(&self, id: u32) -> Option<usize> {
        self.by_id.get(&id).copied()
    }

    pub fn offset(&self, column: usize) -> Option<u32> {
        self.starts.get(column).copied()
    }

    pub fn check_version(&self, version: Version) -> Result<u8> {
        if version == Version::V2 {
            return Ok(0);
        }
        let first = self.channels[0].calibration.places();
        if self
            .channels
            .iter()
            .any(|channel| channel.calibration.places() != first)
        {
            return Err(Fault::new(
                Code::Scale,
                "SSW1 requires a shared scale within a group",
            ));
        }
        Ok(first)
    }

    pub fn validate_row(&self, words: &[Word]) -> Result<()> {
        if self.channels.len() != words.len() {
            return Err(Fault::new(
                Code::Layout,
                "row word count differs from layout",
            ));
        }
        for (channel, word) in self.channels.iter().zip(words.iter().copied()) {
            channel.validate_word(word)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Group {
    pub id: u32,
    pub parent: Option<u32>,
    pub order: Order,
    pub layout: Layout,
}

impl Group {
    pub fn new(id: u32, parent: Option<u32>, order: Order, layout: Layout) -> Result<Self> {
        if id == 0 || parent == Some(0) || parent == Some(id) {
            return Err(
                Fault::new(Code::Hierarchy, "invalid group or parent identity").in_group(id),
            );
        }
        Ok(Self {
            id,
            parent,
            order,
            layout,
        })
    }
}
