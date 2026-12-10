use super::{Code, Decimal, Fault, Result};
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug)]
pub enum Bound {
    Included(Decimal),
    Excluded(Decimal),
}

impl Bound {
    fn value(self) -> Decimal {
        match self {
            Self::Included(decimal) | Self::Excluded(decimal) => decimal,
        }
    }

    fn permits(self, ordering: Ordering, okay: Ordering) -> bool {
        ordering == okay || (ordering == Ordering::Equal && matches!(self, Self::Included(_)))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MeasurementRange {
    lower: Option<Bound>,
    upper: Option<Bound>,
    unit: Option<u16>,
}

impl MeasurementRange {
    pub fn new(lower: Option<Bound>, upper: Option<Bound>, unit: Option<u16>) -> Result<Self> {
        if let (Some(lower), Some(upper)) = (lower, upper) {
            let ordering = lower.value().cmp(&upper.value());
            if ordering == Ordering::Greater {
                return Err(Fault::new(
                    Code::Selection,
                    "measurement lower bound exceeds upper bound",
                ));
            }
        }
        Ok(Self { lower, upper, unit })
    }

    pub fn matches(self, value: Decimal, unit: u16) -> bool {
        self.matches_measurement(value, unit)
    }

    /// A blank failure measurement is never a measurement, so any numeric
    /// bound excludes it while a unit-only filter still admits it for display.
    pub fn matches_measurement(self, value: Decimal, unit: u16) -> bool {
        if !self.matches_unit(unit) {
            return false;
        }
        let above = self
            .lower
            .is_none_or(|bound| bound.permits(value.cmp(&bound.value()), Ordering::Greater));
        let below = self
            .upper
            .is_none_or(|bound| bound.permits(value.cmp(&bound.value()), Ordering::Less));
        above && below
    }

    pub const fn has_numeric_bounds(self) -> bool {
        self.lower.is_some() || self.upper.is_some()
    }

    pub fn matches_unit(self, unit: u16) -> bool {
        self.unit.is_none_or(|selected| selected == unit)
    }
}
