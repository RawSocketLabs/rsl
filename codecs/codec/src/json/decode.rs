//! Exact messages, consuming slots and scoped container traversal.
use super::{DecodeError, ErrorKind, Limits, MAX_DEPTH, Resource, read::Reader};
use alloc::{borrow::Cow, collections::BTreeSet, string::String, vec::Vec};

/// Decode one value with optional borrows from the original input.
pub trait Decode<'de>: Sized {
    /// Number of consecutive option wrappers at this use.
    #[doc(hidden)]
    const OPTION_DEPTH: usize = 0;

    /// Value for a missing field without an explicit policy.
    #[doc(hidden)]
    #[must_use]
    fn missing() -> Option<Self> {
        None
    }

    /// A present object member can carry one more state than a standalone value.
    #[doc(hidden)]
    fn decode_field(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        Self::decode(input)
    }

    /// Consume the entire supplied slot or return an error.
    ///
    /// # Errors
    /// Reports malformed input, incomplete values or exceeded limits at a byte offset.
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError>;
}

/// Decode exactly one message, allowing surrounding JSON whitespace.
///
/// # Errors
/// Reports malformed input, incomplete values or exceeded limits at a byte offset.
pub fn decode<'de, T: Decode<'de>>(input: &'de [u8]) -> Result<T, DecodeError> {
    Limits::default().decode(input)
}

/// Decode with caller storage for escaped borrowed strings.
///
/// # Errors
/// Reports invalid input or the first unmet scratch requirement.
pub fn decode_in<'de, T: Decode<'de>>(
    input: &'de [u8],
    scratch: &'de mut [u8],
) -> Result<T, DecodeError> {
    Limits::default()
        .message(input, Some(scratch), true)
        .map(|v| v.0)
}

/// Decode one complete prefix and return the remaining bytes.
///
/// # Errors
/// Rejects an incomplete or invalid first value.
pub fn decode_prefix<'de, T: Decode<'de>>(input: &'de [u8]) -> Result<(T, &'de [u8]), DecodeError> {
    Limits::default().message(input, None, false)
}

impl Limits {
    /// Decode one complete message under this set of limits.
    ///
    /// # Errors
    /// Reports malformed input, incomplete values or exceeded limits at a byte offset.
    pub fn decode<'de, T: Decode<'de>>(&self, input: &'de [u8]) -> Result<T, DecodeError> {
        self.message(input, None, true).map(|v| v.0)
    }

    pub(super) fn message<'de, T: Decode<'de>>(
        &self,
        input: &'de [u8],
        scratch: Option<&'de mut [u8]>,
        exact: bool,
    ) -> Result<(T, &'de [u8]), DecodeError> {
        if exact && input.len() > self.input_bytes {
            return Err(DecodeError {
                kind: ErrorKind::Limit(Resource::InputBytes, self.input_bytes),
                offset: self.input_bytes,
            });
        }
        let mut reader = Reader {
            input: &input[..input.len().min(self.input_bytes.saturating_add(1))],
            scratch,
            used: 0,
            pos: 0,
            limits: *self,
            values: 0,
            depth: 0,
            keys: 0,
        };
        let value = reader.value(T::decode)?;
        if reader.pos > self.input_bytes {
            return Err(reader.error(ErrorKind::Limit(Resource::InputBytes, self.input_bytes)));
        }
        if !exact {
            return Ok((value, &input[reader.pos..]));
        }
        reader.space();
        if reader.peek().is_some() {
            return Err(reader.error(ErrorKind::Trailing));
        }
        Ok((value, &input[reader.pos..]))
    }
}

impl<'de> Reader<'de> {
    /// Require a completed operation even if the callback swallowed its error.
    fn value<T>(
        &mut self,
        f: impl FnOnce(Decoder<'de, '_>) -> Result<T, DecodeError>,
    ) -> Result<T, DecodeError> {
        self.space();
        if self.peek().is_none() {
            return Err(self.unexpected());
        }
        self.reserve(self.values, self.limits.values, Resource::Values)?;
        self.values += 1;
        let mut status = Err(self.error(ErrorKind::Incomplete));
        let value = f(Decoder {
            reader: self,
            status: &mut status,
        })?;
        status?;
        Ok(value)
    }

