//! The types of which a program makes objects.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use super::Error;
use crate::fields::{Fields, NAME_WORDS, Name};

/// What Linux has to know about a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Shape {
    /// Bytes of a value.
    pub size: u32,

    /// The parts that belong to Linux.
    pub fields: Fields,
}

/// Every type that a program uses for its objects.
#[derive(Default)]
pub(super) struct Shapes {
    /// The types by name.
    pub by_name: BTreeMap<Name, Shape>,

    /// Offset of each record in the section, and the type it is for.
    pub records: Vec<(usize, Name)>,
}

/// Read a section of `producer::Object` records in the host's byte order.
pub(super) fn shapes(section: &[u8]) -> Result<Shapes, Error> {
    let invalid = || Error::Invalid("type of an object");
    let mut found = Shapes::default();
    let mut at = 0;
    while at < section.len() {
        let (head, rest) = section[at..]
            .split_first_chunk::<16>()
            .ok_or_else(invalid)?;
        let word = |i: usize| u32::from_ne_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
        let (size, len) = (word(8), word(12) as usize);

        // A name, and at most eleven parts with a name each.
        if len > 256 || size == 0 || size >= 1 << 29 {
            return Err(invalid());
        }
        let words = rest.get(..len * 4).ok_or_else(invalid)?;
        let words: Vec<_> = words
            .chunks_exact(4)
            .map(|word| u32::from_ne_bytes([word[0], word[1], word[2], word[3]]))
            .collect();
        let (name, fields) = words.split_at_checked(NAME_WORDS).ok_or_else(invalid)?;
        let name = Name::parse(name).ok_or_else(invalid)?;
        let fields = Fields::parse(fields, size)
            .filter(Fields::locked)
            .filter(|fields| fields.as_slice().iter().all(|f| f.kind.fits_objects()))
            .ok_or_else(invalid)?;
        let shape = Shape { size, fields };
        match found.by_name.entry(name) {
            Entry::Vacant(place) => {
                place.insert(shape);
            }
            Entry::Occupied(other) if *other.get() == shape => {}
            Entry::Occupied(_) => return Err(Error::Ambiguous(name.as_str().into())),
        }
        if found.records.len() >= 4096 {
            return Err(Error::Limit("types of objects"));
        }
        found.records.push((at, name));
        at += (16 + len * 4).next_multiple_of(8);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Plain;
    use crate::objects::ListNode;
    use crate::producer::Object;

    #[test]
    fn records_are_read_and_contradictions_refused() {
        let fields = Fields::NONE.with(8, ListNode::FIELDS);
        let name = Name::kernel("Job");
        let record = Object::<{ NAME_WORDS + 3 }>::describe(name, 32, &fields);
        let bytes = record.to_bytes();
        let twice = [&bytes[..], &bytes].concat();
        let found = shapes(&twice).unwrap();
        assert_eq!(found.by_name[&name], Shape { size: 32, fields });
        assert_eq!(found.records, [(0, name), (bytes.len(), name)]);

        let other = Object::<{ NAME_WORDS + 3 }>::describe(name, 40, &fields).to_bytes();
        assert!(matches!(
            shapes(&[bytes.clone(), other].concat()),
            Err(Error::Ambiguous(_))
        ));

        // A node behind the end, and a record that is cut off.
        let short = Object::<{ NAME_WORDS + 3 }>::describe(name, 24, &fields).to_bytes();
        assert!(shapes(&short).is_err());
        for len in 1..bytes.len() - 4 {
            assert!(shapes(&bytes[..len]).is_err(), "{len}");
        }
        assert_eq!(shapes(&[]).unwrap().records, []);

        // A timer cannot be in an object.
        let timer = Fields::NONE.with(0, crate::Timer::<crate::fields::Monotonic>::FIELDS);
        let timer = Object::<{ NAME_WORDS + 3 }>::describe(name, 16, &timer).to_bytes();
        assert!(shapes(&timer).is_err());
    }
}
