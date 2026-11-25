use super::{Code, Fault, Result};
use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

pub const MAX_PLACES: u8 = 18;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Calibration {
    gain: i64,
    bias: i64,
    places: u8,
}

impl Calibration {
    pub const IDENTITY: Self = Self {
        gain: 1,
        bias: 0,
        places: 0,
    };

    pub fn new(gain: i64, bias: i64, places: u8) -> Result<Self> {
        if gain == 0 {
            return Err(Fault::new(Code::Scale, "gain must be nonzero"));
        }
        if places > MAX_PLACES {
            return Err(Fault::new(Code::Scale, "scale exceeds 18 places"));
        }
        Ok(Self { gain, bias, places })
    }

    pub const fn gain(self) -> i64 {
        self.gain
    }

    pub const fn bias(self) -> i64 {
        self.bias
    }

    pub const fn places(self) -> u8 {
        self.places
    }

    pub fn apply(self, raw: super::Word) -> Decimal {
        Decimal {
            coefficient: raw.value() * i128::from(self.gain) + i128::from(self.bias),
            places: self.places,
        }
    }

    pub fn inverse_exact(self, value: Decimal) -> Result<super::Word> {
        let exponent = self.places.abs_diff(value.places);
        let power = 10_i128.pow(u32::from(exponent));
        let coefficient = if self.places >= value.places {
            value.coefficient.checked_mul(power).ok_or_else(|| {
                Fault::new(
                    Code::WordRange,
                    "measurement exceeds target coefficient domain",
                )
            })?
        } else {
            if value.coefficient % power != 0 {
                return Err(Fault::new(
                    Code::Scale,
                    "measurement has no exact target coefficient",
                ));
            }
            value.coefficient / power
        };
        let adjusted = coefficient
            .checked_sub(i128::from(self.bias))
            .ok_or_else(|| Fault::new(Code::WordRange, "measurement exceeds target bias domain"))?;
        let gain = i128::from(self.gain);
        if adjusted.checked_rem(gain) != Some(0) {
            return Err(Fault::new(
                Code::Scale,
                "measurement lies between target words",
            ));
        }
        let raw = adjusted.checked_div(gain).ok_or_else(|| {
            Fault::new(
                Code::WordRange,
                "inverse measurement exceeds target word domain",
            )
        })?;
        super::Word::new(raw)
    }

    pub fn at_equivalent_places(self, places: u8) -> Result<Self> {
        if places > MAX_PLACES {
            return Err(Fault::new(Code::Scale, "scale exceeds 18 places"));
        }
        let distance = self.places.abs_diff(places);
        let power = 10_i64.pow(u32::from(distance));
        let (gain, bias) = if places < self.places {
            if self.gain % power != 0 || self.bias % power != 0 {
                return Err(Fault::new(Code::Scale, "cannot reduce scale exactly"));
            }
            (self.gain / power, self.bias / power)
        } else {
            let gain = self
                .gain
                .checked_mul(power)
                .ok_or_else(|| Fault::new(Code::Scale, "gain does not fit at the new scale"))?;
            let bias = self
                .bias
                .checked_mul(power)
                .ok_or_else(|| Fault::new(Code::Scale, "bias does not fit at the new scale"))?;
            (gain, bias)
        };
        Self::new(gain, bias, places)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Decimal {
    coefficient: i128,
    places: u8,
}

impl Decimal {
    pub const fn coefficient(self) -> i128 {
        self.coefficient
    }

    pub const fn places(self) -> u8 {
        self.places
    }

    pub fn normalized(mut self) -> Self {
        while self.places > 0 && self.coefficient % 10 == 0 {
            self.coefficient /= 10;
            self.places -= 1;
        }
        self
    }

    pub fn render(self, display_places: Option<u8>) -> Result<String> {
        let Some(places) = display_places else {
            return Ok(self.to_string());
        };
        if places > MAX_PLACES {
            return Err(Fault::new(Code::Scale, "display exceeds 18 places"));
        }
        if places >= self.places {
            let extra = usize::from(places - self.places);
            let mut result = self.to_string();
            if extra > 0 && self.places == 0 {
                result.push('.');
            }
            result.extend(std::iter::repeat_n('0', extra));
            return Ok(result);
        }
        let divisor = 10_i128.pow(u32::from(self.places - places));
        let quotient = self.coefficient / divisor;
        let remainder = self.coefficient % divisor;
        let doubled = remainder.abs() * 2;
        let increment = doubled > divisor || (doubled == divisor && quotient % 2 != 0);
        let rounded = quotient
            + if increment {
                self.coefficient.signum()
            } else {
                0
            };
        Ok(Self {
            coefficient: rounded,
            places,
        }
        .to_string())
    }
}

impl PartialEq for Decimal {
    fn eq(&self, other: &Self) -> bool {
        let left = self.normalized();
        let right = other.normalized();
        (left.coefficient, left.places) == (right.coefficient, right.places)
    }
}

impl Eq for Decimal {}

impl fmt::Display for Decimal {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = self.coefficient.unsigned_abs().to_string();
        let places = usize::from(self.places);
        if self.coefficient < 0 {
            out.write_str("-")?;
        }
        if places == 0 {
            return out.write_str(&digits);
        }
        if places >= digits.len() {
            out.write_str("0.")?;
            for _ in digits.len()..places {
                out.write_str("0")?;
            }
            return out.write_str(&digits);
        }
        let split = digits.len() - places;
        write!(out, "{}.{}", &digits[..split], &digits[split..])
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        let (left_integer, left_fraction) = self.ordered_parts();
        let (right_integer, right_fraction) = other.ordered_parts();
        (left_integer, left_fraction).cmp(&(right_integer, right_fraction))
    }
}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Decimal {
    fn ordered_parts(self) -> (i128, i128) {
        let divisor = 10_i128.pow(u32::from(self.places));
        let integer = self.coefficient / divisor;
        let remainder = self.coefficient % divisor;
        let fractional = remainder * 10_i128.pow(u32::from(MAX_PLACES - self.places));
        (integer, fractional)
    }
}

impl FromStr for Decimal {
    type Err = Fault;

    fn from_str(text: &str) -> Result<Self> {
        let (sign, digits) = match text.as_bytes().first() {
            Some(b'-') => ("-", &text[1..]),
            Some(b'+') => ("", &text[1..]),
            _ => ("", text),
        };
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        let bad_syntax = whole.is_empty()
            || !whole.bytes().all(|byte| byte.is_ascii_digit())
            || !fraction.bytes().all(|byte| byte.is_ascii_digit())
            || (digits.contains('.') && fraction.is_empty());
        if bad_syntax {
            return Err(Fault::new(
                Code::Selection,
                "expected a base-ten measurement with no exponent",
            ));
        }
        let whole = whole.trim_start_matches('0');
        let fraction = fraction.trim_end_matches('0');
        if fraction.len() > usize::from(MAX_PLACES) || whole.len() + fraction.len() > 39 {
            return Err(Fault::new(
                Code::Selection,
                "measurement is outside representable decimal domain",
            ));
        }
        if whole.is_empty() && fraction.is_empty() {
            return Ok(Self {
                coefficient: 0,
                places: 0,
            });
        }
        let coefficient = format!("{sign}{whole}{fraction}").parse().map_err(|_| {
            Fault::new(
                Code::Selection,
                "measurement coefficient is outside signed 128-bit range",
            )
        })?;
        Ok(Self {
            coefficient,
            places: fraction.len() as u8,
        }
        .normalized())
    }
}