    /// Enter a container and verify that its callback reached the closing token.
    fn container<T>(
        &mut self,
        open: u8,
        close: u8,
        f: impl FnOnce(&mut Self) -> Result<T, DecodeError>,
    ) -> Result<T, DecodeError> {
        self.reserve(
            self.depth,
            self.limits.depth.min(MAX_DEPTH),
            Resource::Depth,
        )?;
        if !self.eat(open) {
            return Err(self.mismatch(if open == b'{' { "object" } else { "array" }));
        }
        self.depth += 1;
        let keys = self.keys;
        let result = f(self);
        self.keys = keys;
        self.depth -= 1;
        let value = result?;
        self.space();
        if !self.eat(close) {
            return Err(if self.peek().is_none() {
                self.unexpected()
            } else {
                self.error(ErrorKind::Incomplete)
            });
        }
        Ok(value)
    }

    /// Enforce separators without accepting a trailing comma.
    fn more(&mut self, close: u8, count: usize) -> Result<bool, DecodeError> {
        self.space();
        if self.peek() == Some(close) {
            return Ok(false);
        }
        if count > 0 {
            self.expect(b',')?;
            self.space();
        }
        if self.peek() == Some(close) || self.peek().is_none() {
            return Err(self.unexpected());
        }
        Ok(true)
    }
}

/// One readable value. Only the input lifetime can escape the callback.
pub struct Decoder<'de, 'a> {
    /// Cursor lent for this slot.
    reader: &'a mut Reader<'de>,

    /// Completion visible to the parent.
    status: &'a mut Result<(), DecodeError>,
}

