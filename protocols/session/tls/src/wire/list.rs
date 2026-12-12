//! Lists whose length prefix counts bytes, not items (the TLS `T items<a..b>` vector).
//!
//! Ordinary vectors use bnb’s `size_prefix`. Optional trailing sections need an
//! explicit distinction between a missing prefix and an incomplete body.
//!
//! The two "until the input ends" readers ([`read_trailing_list16`], [`read_to_end`]) detect
//! the end by an `UnexpectedEof` that reports zero bits remaining. That is only "the message
//! ended" when the source is a slice holding exactly one message body, which is how every
//! body in this crate is decoded (`decode_exact`). A streaming source reports `Incomplete`
//! there. An oversized `limit_bytes` window can still have unread logical bytes
//! at physical EOF, so use these helpers only for a complete message body.

// --- Workspace dependencies ---
use bnb::{BitDecode, BitEncode, BitError, ErrorKind, Sink, Source};

/// Check the combined byte length without encoding or allocating the list.
pub(super) fn check_list_length(
    limit: usize,
    mut lengths: impl Iterator<Item = usize>,
) -> Result<(), &'static str> {
    lengths
        .try_fold(limit, usize::checked_sub)
        .map(|_| ())
        .ok_or("list exceeds its wire length")
}

/// Each cipher suite or signature scheme occupies two bytes behind a 16-bit byte count.
pub(super) fn check_pairs(count: usize) -> Result<(), &'static str> {
    u16::try_from(count.saturating_mul(2))
        .map(|_| ())
        .map_err(|_| "list exceeds its wire length")
}

/// Each extension contributes its type, length, and data to the enclosing vector.
pub(super) fn check_extensions(
    extensions: Option<&[super::Extension]>,
) -> Result<(), &'static str> {
    check_list_length(
        usize::from(u16::MAX),
        extensions
            .unwrap_or_default()
            .iter()
            .map(|ext| ext.data.len().saturating_add(4)),
    )
}

/// Whether a failed read found the input already used up, as opposed to cut short.
fn at_end(error: &BitError) -> bool {
    matches!(error.kind, ErrorKind::UnexpectedEof { remaining: 0, .. })
}

/// Reads the optional list that ends a hello message: absent when no bytes remain
/// (RFC 5246 §7.4.1.2), otherwise a list behind a 16-bit byte length. See the module
/// documentation for the sources this is sound on.
pub(crate) fn read_trailing_list16<T: BitDecode, S: Source>(
    r: &mut S,
) -> Result<Option<Vec<T>>, BitError> {
    match r.read::<u16>() {
        Ok(len) => bnb::codecs::prefixed::read_list_body(r, usize::from(len)).map(Some),
        Err(error) if at_end(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Reads every remaining byte of a message body. See the module documentation for the
/// sources this is sound on.
pub(crate) fn read_to_end<S: Source>(r: &mut S) -> Result<Vec<u8>, BitError> {
    let mut bytes = Vec::new();
    loop {
        match r.read::<u8>() {
            Ok(byte) => bytes.push(byte),
            Err(error) if at_end(&error) => return Ok(bytes),
            Err(error) => return Err(error),
        }
    }
}

/// Writes bytes with no length in front, the counterpart of [`read_to_end`].
pub(crate) fn write_bytes<K: Sink>(bytes: &[u8], w: &mut K) -> Result<(), BitError> {
    w.write_bytes(bytes)
}

/// Writes the optional list that ends a hello message: nothing at all when absent.
#[expect(
    clippy::ref_option,
    reason = "bnb's write_with passes a reference to the field as declared"
)]
pub(crate) fn write_trailing_list16<T: BitEncode, K: Sink>(
    items: &Option<Vec<T>>,
    w: &mut K,
) -> Result<(), BitError> {
    match items {
        Some(items) => bnb::codecs::prefixed::write_list::<_, u16, _>(items, w),
        None => Ok(()),
    }
}
