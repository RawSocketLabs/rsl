//! Fixed sequences and explicit JSON byte strings.
use super::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder, ErrorKind};
use alloc::{string::String, vec::Vec};
use base64::{Engine, engine::general_purpose::STANDARD};

impl<T: Encode, const N: usize> Encode for [T; N] {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        self.as_slice().encode(out)
    }
}

impl<'de, T: Decode<'de>, const N: usize> Decode<'de> for [T; N] {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        array(input, None)
    }
}

fn array<'de, T: Decode<'de>, const N: usize>(
    input: Decoder<'de, '_>,
    pad: Option<fn() -> T>,
) -> Result<[T; N], DecodeError> {
    input.array(|a| {
        let mut values = Vec::new();
        while values.len() < N {
            let Some(value) = a.next_element()? else {
                break;
            };
            values.push(value);
        }
        a.finish_fixed(N, pad.is_some())?;
        if let Some(zero) = pad {
            values.resize_with(N, zero);
        }
        Ok(values
            .try_into()
            .unwrap_or_else(|_| unreachable!("length checked")))
    })
}

/// Unsigned primitive elements with an unambiguous zero value.
pub trait Zero: Default {}
impl Zero for u8 {}
impl Zero for u16 {}
impl Zero for u32 {}
impl Zero for u64 {}
impl Zero for u128 {}

/// Decode unsigned arrays allowing missing trailing elements.
#[doc(hidden)]
pub fn padded_array<'de, T: Decode<'de> + Zero, const N: usize>(
    input: Decoder<'de, '_>,
) -> Result<[T; N], DecodeError> {
    array(input, Some(T::default))
}

/// Borrowed byte-string writer for generated object members.
pub struct Binary<'a> {
    /// Bytes before text encoding.
    bytes: &'a [u8],

    /// Select standard padded Base64 instead of hexadecimal.
    base64: bool,
}

#[doc(hidden)]
#[must_use]
pub fn binary(bytes: &[u8], base64: bool) -> Binary<'_> {
    Binary { bytes, base64 }
}

impl Encode for Binary<'_> {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let text = if self.base64 {
            STANDARD.encode(self.bytes)
        } else {
            let mut text = String::with_capacity(self.bytes.len() * 2);
            for &byte in self.bytes {
                text.push(char::from(HEX[usize::from(byte >> 4)]));
                text.push(char::from(HEX[usize::from(byte & 15)]));
            }
            text
        };
        out.string(&text)
    }
}

/// Permitted targets for generated binary reads. Only arrays support padding.
pub trait Target<const PAD: bool>: Sized {
    /// Maximum decoded byte length.
    const LIMIT: usize;
    /// Finish the conversion after checking the upper bound.
    fn finish(bytes: Vec<u8>) -> Option<Self>;
}

impl Target<false> for Vec<u8> {
    const LIMIT: usize = usize::MAX;
    fn finish(bytes: Vec<u8>) -> Option<Self> {
        Some(bytes)
    }
}

impl<const N: usize, const PAD: bool> Target<PAD> for [u8; N] {
    const LIMIT: usize = N;
    fn finish(mut bytes: Vec<u8>) -> Option<Self> {
        if PAD {
            bytes.resize(N, 0);
        }
        bytes.try_into().ok()
    }
}

fn hex(bytes: &[u8]) -> Option<Vec<u8>> {
    fn digit(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    if bytes.len() % 2 != 0 {
        return None;
    }
    bytes
        .chunks_exact(2)
        .map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?))
        .collect()
}

#[doc(hidden)]
pub fn decode_binary<const PAD: bool, T: Target<PAD>>(
    input: Decoder<'_, '_>,
    base64: bool,
) -> Result<T, DecodeError> {
    input.read(|r| {
        let offset = r.pos;
        let text = r.string(false)?;
        let limit = T::LIMIT;
        let length = DecodeError {
            offset,
            kind: ErrorKind::ArrayLength(limit),
        };
        let max = if base64 {
            limit.div_ceil(3).saturating_mul(4)
        } else {
            limit.saturating_mul(2)
        };
        if text.len() > max {
            return Err(length);
        }
        let bytes = if base64 {
            STANDARD.decode(text.as_bytes()).ok()
        } else {
            hex(text.as_bytes())
        }
        .ok_or(DecodeError {
            offset,
            kind: ErrorKind::Expected(if base64 {
                "padded Base64"
            } else {
                "hexadecimal bytes"
            }),
        })?;
        if bytes.len() > limit {
            return Err(length);
        }
        T::finish(bytes).ok_or(length)
    })
}
