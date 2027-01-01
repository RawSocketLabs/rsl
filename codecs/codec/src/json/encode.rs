//! Append-only JSON writer with a transaction at the message boundary.
use super::MAX_DEPTH;
use alloc::{
    borrow::Cow,
    collections::BTreeSet,
    string::{String, ToString},
    vec::Vec,
};
use core::fmt;

/// Failure while producing a JSON message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// Fixed destination was shorter than the staged message.
    BufferTooSmall {
        /// Exact encoded byte count.
        needed: usize,
    },

    /// Direct output failed after a possible partial write.
    #[cfg(feature = "std")]
    Write(std::io::ErrorKind),

    /// A handwritten implementation did not write a value.
    Incomplete,

    /// An object field was written twice.
    DuplicateKey,

    /// More than 64 containers were nested.
    Depth,

    /// The value cannot be represented by this handwritten encoding.
    Invalid(&'static str),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JSON encoding failed: {self:?}")
    }
}
impl core::error::Error for EncodeError {}

/// Write a single JSON value.
pub trait Encode {
    /// Static checks for generated concrete object fields.
    #[doc(hidden)]
    const CHECK_FIELDS: () = ();

    /// Number of consecutive option wrappers at this use.
    #[doc(hidden)]
    const OPTION_DEPTH: usize = 0;

    /// Emit a generated field, allowing the outer option to control presence.
    #[doc(hidden)]
    fn encode_field(
        &self,
        object: &mut ObjectEncoder<'_>,
        key: &str,
        _omit_none: bool,
    ) -> Result<(), EncodeError> {
        object.field(key, self)
    }

    /// Consume the supplied slot exactly once.
    ///
    /// # Errors
    /// Returns an error for failed writes or incomplete values.
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError>;
}

/// Encode one value into a fresh vector.
///
/// # Errors
/// Returns an error for failed writes or incomplete values.
pub fn encode(value: &(impl Encode + ?Sized)) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::new();
    encode_into(value, &mut out)?;
    Ok(out)
}

/// Append one value. On error the original bytes and length are unchanged.
///
/// # Errors
/// Returns an encoding error after restoring the original length.
pub fn encode_into(value: &(impl Encode + ?Sized), out: &mut Vec<u8>) -> Result<(), EncodeError> {
    let start = out.len();
    let result = write_value(value, out, 0);
    if result.is_err() {
        out.truncate(start);
    }
    result
}

/// Stage the entire message and copy it only on success.
///
/// # Errors
/// Leaves the destination unchanged on any error.
pub fn encode_slice(value: &(impl Encode + ?Sized), out: &mut [u8]) -> Result<usize, EncodeError> {
    let bytes = encode(value)?;
    let needed = bytes.len();
    out.get_mut(..needed)
        .ok_or(EncodeError::BufferTooSmall { needed })?
        .copy_from_slice(&bytes);
    Ok(needed)
}

trait Sink {
    fn extend_from_slice(&mut self, bytes: &[u8]);
    fn push(&mut self, byte: u8) {
        self.extend_from_slice(&[byte]);
    }
    fn status(&self) -> Result<(), EncodeError> {
        Ok(())
    }
}

impl Sink for Vec<u8> {
    fn extend_from_slice(&mut self, bytes: &[u8]) {
        Self::extend_from_slice(self, bytes);
    }
}

/// Direct writer with a sticky first failure.
#[cfg(feature = "std")]
struct Direct<'a> {
    /// Caller-owned sink.
    writer: &'a mut dyn std::io::Write,

    /// Error preserved even when a handwritten implementation ignores it.
    result: Result<(), EncodeError>,
}

#[cfg(feature = "std")]
impl Sink for Direct<'_> {
    fn extend_from_slice(&mut self, bytes: &[u8]) {
        if self.result.is_ok() {
            self.result = self
                .writer
                .write_all(bytes)
                .map_err(|e| EncodeError::Write(e.kind()));
        }
    }
    fn status(&self) -> Result<(), EncodeError> {
        self.result
    }
}

/// Stream directly to a writer without staging or flushing.
///
/// # Errors
/// A failed write or encode may leave a partial message.
#[cfg(feature = "std")]
pub fn encode_writer(
    value: &(impl Encode + ?Sized),
    writer: &mut dyn std::io::Write,
) -> Result<(), EncodeError> {
    write_value(
        value,
        &mut Direct {
            writer,
            result: Ok(()),
        },
        0,
    )
}