impl<'de> Decoder<'de, '_> {
    /// Remember both success and failure for the enclosing slot.
    pub(super) fn read<T>(
        self,
        f: impl FnOnce(&mut Reader<'de>) -> Result<T, DecodeError>,
    ) -> Result<T, DecodeError> {
        let result = f(self.reader);
        *self.status = result.as_ref().map(|_| ()).map_err(Clone::clone);
        result
    }

    /// Decode one wire value and convert it without opening another value slot.
    ///
    /// # Errors
    /// Keeps wire errors intact and attaches conversion failures at the token start.
    pub fn convert<W: Decode<'de>, T: TryFrom<W>>(self) -> Result<T, DecodeError>
    where
        T::Error: core::error::Error + Send + Sync + 'static,
    {
        self.read(|reader| {
            let offset = reader.pos;
            let mut status = Err(reader.error(ErrorKind::Incomplete));
            let wire = W::decode(Decoder {
                reader,
                status: &mut status,
            })?;
            status?;
            T::try_from(wire).map_err(|error| DecodeError {
                offset,
                kind: ErrorKind::Conversion(super::Cause(super::Shared::new(error))),
            })
        })
    }

    /// Parse one JSON string with its target type's [`FromStr`](core::str::FromStr).
    /// Unescaped text is borrowed. Parsing does not consume another value slot.
    ///
    /// # Errors
    /// Reports malformed strings directly and keeps the typed conversion error
    /// at the opening quote, available through [`DecodeError::cause`].
    pub fn parse<T: core::str::FromStr>(self) -> Result<T, DecodeError>
    where
        T::Err: core::error::Error + Send + Sync + 'static,
    {
        self.read(|reader| {
            let offset = reader.pos;
            reader.string(false)?.parse().map_err(|error| DecodeError {
                offset,
                kind: ErrorKind::Conversion(super::Cause(super::Shared::new(error))),
            })
        })
    }

    /// Read a string, borrowing unescaped input.
    ///
    /// # Errors
    /// Rejects malformed or out-of-range string values.
    pub fn string(self) -> Result<Cow<'de, str>, DecodeError> {
        self.read(|r| r.string(false))
    }

    /// Read a boolean.
    ///
    /// # Errors
    /// Rejects any token other than true or false.
    pub fn boolean(self) -> Result<bool, DecodeError> {
        self.read(|r| {
            if r.peek() == Some(b't') {
                r.literal(b"true")?;
                Ok(true)
            } else if r.peek() == Some(b'f') {
                r.literal(b"false")?;
                Ok(false)
            } else {
                Err(r.mismatch("boolean"))
            }
        })
    }

    /// Whether the next token opens with a quote. Call `string` to validate and consume it.
    #[must_use]
    pub fn starts_string(&self) -> bool {
        self.reader.peek() == Some(b'"')
    }

    /// Whether the next token starts with n. Call null to validate and consume it.
    #[must_use]
    pub fn starts_null(&self) -> bool {
        self.reader.peek() == Some(b'n')
    }

    /// Read null.
    ///
    /// # Errors
    /// Rejects any token other than null.
    pub fn null(self) -> Result<(), DecodeError> {
        self.read(|r| {
            if r.peek() == Some(b'n') {
                r.literal(b"null")
            } else {
                Err(r.mismatch("null"))
            }
        })
    }

    /// Read a nonnegative integer in decimal integer syntax.
    ///
    /// # Errors
    /// Rejects malformed or out-of-range unsigned values.
    pub fn unsigned(self) -> Result<u128, DecodeError> {
        self.read(Reader::unsigned)
    }

    /// Read one object and require all fields to be handled.
    ///
    /// # Errors
    /// Rejects excessive depth, duplicate keys and failed field operations.
    pub fn object<T>(
        self,
        f: impl FnOnce(&mut ObjectDecoder<'de, '_>) -> Result<T, DecodeError>,
    ) -> Result<T, DecodeError> {
        self.read(|r| {
            r.container(b'{', b'}', |reader| {
                let mut object = ObjectDecoder {
                    reader,
                    status: Ok(()),
                };
                let value = f(&mut object)?;
                object.status?;
                Ok(value)
            })
        })
    }

    /// Generated external enums select one recognized member, even for null payloads.
    #[doc(hidden)]
    pub fn external<T>(
        self,
        select: impl Fn(&str) -> Option<fn(Decoder<'de, '_>) -> Result<T, DecodeError>>,
    ) -> Result<T, DecodeError> {
        const EXPECTED: ErrorKind = ErrorKind::Expected("exactly one recognized variant");
        self.object(|object| {
            let mut selected = None;
            object.each(|key, value| {
                let Some(decode) = select(key) else {
                    return value.skip();
                };
                if selected.is_some() {
                    return Err(value.reader.error(EXPECTED));
                }
                selected = Some(decode(value)?);
                Ok(())
            })?;
            selected.ok_or_else(|| object.reader.error(EXPECTED))
        })
    }

    /// Read one array and require all elements to be handled.
    ///
    /// # Errors
    /// Rejects excessive depth and failed element operations.
    pub fn array<T>(
        self,
        f: impl FnOnce(&mut ArrayDecoder<'de, '_>) -> Result<T, DecodeError>,
    ) -> Result<T, DecodeError> {
        self.read(|r| {
            r.container(b'[', b']', |reader| {
                let mut array = ArrayDecoder {
                    reader,
                    count: 0,
                    status: Ok(()),
                };
                let value = f(&mut array)?;
                array.status?;
                Ok(value)
            })
        })
    }

    /// Validate and discard a value, including all nested names and values.
    ///
    /// # Errors
    /// Rejects malformed values, duplicate keys and limit violations.
    pub fn skip(self) -> Result<(), DecodeError> {
        match self.reader.peek() {
            Some(b'{') => self.object(|o| o.each(|_, v| v.skip())),
            Some(b'[') => self.array(|a| {
                while a.next_element::<Skip>()?.is_some() {}
                Ok(())
            }),
            Some(b'"') => self.string().map(drop),
            Some(b't' | b'f') => self.boolean().map(drop),
            Some(b'n') => self.null(),
            Some(b'-' | b'0'..=b'9') => self.read(|r| r.number(false).map(|_| ())),
            _ => self.read(|r| Err(r.unexpected())),
        }
    }
}

