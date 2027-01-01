//! Match the saved result against a fresh plan without building a second
//! tree from arbitrary JSON. The shape check has already rejected duplicate
//! keys. Comparing each key and the count therefore permits any key order.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;

use serde::de::{DeserializeSeed, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::Buffer;

/// The regenerated report, with a compact representation for large playlists.
#[derive(Deserialize)]
struct Expected {
    /// The repeated part of a playlist, stored without a tree of maps per segment.
    segments: Option<Vec<Segment>>,

    /// The regenerated DASH audio representation has its own compact
    /// segment array. Only the local forecast is deserialized this way.
    audio: Option<Box<Expected>>,

    /// Other output details, including the actual playlist text.
    #[serde(flatten)]
    fields: BTreeMap<String, Value>,
}

/// One segment in the saved playlist.
#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Segment {
    /// Half-open byte offsets.
    bytes: Range<u64>,

    /// Cumulative presentation time.
    end: End,
}

/// Exact time of a segment boundary in its native clock.
#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct End {
    /// Time since the start.
    ticks: u64,

    /// Clock used for this boundary.
    ticks_per_second: u32,
}

pub(super) fn matches(bytes: &[u8], current: impl Serialize) -> serde_json::Result<bool> {
    let mut buffer = Buffer::default();
    serde_json::to_writer(&mut buffer, &current)?;
    let expected: Expected = serde_json::from_slice(&buffer.0)?;
    drop(buffer);

    // Parsing and shape errors were reported before the source was opened.
    // A mismatch here always means the job would have a different result.
    let mut input = serde_json::Deserializer::from_slice(bytes);
    Ok(Check::Document(&expected).deserialize(&mut input).is_ok())
}

/// What to compare at the current position in the saved document.
enum Check<'a> {
    /// Skip the already checked request and identity.
    Document(&'a Expected),

    /// The report can include an array of timed byte ranges.
    Report(&'a Expected),

    /// Check segments individually in presentation order.
    Segments(&'a [Segment]),

    /// A field of the regenerated report.
    Field(&'a Value),
}

impl<'de> DeserializeSeed<'de> for Check<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, input: D) -> Result<(), D::Error> {
        input.deserialize_any(self)
    }
}

fn different<E: Error>() -> E {
    E::custom("different planned output")
}

impl Check<'_> {
    fn scalar<E: Error>(&self, value: &Value) -> Result<(), E> {
        match self {
            Self::Field(actual) if *actual == value => Ok(()),
            _ => Err(different()),
        }
    }
}

impl<'de> Visitor<'de> for Check<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the planned output")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        let required = match self {
            Self::Document(_) => 1,
            Self::Report(r) => {
                r.fields.len() + usize::from(r.segments.is_some()) + usize::from(r.audio.is_some())
            }
            Self::Field(Value::Object(fields)) => fields.len(),
            _ => return Err(different()),
        };
        let mut count = 0;
        while let Some(key) = map.next_key::<String>()? {
            let check = match self {
                Self::Document(report) if key == "expected" => Self::Report(report),
                Self::Document(_) => {
                    map.next_value::<IgnoredAny>()?;
                    continue;
                }
                Self::Report(report) if key == "audio" => {
                    Self::Report(report.audio.as_deref().ok_or_else(different)?)
                }
                Self::Report(report) if key == "segments" => {
                    Self::Segments(report.segments.as_deref().ok_or_else(different)?)
                }
                Self::Report(report) => Self::Field(report.fields.get(&key).ok_or_else(different)?),
                Self::Field(Value::Object(fields)) => {
                    Self::Field(fields.get(&key).ok_or_else(different)?)
                }
                _ => return Err(different()),
            };
            map.next_value_seed(check)?;
            count += 1;
        }
        if count != required {
            return Err(different());
        }
        Ok(())
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut items: S) -> Result<(), S::Error> {
        match self {
            Self::Segments(segments) => {
                for segment in segments {
                    if items.next_element::<Segment>()?.as_ref() != Some(segment) {
                        return Err(different());
                    }
                }
            }
            Self::Field(Value::Array(values)) => {
                for value in values {
                    items
                        .next_element_seed(Self::Field(value))?
                        .ok_or_else(different)?;
                }
            }
            _ => return Err(different()),
        }
        if items.next_element::<IgnoredAny>()?.is_some() {
            return Err(different());
        }
        Ok(())
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<(), E> {
        match self {
            Self::Field(Value::String(value)) if value == text => Ok(()),
            _ => Err(different()),
        }
    }

    fn visit_unit<E: Error>(self) -> Result<(), E> {
        self.scalar(&Value::Null)
    }
    fn visit_bool<E: Error>(self, value: bool) -> Result<(), E> {
        self.scalar(&Value::Bool(value))
    }
    fn visit_i64<E: Error>(self, value: i64) -> Result<(), E> {
        self.scalar(&Value::from(value))
    }
    fn visit_u64<E: Error>(self, value: u64) -> Result<(), E> {
        self.scalar(&Value::from(value))
    }
    fn visit_f64<E: Error>(self, value: f64) -> Result<(), E> {
        self.scalar(&Value::from(value))
    }
}