/// Check for a dropped or failed handle even when the caller returns success.
fn write_value(
    value: &(impl Encode + ?Sized),
    out: &mut dyn Sink,
    depth: usize,
) -> Result<(), EncodeError> {
    let mut status = Err(EncodeError::Incomplete);
    let result = value.encode(Encoder {
        out,
        depth,
        allow_null: true,
        status: &mut status,
    });
    out.status()?;
    result?;
    status
}

/// A single writable value, consumed by each operation.
pub struct Encoder<'a> {
    /// Message destination.
    out: &'a mut dyn Sink,

    /// Number of enclosing containers.
    depth: usize,

    /// False inside Some, where null would decode as None.
    allow_null: bool,

    /// Result observed by the parent when the implementation returns.
    status: &'a mut Result<(), EncodeError>,
}

impl Encoder<'_> {
    pub(super) fn replay(self, bytes: &[u8]) -> Result<(), EncodeError> {
        if !self.allow_null && bytes.trim_ascii() == b"null" {
            return Err(EncodeError::Invalid("Some payload cannot be null"));
        }
        if self.depth > 0 {
            let limits = super::Limits {
                depth: MAX_DEPTH - self.depth,
                ..super::Limits::default()
            };
            limits
                .decode::<super::decode::Skip>(bytes)
                .map_err(|_| EncodeError::Depth)?;
        }
        self.out.extend_from_slice(bytes);
        *self.status = self.out.status();
        *self.status
    }

    /// Write an escaped string.
    ///
    /// # Errors
    /// Infallible for a vector destination.
    pub fn string(self, value: &str) -> Result<(), EncodeError> {
        quoted(self.out, value);
        *self.status = Ok(());
        Ok(())
    }

    /// Write a JSON boolean.
    ///
    /// # Errors
    /// Infallible for a vector destination.
    pub fn boolean(self, value: bool) -> Result<(), EncodeError> {
        self.literal(if value { b"true" } else { b"false" });
        Ok(())
    }

    /// Write JSON null.
    ///
    /// # Errors
    /// Rejects a null payload inside Some because the reader would lose a state.
    pub fn null(self) -> Result<(), EncodeError> {
        if !self.allow_null {
            *self.status = Err(EncodeError::Invalid("Some payload cannot be null"));
            return *self.status;
        }
        self.literal(b"null");
        Ok(())
    }

    /// Write an unsigned integer.
    ///
    /// # Errors
    /// Infallible for a vector destination.
    pub fn unsigned(self, value: u128) -> Result<(), EncodeError> {
        self.literal(value.to_string().as_bytes());
        Ok(())
    }

    /// Append a validated scalar token.
    fn literal(self, value: &[u8]) {
        self.out.extend_from_slice(value);
        *self.status = Ok(());
    }

    /// Emit an object in field call order.
    ///
    /// # Errors
    /// Rejects excessive depth, duplicate keys and failed field operations.
    pub fn object(
        self,
        f: impl FnOnce(&mut ObjectEncoder<'_>) -> Result<(), EncodeError>,
    ) -> Result<(), EncodeError> {
        self.container(b'{', b'}', |scope| {
            f(&mut ObjectEncoder {
                scope,
                keys: BTreeSet::new(),
            })
        })
    }

    /// Emit an array in element call order.
    ///
    /// # Errors
    /// Rejects excessive depth and failed element operations.
    pub fn array(
        self,
        f: impl FnOnce(&mut ArrayEncoder<'_>) -> Result<(), EncodeError>,
    ) -> Result<(), EncodeError> {
        self.container(b'[', b']', |scope| f(&mut ArrayEncoder { scope }))
    }

    /// Complete a scope only after the callback and all child writes succeed.
    fn container(
        self,
        open: u8,
        close: u8,
        f: impl FnOnce(Scope<'_>) -> Result<(), EncodeError>,
    ) -> Result<(), EncodeError> {
        if self.depth >= MAX_DEPTH {
            *self.status = Err(EncodeError::Depth);
            return *self.status;
        }
        self.out.push(open);
        let mut result = Ok(());
        let callback = f(Scope {
            out: self.out,
            depth: self.depth + 1,
            first: true,
            result: &mut result,
        });
        *self.status = callback.and(result);
        if self.status.is_ok() {
            self.out.push(close);
        }
        *self.status
    }
}

/// Shared punctuation and first child failure for a container.
struct Scope<'a> {
    /// Destination borrowed from the parent.
    out: &'a mut dyn Sink,

    /// Depth of this container.
    depth: usize,

    /// Whether to omit the next comma.
    first: bool,

    /// Sticky child error.
    result: &'a mut Result<(), EncodeError>,
}

impl Scope<'_> {
    /// Begin the next child, refusing to continue after an error.
    fn separator(&mut self) -> Result<(), EncodeError> {
        (*self.result)?;
        if !self.first {
            self.out.push(b',');
        }
        self.first = false;
        Ok(())
    }

    /// Keep the result even if the caller discards it.
    fn child(&mut self, value: &(impl Encode + ?Sized)) -> Result<(), EncodeError> {
        *self.result = write_value(value, self.out, self.depth);
        *self.result
    }
}

