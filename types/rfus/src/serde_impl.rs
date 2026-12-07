use serde::de::{self, DeserializeOwned, Unexpected, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::marker::PhantomData;
use std::str::FromStr;

use crate::types::{
    FrequencyHz, FrequencyRange, FrequencyRanges, Hertz, SampleRateSps, ScanTarget,
};

impl Serialize for Hertz {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serialize_scalar(self, serializer)
    }
}

impl<'de> Deserialize<'de> for Hertz {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserialize_scalar(deserializer)
    }
}

impl Serialize for FrequencyHz {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serialize_scalar(self, serializer)
    }
}

impl<'de> Deserialize<'de> for FrequencyHz {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserialize_scalar(deserializer)
    }
}

impl Serialize for FrequencyRange {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        /// Serialized range endpoints in whole hertz.
        #[derive(Serialize)]
        struct Range {
            /// Validated lower endpoint.
            lower: u64,

            /// Validated upper endpoint.
            upper: u64,
        }

        Range {
            lower: self.lower().hz(),
            upper: self.upper().hz(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FrequencyRange {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        /// Binary-format form: the `{ lower, upper }` struct as serialized.
        #[derive(Deserialize)]
        struct Endpoints {
            /// Lower endpoint before checking the range ordering.
            lower: FrequencyHz,

            /// Upper endpoint before checking the range ordering.
            upper: FrequencyHz,
        }

        /// Human-readable forms: a range string or an explicit `{ lower, upper }`
        /// map. A struct variant, unlike a derived struct, rejects `[lower, upper]`.
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            /// Range written using the ordinary range-string grammar.
            String(String),

            /// Map with separately deserialized endpoints.
            Object {
                /// Lower endpoint before range validation.
                lower: FrequencyHz,

                /// Upper endpoint before range validation.
                upper: FrequencyHz,
            },
        }

        let (lower, upper) = if deserializer.is_human_readable() {
            match Repr::deserialize(deserializer)? {
                Repr::String(value) => {
                    return FrequencyRange::from_str(&value).map_err(de::Error::custom);
                }
                Repr::Object { lower, upper } => (lower, upper),
            }
        } else {
            let Endpoints { lower, upper } = Endpoints::deserialize(deserializer)?;
            (lower, upper)
        };
        FrequencyRange::new(lower, upper).map_err(de::Error::custom)
    }
}

impl Serialize for FrequencyRanges {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.as_slice().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FrequencyRanges {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let ranges = Vec::<FrequencyRange>::deserialize(deserializer)?;
        FrequencyRanges::new(ranges).map_err(de::Error::custom)
    }
}

impl Serialize for SampleRateSps {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serialize_scalar(self, serializer)
    }
}

impl<'de> Deserialize<'de> for SampleRateSps {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserialize_scalar(deserializer)
    }
}

/// Serialize a scalar unit as its raw integer, in every format.
fn serialize_scalar<T, S>(value: &T, serializer: S) -> Result<S::Ok, S::Error>
where
    T: NumberOrStringUnit,
    S: Serializer,
{
    value.to_raw().serialize(serializer)
}

/// Deserialize a scalar unit: the raw integer it serializes as in binary formats,
/// or an integer or human-readable string otherwise.
fn deserialize_scalar<'de, T, D>(deserializer: D) -> Result<T, D::Error>
where
    T: NumberOrStringUnit,
    D: Deserializer<'de>,
{
    if deserializer.is_human_readable() {
        deserializer.deserialize_any(NumberOrStringVisitor::<T>::new())
    } else {
        T::Raw::deserialize(deserializer).and_then(|raw| T::from_number(raw.into()))
    }
}

/// Scalar unit type that deserializes from either a raw integer or a human-readable string.
trait NumberOrStringUnit: Sized {
    /// Integer type the unit serializes as; read directly in binary formats.
    ///
    /// This fixes the binary wire width, so changing it is a format break.
    type Raw: Serialize + DeserializeOwned + Into<u64>;

    /// `expecting` text shown when the input is neither an integer nor a string.
    const EXPECTING: &'static str;

    /// Return the raw integer the value serializes as.
    fn to_raw(&self) -> Self::Raw;

    /// Build the value from a raw integer in the base unit.
    fn from_number<E>(value: u64) -> Result<Self, E>
    where
        E: de::Error;

