//! JSON for RF scalars and ranges, with unit strings accepted on input.
use std::borrow::Cow;
use std::str::FromStr;

use wire::json::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};

use crate::{FrequencyHz, FrequencyRange, FrequencyRanges, Hertz, ParseUnitError, SampleRateSps};

/// Use the constructor's integer width for numbers and the unit's own grammar for strings.
macro_rules! scalar {
    ($unit:ty, $raw:ty, $get:ident) => {
        impl Encode for $unit {
            fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
                self.$get().encode(out)
            }
        }

        impl<'de> Decode<'de> for $unit {
            fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
                if input.starts_string() {
                    input
                        .convert::<Cow<'de, str>, Parsed<Self>>()
                        .map(|parsed| parsed.0)
                } else {
                    <$raw>::decode(input).map(Self::new)
                }
            }
        }
    };
}

scalar!(Hertz, u64, hz);
scalar!(FrequencyHz, u64, hz);
scalar!(SampleRateSps, u32, sps);

/// Keep JSON conversions private while retaining the parser error and offset.
struct Parsed<T>(T);

impl<T: FromStr<Err = ParseUnitError>> TryFrom<Cow<'_, str>> for Parsed<T> {
    type Error = ParseUnitError;

    fn try_from(value: Cow<'_, str>) -> Result<Self, Self::Error> {
        value.parse().map(Self)
    }
}

impl Encode for FrequencyRange {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.object(|object| {
            object.field("lower", &self.lower())?;
            object.field("upper", &self.upper())
        })
    }
}

impl<'de> Decode<'de> for FrequencyRange {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        if input.starts_string() {
            input
                .convert::<Cow<'de, str>, Parsed<Self>>()
                .map(|parsed| parsed.0)
        } else {
            input.convert::<Endpoints, Self>()
        }
    }
}

/// Both endpoints are required before checking their order.
struct Endpoints {
    /// Start of the range in hertz.
    lower: FrequencyHz,

    /// End of the range in hertz.
    upper: FrequencyHz,
}

impl<'de> Decode<'de> for Endpoints {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input.object(|object| {
            let mut lower = None;
            let mut upper = None;
            object.each(|key, value| {
                match key {
                    "lower" => lower = Some(FrequencyHz::decode(value)?),
                    "upper" => upper = Some(FrequencyHz::decode(value)?),
                    _ => value.skip()?,
                }
                Ok(())
            })?;
            Ok(Self {
                lower: lower.ok_or_else(|| object.missing("lower"))?,
                upper: upper.ok_or_else(|| object.missing("upper"))?,
            })
        })
    }
}

impl TryFrom<Endpoints> for FrequencyRange {
    type Error = ParseUnitError;

    fn try_from(value: Endpoints) -> Result<Self, Self::Error> {
        Self::new(value.lower, value.upper)
    }
}

impl Encode for FrequencyRanges {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        self.as_slice().encode(out)
    }
}

impl<'de> Decode<'de> for FrequencyRanges {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input
            .convert::<Vec<FrequencyRange>, Parsed<Self>>()
            .map(|parsed| parsed.0)
    }
}

impl TryFrom<Vec<FrequencyRange>> for Parsed<FrequencyRanges> {
    type Error = ParseUnitError;

    fn try_from(ranges: Vec<FrequencyRange>) -> Result<Self, Self::Error> {
        FrequencyRanges::new(ranges).map(Self)
    }
}
