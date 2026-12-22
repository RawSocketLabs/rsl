//! Shared machinery for inlining named records. Generated code owns field storage.
use crate::{DecodeError, ElementReader, ElementWriter, EncodeError, Match, Name};
use alloc::vec::Vec;

/// The containing element owns the start tag, including all nested attributes.
pub trait FlatEncode {
    /// Register each field once in its containing scope.
    /// # Errors
    /// Rejects conflicting field mappings before emitting any content.
    fn claims<'a>(&'a self, claims: &mut Claims<'a>) -> Result<(), EncodeError>;

    /// Emit attributes only.
    /// # Errors
    /// Propagates invalid or duplicate attributes.
    fn attributes(&self, out: &mut ElementWriter<'_>) -> Result<(), EncodeError>;

    /// Emit children in declaration order.
    /// # Errors
    /// Propagates nested encoding errors.
    fn children(&self, out: &mut ElementWriter<'_>) -> Result<(), EncodeError>;
}

/// Each record receives only its own children, then access to the shared attributes.
pub enum FieldEvent<'a, 'de, 'r> {
    /// A child selected by the parent.
    Child(&'a mut ElementReader<'de, 'r>),

    /// The containing element has ended. Resolve attributes and construct the record.
    Finish(&'a ElementReader<'de, 'r>),
}

/// Generated record decoder. The opaque closure keeps private field types private.
pub trait FlatDecode<'de>: Sized {
    /// Collect attribute claims and retention requirements for the shared tag.
    /// # Errors
    /// Reject retention requests during a plain decode.
    fn claims(
        names: &mut Vec<Name<'static>>,
        owner: &mut ElementReader<'de, '_>,
    ) -> Result<(), DecodeError>;

    /// Report the highest rank without resolving ties until this subtree wins.
    fn rank(name: Name<'_>) -> Match;

    /// Start an independent set of field slots.
    fn decoder() -> impl FnMut(FieldEvent<'_, 'de, '_>) -> Result<Option<Self>, DecodeError>;
}

/// Select the best rank in a subtree. The winning decoder checks for ties.
#[must_use]
pub fn best(ranks: &[Match]) -> Match {
    if ranks.contains(&Match::Exact) {
        Match::Exact
    } else if ranks.contains(&Match::Fallback) {
        Match::Fallback
    } else {
        Match::None
    }
}

/// Reject two fields that consume the same attribute.
/// # Errors
/// Reports duplicate expanded names.
pub fn unique(names: &[Name<'_>]) -> Result<(), DecodeError> {
    for (i, name) in names.iter().enumerate() {
        if names[..i].contains(name) {
            return Err(DecodeError::Ambiguous);
        }
    }
    Ok(())
}

/// Output names belong to one field even if that field emits many siblings.
#[derive(Default)]
pub struct Claims<'a> {
    /// Distinct owner for each field in the flattened tree.
    owner: usize,

    /// Attributes and children occupy independent name spaces.
    names: alloc::collections::BTreeMap<(bool, &'a str, &'a str), usize>,
}

impl<'a> Claims<'a> {
    /// Start the next field.
    pub fn next_field(&mut self) {
        self.owner += 1;
    }

    /// Register one expanded name for the current field.
    /// # Errors
    /// Rejects a name already claimed by another field.
    pub fn claim(&mut self, attribute: bool, name: Name<'a>) -> Result<(), EncodeError> {
        let key = (attribute, name.namespace, name.local);
        if *self.names.entry(key).or_insert(self.owner) != self.owner {
            return Err(EncodeError::InvalidValue);
        }
        Ok(())
    }
}
