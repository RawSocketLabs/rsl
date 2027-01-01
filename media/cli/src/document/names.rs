//! Identify paths in a rejected request without materializing the plan.
//! A later error or a short read must never discard an earlier match.

use std::fmt;
use std::path::PathBuf;

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

/// The two fields a diagnostic could inadvertently write to.
#[derive(Default)]
pub(super) struct Names {
    /// Original input and destination, in that order.
    pub(super) paths: [Option<PathBuf>; 2],

    /// More than one value for the same path.
    pub(super) ambiguous: bool,
}

pub(super) fn read(bytes: &[u8]) -> Names {
    let mut names = Names::default();
    let mut input = serde_json::Deserializer::from_slice(bytes);
    let _ = Fields::Plan(&mut names).deserialize(&mut input);
    names
}

/// Visit only the two objects on the way to a path.
enum Fields<'a> {
    /// Outermost document.
    Plan(&'a mut Names),

    /// The request object.
    Request(&'a mut Names),

    /// Either name may be malformed. Still read the other one.
    Path(&'a mut Names, usize),
}

impl<'de> DeserializeSeed<'de> for Fields<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, input: D) -> Result<(), D::Error> {
        input.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Fields<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a plan or request object")
    }

    fn visit_map<M: MapAccess<'de>>(mut self, mut map: M) -> Result<(), M::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match (&mut self, key.as_str()) {
                (Self::Plan(names), "request") => map.next_value_seed(Fields::Request(names))?,
                (Self::Request(names), "input" | "destination") => {
                    map.next_value_seed(Fields::Path(names, usize::from(key == "destination")))?;
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }

    fn visit_str<E>(self, text: &str) -> Result<(), E> {
        if let Self::Path(names, slot) = self {
            names.ambiguous |= names.paths[slot].replace(PathBuf::from(text)).is_some();
        }
        Ok(())
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut items: S) -> Result<(), S::Error> {
        while items.next_element::<IgnoredAny>()?.is_some() {}
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
}