/// A discarded array element uses the same path as a typed element.
pub(super) struct Skip;
impl<'de> Decode<'de> for Skip {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input.skip()?;
        Ok(Self)
    }
}

/// Read access to the members of one object.
pub struct ObjectDecoder<'de, 'a> {
    /// Shared cursor.
    reader: &'a mut Reader<'de>,

    /// First traversal failure.
    status: Result<(), DecodeError>,
}

impl<'de> ObjectDecoder<'de, '_> {
    /// Report a missing field at the current position, typically the closing brace.
    #[must_use]
    pub fn missing(&self, name: &'static str) -> DecodeError {
        self.reader.error(ErrorKind::MissingField(name))
    }

    /// Visit every member once. Keys are unescaped before comparison and dispatch.
    ///
    /// # Errors
    /// Rejects malformed members, duplicate keys, unread values and limit violations.
    pub fn each(
        &mut self,
        mut f: impl FnMut(&str, Decoder<'de, '_>) -> Result<(), DecodeError>,
    ) -> Result<(), DecodeError> {
        self.status.clone()?;
        self.status = self.visit(&mut f);
        self.status.clone()
    }

    /// Keep the current key charged while traversing its child.
    fn visit(
        &mut self,
        f: &mut impl FnMut(&str, Decoder<'de, '_>) -> Result<(), DecodeError>,
    ) -> Result<(), DecodeError> {
        let r = &mut *self.reader;
        let mut names = BTreeSet::new();
        while r.more(b'}', names.len())? {
            r.reserve(names.len(), r.limits.members, Resource::Members)?;
            r.reserve(r.keys, r.limits.active_keys, Resource::ActiveKeys)?;
            let offset = r.pos;
            let key = r.string(true)?;
            if names.contains(&key) {
                return Err(DecodeError {
                    kind: ErrorKind::DuplicateKey,
                    offset,
                });
            }
            r.keys += 1;
            r.space();
            r.expect(b':')?;
            r.value(|v| f(&key, v))?;
            names.insert(key);
        }
        Ok(())
    }
}

/// Pull elements from a single array.
pub struct ArrayDecoder<'de, 'a> {
    /// Shared cursor.
    reader: &'a mut Reader<'de>,

    /// Elements already read.
    count: usize,

    /// First element or separator failure.
    status: Result<(), DecodeError>,
}

impl<'de> ArrayDecoder<'de, '_> {
    /// Check length without decoding or allocating an excess element.
    pub(super) fn finish_fixed(&mut self, expected: usize, pad: bool) -> Result<(), DecodeError> {
        if self.reader.more(b']', self.count)? || (!pad && self.count != expected) {
            return Err(self.reader.error(ErrorKind::ArrayLength(expected)));
        }
        Ok(())
    }

    /// Return the next value or None at the closing bracket.
    ///
    /// # Errors
    /// Propagates element errors and rejects invalid separators or excess elements.
    pub fn next_element<T: Decode<'de>>(&mut self) -> Result<Option<T>, DecodeError> {
        self.status.clone()?;
        let result = self.next_value();
        self.status = result.as_ref().map(|_| ()).map_err(Clone::clone);
        result
    }

    /// Read one element after checking its boundary and budget.
    fn next_value<T: Decode<'de>>(&mut self) -> Result<Option<T>, DecodeError> {
        if !self.reader.more(b']', self.count)? {
            return Ok(None);
        }
        self.reader
            .reserve(self.count, self.reader.limits.elements, Resource::Elements)?;
        self.count += 1;
        self.reader.value(T::decode).map(Some)
    }
}

macro_rules! unsigned {
    ($($ty:ty),*)=>{$(
        impl<'de> Decode<'de> for $ty {
            fn decode(input:Decoder<'de,'_>)->Result<Self,DecodeError>{
                input.read(|r|{
                    let offset=r.pos;
                    Self::try_from(r.unsigned()?).map_err(|_|DecodeError{offset,kind:ErrorKind::Overflow})
                })
            }
        }
    )*};
}
unsigned!(u8, u16, u32, u64, u128);