/// Writable object scope.
pub struct ObjectEncoder<'a> {
    /// Enclosing writer.
    scope: Scope<'a>,

    /// Names already emitted.
    keys: BTreeSet<String>,
}

impl ObjectEncoder<'_> {
    /// Write a named field, rejecting duplicate names.
    ///
    /// # Errors
    /// Rejects duplicate keys and propagates child errors.
    pub fn field(&mut self, name: &str, value: &(impl Encode + ?Sized)) -> Result<(), EncodeError> {
        self.scope.separator()?;
        if !self.keys.insert(name.into()) {
            *self.scope.result = Err(EncodeError::DuplicateKey);
            return Err(EncodeError::DuplicateKey);
        }
        quoted(self.scope.out, name);
        self.scope.out.push(b':');
        self.scope.child(value)
    }
}

/// Writable array scope.
pub struct ArrayEncoder<'a> {
    /// Enclosing writer.
    scope: Scope<'a>,
}

impl ArrayEncoder<'_> {
    /// Append a single element.
    ///
    /// # Errors
    /// Propagates child errors.
    pub fn element(&mut self, value: &(impl Encode + ?Sized)) -> Result<(), EncodeError> {
        self.scope.separator()?;
        self.scope.child(value)
    }
}

/// Write one UTF-8 string with mandatory JSON escapes.
fn quoted(out: &mut dyn Sink, value: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push(b'"');
    let mut start = 0;
    for (index, byte) in value.bytes().enumerate() {
        if !matches!(byte, 0..=31 | b'"' | b'\\') {
            continue;
        }
        if start != index {
            out.extend_from_slice(&value.as_bytes()[start..index]);
        }
        start = index + 1;
        match byte {
            b'"' | b'\\' => out.extend_from_slice(&[b'\\', byte]),
            0..=31 => out.extend_from_slice(&[
                b'\\',
                b'u',
                b'0',
                b'0',
                HEX[usize::from(byte >> 4)],
                HEX[usize::from(byte & 15)],
            ]),
            _ => unreachable!(),
        }
    }
    if start != value.len() {
        out.extend_from_slice(&value.as_bytes()[start..]);
    }
    out.push(b'"');
}

macro_rules! unsigned {
    ($($ty:ty),*)=>{$(
        impl Encode for $ty {
            fn encode(&self,out:Encoder<'_>)->Result<(),EncodeError>{out.unsigned(u128::from(*self))}
        }
    )*};
}
unsigned!(u8, u16, u32, u64, u128);

impl Encode for bool {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.boolean(*self)
    }
}
impl Encode for () {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.null()
    }
}
impl Encode for str {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.string(self)
    }
}
impl Encode for String {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.string(self)
    }
}
impl Encode for Cow<'_, str> {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.string(self)
    }
}
impl<T: Encode + ?Sized> Encode for &T {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        T::encode(*self, out)
    }
}
impl<T: Encode> Encode for [T] {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.array(|a| self.iter().try_for_each(|item| a.element(item)))
    }
}
impl<T: Encode> Encode for Vec<T> {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        self.as_slice().encode(out)
    }
}

impl<T: Encode> Encode for Option<T> {
    const OPTION_DEPTH: usize = T::OPTION_DEPTH + 1;

    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        if T::OPTION_DEPTH != 0 {
            return Err(EncodeError::Invalid(
                "nested options require a three_state field",
            ));
        }
        match self {
            Some(value) => value.encode(Encoder {
                allow_null: false,
                ..out
            }),
            None => out.null(),
        }
    }

    fn encode_field(
        &self,
        object: &mut ObjectEncoder<'_>,
        key: &str,
        omit_none: bool,
    ) -> Result<(), EncodeError> {
        match self {
            Some(value) if T::OPTION_DEPTH == 1 => object.field(key, value),
            None if omit_none => Ok(()),
            _ => object.field(key, self),
        }
    }
}
