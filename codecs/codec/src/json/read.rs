//! Byte cursor and scalar grammar shared by typed reads and skips.
use super::{DecodeError, ErrorKind, Limits, Resource};
use alloc::{borrow::Cow, string::String};

/// Per-message traversal state. Only the container driver can open child slots.
pub(super) struct Reader<'de> {
    /// Original input for borrowing unescaped text.
    pub input: &'de [u8],

    /// Remaining caller storage for borrowed strings.
    pub scratch: Option<&'de mut [u8]>,

    /// Scratch capacity consumed so far.
    pub used: usize,

    /// Next byte to examine.
    pub pos: usize,

    /// Per-message policy.
    pub limits: Limits,

    /// Values already entered.
    pub values: usize,

    /// Currently open containers.
    pub depth: usize,

    /// Names reserved by open objects.
    pub keys: usize,
}

impl<'de> Reader<'de> {
    /// Report a failure at the current byte.
    pub(super) fn error(&self, kind: ErrorKind) -> DecodeError {
        DecodeError {
            kind,
            offset: self.pos,
        }
    }

    /// Check the next charge before incrementing a counter.
    pub(super) fn reserve(
        &self,
        used: usize,
        bound: usize,
        resource: Resource,
    ) -> Result<(), DecodeError> {
        if used >= bound {
            Err(self.error(ErrorKind::Limit(resource, bound)))
        } else {
            Ok(())
        }
    }

