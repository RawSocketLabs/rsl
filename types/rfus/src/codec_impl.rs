//! JSON for whole-hertz quantities, with unit strings accepted on input.
use std::borrow::Cow;

use wire::json::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};

use crate::{Hertz, ParseUnitError};

impl Encode for Hertz {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        self.hz().encode(out)
    }
}

impl<'de> Decode<'de> for Hertz {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        if input.starts_string() {
            input
                .convert::<Cow<'de, str>, ParsedHertz>()
                .map(|parsed| parsed.0)
        } else {
            u64::decode(input).map(Self::new)
        }
    }
}

/// Keep the JSON string conversion private while retaining the parser error and offset.
struct ParsedHertz(Hertz);

impl TryFrom<Cow<'_, str>> for ParsedHertz {
    type Error = ParseUnitError;

    fn try_from(value: Cow<'_, str>) -> Result<Self, Self::Error> {
        value.parse().map(Self)
    }
}