impl<'de> Decode<'de> for bool {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input.boolean()
    }
}
impl<'de> Decode<'de> for () {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input.null()
    }
}
impl<'de: 'a, 'a> Decode<'de> for Cow<'a, str> {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input.string()
    }
}
impl<'de> Decode<'de> for String {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input.string().map(Cow::into_owned)
    }
}
impl<'de: 'a, 'a> Decode<'de> for &'a str {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input.read(Reader::borrowed)
    }
}
impl<'de, T: Decode<'de>> Decode<'de> for Vec<T> {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input.array(|a| {
            let mut items = Vec::new();
            while let Some(item) = a.next_element()? {
                items.push(item);
            }
            Ok(items)
        })
    }
}

impl<'de, T: Decode<'de>> Decode<'de> for Option<T> {
    const OPTION_DEPTH: usize = T::OPTION_DEPTH + 1;

    fn missing() -> Option<Self> {
        Some(None)
    }

    fn decode_field(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        if T::OPTION_DEPTH == 0 {
            Self::decode(input)
        } else {
            T::decode(input).map(Some)
        }
    }

    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        if T::OPTION_DEPTH != 0 {
            return input.read(|r| Err(r.error(ErrorKind::Expected("three_state object field"))));
        }
        if input.starts_null() {
            input.null()?;
            Ok(None)
        } else {
            T::decode(input).map(Some)
        }
    }
}

/// Validated adjacent-tag envelope. Typed payload reads retain absolute offsets.
#[doc(hidden)]
pub struct Tagged<'a, 'de> {
    /// Source cursor after the envelope.
    reader: &'a mut Reader<'de>,

    /// Original object start.
    start: usize,

    /// Payload offset and active keys at its original position.
    data: Option<(usize, usize)>,
}

impl<'de> Decoder<'de, '_> {
    #[doc(hidden)]
    pub fn tagged<T>(
        self,
        f: impl FnOnce(&str, Tagged<'_, 'de>) -> Result<T, DecodeError>,
    ) -> Result<T, DecodeError> {
        self.read(|reader| {
            let start = reader.pos;
            let mut tag = None;
            let mut data = None;
            reader.container(b'{', b'}', |r| {
                let mut object = ObjectDecoder {
                    reader: r,
                    status: Ok(()),
                };
                object.each(|key, value| {
                    match key {
                        "type" => tag = Some(value.string()?),
                        "data" => {
                            data = Some((value.reader.pos, value.reader.keys));
                            value.skip()?;
                        }
                        _ => value.skip()?,
                    }
                    Ok(())
                })
            })?;
            let tag = tag.ok_or_else(|| reader.error(ErrorKind::MissingField("type")))?;
            f(
                &tag,
                Tagged {
                    reader,
                    start,
                    data,
                },
            )
        })
    }
}

impl<'de> Tagged<'_, 'de> {
    pub fn payload<T: Decode<'de>>(self) -> Result<T, DecodeError> {
        let (pos, keys) = self
            .data
            .ok_or_else(|| self.reader.error(ErrorKind::MissingField("data")))?;
        // The validation pass already charged every value to the outer message.
        let mut replay = Reader {
            input: self.reader.input,
            pos,
            keys,
            depth: self.reader.depth + 1,
            limits: self.reader.limits,
            values: 0,
            scratch: self.reader.scratch.take(),
            used: self.reader.used,
        };
        let value = replay.value(T::decode)?;
        self.reader.scratch = replay.scratch;
        self.reader.used = replay.used;
        Ok(value)
    }

    pub fn unit(self) -> Result<(), DecodeError> {
        if self.data.is_some() {
            return Err(self.reject());
        }
        Ok(())
    }

    #[must_use]
    pub fn preserve(self) -> super::Unknown {
        super::Unknown(self.reader.input[self.start..self.reader.pos].to_vec())
    }

    #[must_use]
    pub fn reject(self) -> DecodeError {
        DecodeError {
            offset: self.start,
            kind: ErrorKind::Expected("known tag and matching payload"),
        }
    }
}