    /// Build the value from a human-readable string.
    fn from_string<E>(value: &str) -> Result<Self, E>
    where
        E: de::Error;
}

/// Visitor that dispatches integers and strings to a [`NumberOrStringUnit`] type.
struct NumberOrStringVisitor<T>(PhantomData<T>);

impl<T> NumberOrStringVisitor<T> {
    /// Create the visitor for `T`.
    const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<T> Visitor<'_> for NumberOrStringVisitor<T>
where
    T: NumberOrStringUnit,
{
    type Value = T;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(T::EXPECTING)
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        T::from_number(value)
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        // Formats such as TOML carry every integer as i64.
        let value =
            u64::try_from(value).map_err(|_| E::invalid_value(Unexpected::Signed(value), &self))?;
        T::from_number(value)
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        T::from_string(value)
    }
}

impl NumberOrStringUnit for Hertz {
    type Raw = u64;

    const EXPECTING: &'static str = "a quantity as Hz number or human-readable string";

    fn to_raw(&self) -> u64 {
        self.hz()
    }

    fn from_number<E>(value: u64) -> Result<Self, E>
    where
        E: de::Error,
    {
        Ok(Hertz::new(value))
    }

    fn from_string<E>(value: &str) -> Result<Self, E>
    where
        E: de::Error,
    {
        Hertz::from_str(value).map_err(E::custom)
    }
}

impl NumberOrStringUnit for FrequencyHz {
    type Raw = u64;

    const EXPECTING: &'static str = "a frequency as Hz number or human-readable string";

    fn to_raw(&self) -> u64 {
        self.hz()
    }

    fn from_number<E>(value: u64) -> Result<Self, E>
    where
        E: de::Error,
    {
        Ok(FrequencyHz::new(value))
    }

    fn from_string<E>(value: &str) -> Result<Self, E>
    where
        E: de::Error,
    {
        FrequencyHz::from_str(value).map_err(E::custom)
    }
}

impl NumberOrStringUnit for SampleRateSps {
    type Raw = u32;

    const EXPECTING: &'static str = "a sample rate as S/s number or human-readable string";

    fn to_raw(&self) -> u32 {
        self.sps()
    }

    fn from_number<E>(value: u64) -> Result<Self, E>
    where
        E: de::Error,
    {
        let value = u32::try_from(value).map_err(E::custom)?;
        Ok(SampleRateSps::new(value))
    }

    fn from_string<E>(value: &str) -> Result<Self, E>
    where
        E: de::Error,
    {
        SampleRateSps::from_str(value).map_err(E::custom)
    }
}

impl Serialize for ScanTarget {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            ScanTarget::Static(freq) => {
                /// Map representation of a single-frequency target.
                #[derive(Serialize)]
                struct Static {
                    /// Target frequency in whole hertz.
                    static_frequency: u64,
                }
                Static {
                    static_frequency: freq.hz(),
                }
                .serialize(serializer)
            }
            ScanTarget::Ranges(ranges) => {
                /// Map representation of a ranged target.
                #[derive(Serialize)]
                struct Ranges<'a> {
                    /// Nonempty slice of validated ranges in input order.
                    ranges: &'a [FrequencyRange],
                }
                Ranges {
                    ranges: ranges.as_slice(),
                }
                .serialize(serializer)
            }
        }
    }
}

// `ScanTarget` stays untagged in every format, so it needs a self-describing
// one (JSON, TOML, CBOR); bincode-style formats cannot carry it. Within CBOR or
// MessagePack its buffered fields are read as human-readable, so nested range
// strings still parse there.
impl<'de> Deserialize<'de> for ScanTarget {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        /// Untagged input representations recognized for scan targets.
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            /// Scalar or range list written using the ordinary string grammar.
            String(String),

            /// Map containing a single tuning frequency.
            Static {
                /// Frequency parsed from an integer or a unit-bearing string.
                static_frequency: FrequencyHz,
            },

            /// Map containing a nonempty list of ranges.
            Ranges {
                /// Ranges validated individually and as a nonempty list.
                ranges: FrequencyRanges,
            },
        }

        match Repr::deserialize(deserializer)? {
            Repr::String(value) => ScanTarget::from_str(&value).map_err(de::Error::custom),
            Repr::Static { static_frequency } => Ok(ScanTarget::Static(static_frequency)),
            Repr::Ranges { ranges } => Ok(ScanTarget::Ranges(ranges)),
        }
    }
}