    /// Look ahead without crossing a token boundary.
    pub(super) fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    /// Consume a matching byte.
    pub(super) fn eat(&mut self, b: u8) -> bool {
        if self.peek() == Some(b) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// Consume a required punctuation mark or literal byte.
    pub(super) fn expect(&mut self, b: u8) -> Result<(), DecodeError> {
        if self.eat(b) {
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }

    /// Distinguish a truncated token from a malformed one.
    pub(super) fn unexpected(&self) -> DecodeError {
        self.error(if self.peek().is_some() {
            ErrorKind::Syntax
        } else {
            ErrorKind::Eof
        })
    }

    /// Distinguish other JSON token starts from invalid punctuation.
    pub(super) fn mismatch(&self, expected: &'static str) -> DecodeError {
        match self.peek() {
            Some(b'{' | b'[' | b'"' | b't' | b'f' | b'n' | b'-' | b'0'..=b'9') => {
                self.error(ErrorKind::Expected(expected))
            }
            _ => self.unexpected(),
        }
    }

    /// Skip only the four JSON whitespace bytes.
    pub(super) fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    /// Read a fixed literal.
    pub(super) fn literal(&mut self, token: &[u8]) -> Result<(), DecodeError> {
        for &b in token {
            self.expect(b)?;
        }
        Ok(())
    }

    /// Consume a nonempty sequence of decimal digits.
    fn digits(&mut self) -> Result<(), DecodeError> {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if start == self.pos {
            Err(self.unexpected())
        } else {
            Ok(())
        }
    }

    /// Scan a JSON number without imposing machine precision on skipped numbers.
    pub(super) fn number(&mut self, unsigned: bool) -> Result<&'de [u8], DecodeError> {
        let start = self.pos;
        if !unsigned {
            self.eat(b'-');
        }
        if self.eat(b'0') {
            if matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error(ErrorKind::Syntax));
            }
        } else {
            self.digits()?;
        }
        if unsigned && matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(self.error(ErrorKind::Expected("unsigned integer")));
        }
        if self.eat(b'.') {
            self.digits()?;
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            self.digits()?;
        }
        Ok(&self.input[start..self.pos])
    }

    /// Decode a scalar with checked arithmetic.
    pub(super) fn unsigned(&mut self) -> Result<u128, DecodeError> {
        let start = self.pos;
        if !matches!(self.peek(), Some(b'0'..=b'9')) {
            return Err(self.mismatch("unsigned integer"));
        }
        self.number(true)?.iter().try_fold(0u128, |n, b| {
            n.checked_mul(10)
                .and_then(|n| n.checked_add(u128::from(b - b'0')))
                .ok_or(DecodeError {
                    offset: start,
                    kind: ErrorKind::Overflow,
                })
        })
    }

    /// Borrow plain strings. Allocate only after encountering an escape.
    pub(super) fn string(&mut self, key: bool) -> Result<Cow<'de, str>, DecodeError> {
        self.text(key, false)
    }

    pub(super) fn borrowed(&mut self) -> Result<&'de str, DecodeError> {
        let offset = self.pos;
        match self.text(false, true)? {
            Cow::Borrowed(text) => Ok(text),
            Cow::Owned(text) => {
                let Some(space) = self.scratch.take() else {
                    return Err(DecodeError {
                        offset,
                        kind: ErrorKind::NeedsUnescape,
                    });
                };
                let (dest, rest) = space.split_at_mut(text.len());
                dest.copy_from_slice(text.as_bytes());
                self.used += dest.len();
                self.scratch = Some(rest);
                Ok(core::str::from_utf8(dest).expect("copied UTF-8"))
            }
        }
    }

    fn check_space(&self, n: usize) -> Result<(), DecodeError> {
        if self.scratch.as_ref().is_some_and(|s| n > s.len()) {
            return Err(self.error(ErrorKind::ScratchTooSmall {
                needed_at_least: self.used.saturating_add(n),
            }));
        }
        Ok(())
    }

    fn text(&mut self, key: bool, strict: bool) -> Result<Cow<'de, str>, DecodeError> {
        let (limit, resource) = if key {
            (self.limits.key_bytes, Resource::KeyBytes)
        } else {
            (self.limits.string_bytes, Resource::StringBytes)
        };
        if !self.eat(b'"') {
            return Err(if key {
                self.unexpected()
            } else {
                self.mismatch("string")
            });
        }
        let mut owned = None::<String>;
        loop {
            let start = self.pos;
            let used = owned.as_ref().map_or(0, String::len);
            while let Some(32..=255) = self.peek() {
                if matches!(self.peek(), Some(b'"' | b'\\')) {
                    break;
                }
                self.reserve(used + (self.pos - start), limit, resource)?;
                if strict && owned.is_some() {
                    self.check_space(used + (self.pos - start) + 1)?;
                }
                self.pos += 1;
            }
            let run =
                core::str::from_utf8(&self.input[start..self.pos]).map_err(|e| DecodeError {
                    offset: start + e.valid_up_to(),
                    kind: ErrorKind::Syntax,
                })?;
            if self.eat(b'"') {
                return Ok(if let Some(mut text) = owned {
                    text.push_str(run);
                    Cow::Owned(text)
                } else {
                    Cow::Borrowed(run)
                });
            }
            self.expect(b'\\')?;
            let escaped = self.escape()?;
            if escaped.len_utf8() > limit - used - run.len() {
                return Err(self.error(ErrorKind::Limit(resource, limit)));
            }
            if strict {
                self.check_space(used + run.len() + escaped.len_utf8())?;
            }
            let text = owned.get_or_insert_with(String::new);
            text.push_str(run);
            text.push(escaped);
        }
    }

    /// Read a four-digit UTF-16 code unit.
    fn hex(&mut self) -> Result<u32, DecodeError> {
        let mut n = 0;
        for _ in 0..4 {
            let digit = self
                .peek()
                .and_then(|b| char::from(b).to_digit(16))
                .ok_or_else(|| self.unexpected())?;
            self.pos += 1;
            n = n * 16 + digit;
        }
        Ok(n)
    }

    /// Convert one JSON escape, combining surrogate pairs before producing UTF-8.
    fn escape(&mut self) -> Result<char, DecodeError> {
        let byte = self.peek().ok_or_else(|| self.unexpected())?;
        self.pos += 1;
        match byte {
            b'"' | b'\\' | b'/' => Ok(char::from(byte)),
            b'b' => Ok('\x08'),
            b'f' => Ok('\x0c'),
            b'n' => Ok('\n'),
            b'r' => Ok('\r'),
            b't' => Ok('\t'),
            b'u' => {
                let mut code = self.hex()?;
                if (0xd800..=0xdbff).contains(&code) {
                    self.expect(b'\\')?;
                    self.expect(b'u')?;
                    let low = self.hex()?;
                    if !(0xdc00..=0xdfff).contains(&low) {
                        return Err(self.error(ErrorKind::Syntax));
                    }
                    code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                }
                char::from_u32(code).ok_or_else(|| self.error(ErrorKind::Syntax))
            }
            _ => Err(DecodeError {
                kind: ErrorKind::Syntax,
                offset: self.pos - 1,
            }),
        }
    }
}
