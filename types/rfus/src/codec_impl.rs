//! JSON for RF scalars, with unit strings accepted on input.
use std::borrow::Cow;
use std::str::FromStr;

use wire::json::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};

use crate::{FrequencyHz, Hertz, ParseUnitError, SampleRateSps};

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

/// Keep the JSON string conversion private while retaining the parser error and offset.
struct Parsed<T>(T);

impl<T: FromStr<Err = ParseUnitError>> TryFrom<Cow<'_, str>> for Parsed<T> {
    type Error = ParseUnitError;

    fn try_from(value: Cow<'_, str>) -> Result<Self, Self::Error> {
        value.parse().map(Self)
    }
}
