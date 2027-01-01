//! Check the JSON structure before serde can discard a duplicate member
//! or interpret a positional array as a struct. Retain keys only as long
//! as their enclosing object is open, including in large playlists.

use std::collections::BTreeSet;
use std::fmt;

use super::Selection;
use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};

/// A map must have unique keys even when deserializing into a free-form
/// report. Only the structural distinctions lost by the typed parse need
/// to be checked here.
#[derive(Clone, Copy)]
enum Shape {
    /// Top-level document.
    Document,

    /// The outcome can have a segment list.
    Expected,

    /// A copy forecast nested in a playlist.
    Media,

    /// A planned file description includes one object per output track.
    Report,

    /// The track records of a planned file.
    Records,

    /// An explicit list of track indexes. Limit its length before allocation.
    Tracks,

    /// An array of segment objects, never null.
    Segments,

    /// One segment with two nested records.
    Segment,

    /// A record that serde would otherwise also accept as a tuple.
    Object,

    /// A field whose shape is checked by the typed parser or value comparison.
    Any,
}

pub(super) fn check(bytes: &[u8]) -> serde_json::Result<()> {
    let mut input = serde_json::Deserializer::from_slice(bytes);
    Shape::Document.deserialize(&mut input)?;
    input.end()
}

impl<'de> DeserializeSeed<'de> for Shape {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, input: D) -> Result<(), D::Error> {
        match self {
            Self::Segments | Self::Tracks | Self::Records => input.deserialize_seq(self),
            Self::Any => input.deserialize_any(self),
            _ => input.deserialize_map(self),
        }
    }
}

impl<'de> Visitor<'de> for Shape {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Segments => "an array of segments",
            Self::Tracks => "an array of track numbers",
            Self::Records => "an array of track descriptions",
            Self::Any => "a JSON value",
            _ => "a JSON object",
        })
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        let mut names = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            let shape = match (self, key.as_str()) {
                (Self::Document, "expected") => Self::Expected,
                (Self::Expected, "segments") => Self::Segments,
                (Self::Expected, "media") => Self::Media,
                (Self::Expected | Self::Media, "tracks") | (_, "numbers") => Self::Tracks,
                (Self::Expected | Self::Media, "result") => Self::Report,
                (Self::Report, "tracks") => Self::Records,
                (Self::Document, "source") | (Self::Segment, "bytes" | "end") => Self::Object,
                _ => Self::Any,
            };
            if !names.insert(key) {
                return Err(M::Error::custom("duplicate field in saved plan"));
            }
            map.next_value_seed(shape)?;
        }
        Ok(())
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut items: S) -> Result<(), S::Error> {
        if matches!(self, Self::Tracks) {
            for _ in 0..Selection::LIMIT {
                if items.next_element::<u32>()?.is_none() {
                    return Ok(());
                }
            }
            if items.next_element::<u32>()?.is_some() {
                return Err(S::Error::custom(
                    "a saved plan accepts at most 4096 track numbers",
                ));
            }
        } else {
            // Only track indexes are scalar arrays. The report's other
            // lists contain records, including result.tracks and caveats.
            let element = if matches!(self, Self::Segments) {
                Self::Segment
            } else {
                Self::Object
            };
            let mut count = 0_usize;
            while items.next_element_seed(element)?.is_some() {
                count += 1;
                if matches!(self, Self::Records) && count > Selection::LIMIT {
                    return Err(S::Error::custom(
                        "a planned file can contain at most 4096 tracks",
                    ));
                }
            }
        }
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
}
