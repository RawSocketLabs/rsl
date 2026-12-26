//! Bounded incremental message framing. Only a complete prefix goes to the
//! namespace-aware reader, so an incomplete UTF-8 suffix cannot poison it.
use crate::{
    DecodeError as E, Decoder, Error, ErrorKind as K, Limits, Reader, XmlDecode, XmlElement,
};
use alloc::vec::Vec;

/// Probe short spans before scanning full blocks for a stop byte.
pub(crate) fn span(mut bytes: &[u8], stop: impl Fn(u8) -> bool + Copy) -> usize {
    let len = bytes.len();
    let (head, tail) = bytes.split_at(len.min(16));
    if let Some(index) = head.iter().position(|&b| stop(b)) {
        return index;
    }
    bytes = tail;
    while let Some(block) = bytes.get(..crate::SCAN_BLOCK) {
        if crate::any_byte(block, stop) {
            break;
        }
        bytes = &bytes[crate::SCAN_BLOCK..];
    }
    len - bytes.len() + bytes.iter().position(|&b| stop(b)).unwrap_or(bytes.len())
}

/// First occurrence of a two- or three-byte XML delimiter. Reduce whole
/// blocks of candidate starts so even dense false prefixes vectorize.
pub(crate) fn delimiter<const N: usize>(s: &[u8], end: &[u8; N]) -> Option<usize> {
    let mut rest = s;
    while let Some(block) = rest.get(..crate::SCAN_BLOCK + N - 1) {
        let mut found = 0;
        for i in 0..crate::SCAN_BLOCK {
            let mut equal = true;
            for j in 0..N {
                equal &= block[i + j] == end[j];
            }
            found |= u8::from(equal);
        }
        if found != 0 {
            break;
        }

        // Keep the final N - 1 bytes for matches crossing the block boundary.
        rest = &rest[crate::SCAN_BLOCK..];
    }
    rest.array_windows::<N>()
        .position(|w| w == end)
        .map(|i| s.len() - rest.len() + i)
}

/// A markup section whose contents can include arbitrary tag delimiters.
#[derive(Clone, Copy)]
pub(crate) enum Terminator {
    /// `<!-- ... -->`
    Comment,

    /// `<![CDATA[ ... ]]>`
    CData,

    /// `<? ... ?>`
    Instruction,
}

impl Terminator {
    /// Return the exclusive end in a token starting at '<'. Revisit only
    /// a partial delimiter from the last read, never bytes of the opener.
    pub(crate) fn boundary(self, token: &[u8], scanned: usize) -> Option<usize> {
        fn find<const N: usize>(
            token: &[u8],
            scanned: usize,
            opener: usize,
            end: &[u8; N],
        ) -> Option<usize> {
            let start = scanned.saturating_sub(N - 1).max(opener);
            Some(start + delimiter(&token[start..], end)? + N)
        }
        match self {
            Self::Comment => find(token, scanned, b"<!--".len(), b"-->"),
            Self::CData => find(token, scanned, b"<![CDATA[".len(), b"]]>"),
            Self::Instruction => find(token, scanned, b"<?".len(), b"?>"),
        }
    }
}

/// Stop at a quote or tag delimiter. A zero quote means outside a value.
pub(crate) fn tag_span(rest: &[u8], q: u8) -> usize {
    // A raw '<' is invalid even inside a quoted value.
    if q == 0 {
        rest.iter()
            .position(|&x| matches!(x, b'"' | b'\'' | b'<' | b'>'))
            .unwrap_or(rest.len())
    } else {
        span(rest, |x| x == q || x == b'<')
    }
}

fn error(kind: K, offset: usize) -> E {
    Error { kind, offset }.into()
}

/// Lexical state at the next byte to inspect.
#[derive(Default, Clone, Copy)]
enum State {
    /// Between markup tokens.
    #[default]
    Content,

    /// Recognizing a markup introducer.
    Open,

    /// Qualified name, possibly split across receives.
    Name,

    /// Start or end tag, possibly inside a quoted value.
    Tag(u8),

    /// Processing instruction, CDATA or comment.
    Until(Terminator),
}

/// Offsets are relative to the unread slice, including after compaction.
#[derive(Default)]
struct Frame {
    /// First unexamined byte.
    pos: usize,

    /// Prefix already checked for XML characters, ending on a UTF-8 boundary.
    checked: usize,

    /// Start of the current markup.
    start: usize,

    /// End of the qualified name once the first delimiter arrives.
    name_end: usize,

    /// Incomplete token.
    state: State,

    /// Byte ranges of open qualified names.
    stack: Vec<core::ops::Range<usize>>,

    /// Total element starts.
    count: usize,

    /// Completed boundary, retained until successful consumption.
    complete: bool,

    /// The complete frame passed XML validation. Appending and compacting
    /// preserve its bytes. Consuming it resets this flag with the other state.
    validated: bool,

    /// Count fallback XML walks independently of typed decode attempts.
    #[cfg(test)]
    validation_walks: usize,
}

impl Frame {
    fn mark_validated(&mut self) {
        debug_assert!(self.complete);
        self.checked = self.pos;
        self.validated = true;
    }

    /// A failed dispatch may have stopped before malformed content. Check
    /// the entire frame once before allowing another model to try it.
    #[inline(never)]
    fn validate(&mut self, input: &[u8], limits: Limits) -> Result<(), E> {
        debug_assert_eq!(input.len(), self.pos);
        if !self.validated {
            #[cfg(test)]
            {
                self.validation_walks += 1;
            }
            let mut reader = Reader::with_checked_prefix(input, limits, self.checked);
            while reader.next_event()?.is_some() {}
            self.mark_validated();
        }
        Ok(())
    }

    /// Advance the unread cursor and reuse storage. An exact read can supersede
    /// a partial scan, so discard any names still on the stack.
    fn consume(&mut self, head: &mut usize, len: usize) {
        *head += len;
        self.stack.clear();
        *self = Self {
            stack: core::mem::take(&mut self.stack),
            ..Self::default()
        };
    }

    fn scan(&mut self, input: &[u8], limits: Limits) -> Result<Option<usize>, E> {
        if self.complete {
            return Ok(Some(self.pos));
        }
        let bounded = &input[..input.len().min(limits.bytes)];
        while self.pos < bounded.len() {
            let b = input[self.pos];
            self.pos += 1;
            let token = &input[self.start..self.pos];
            match self.state {
                State::Content if b == b'<' => {
                    self.start = self.pos - 1;
                    self.state = State::Open;
                }
                State::Content
                    if self.stack.is_empty() && !matches!(b, b' ' | b'\t' | b'\n' | b'\r') =>
                {
                    if self.pos > 3 || !b"\xef\xbb\xbf".starts_with(&input[..self.pos]) {
                        return Err(error(K::Syntax, self.pos - 1));
                    }
                }
                State::Content if !self.stack.is_empty() => {
                    // Text has no framing significance until the next markup.
                    let rest = &bounded[self.pos..];
                    self.pos += span(rest, |x| x == b'<');
                }
                State::Content => {}
                State::Open if token == b"</" => {
                    // Try only when the slash arrives. A split name resumes in
                    // Name without comparing the same prefix on every receive.
                    if self.consume_end(bounded) {
                        self.state = State::Content;
                        if self.stack.is_empty() {
                            self.complete = true;
                            return Ok(Some(self.pos));
                        }
                    } else {
                        self.state = State::Name;
                    }
                }
                State::Open => {
                    self.state = match token {
                        b"<?" => State::Until(Terminator::Instruction),
                        b"<!--" => State::Until(Terminator::Comment),
                        b"<![CDATA[" => State::Until(Terminator::CData),
                        s if b"<!--".starts_with(s) || b"<![CDATA[".starts_with(s) => State::Open,
                        s if s.starts_with(b"<!") => return Err(error(K::Unsupported, self.start)),
                        _ if matches!(b, b'>' | b'<' | b' ' | b'\n' | b'\t' | b'\r') => {
                            return Err(error(K::Syntax, self.start));
                        }
                        _ => State::Name,
                    }
                }
                State::Name => {
                    self.pos -= 1;
                    let rest = &bounded[self.pos..];
                    let Some(len) = rest.iter().position(|b| {
                        matches!(
                            b,
                            b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>' | b'<' | b'\'' | b'"'
                        )
                    }) else {
                        self.pos = bounded.len();
                        break;
                    };
                    self.pos += len;
                    self.name_end = self.pos;
                    if bounded[self.pos] == b'>' {
                        self.pos += 1;
                        if self.close_tag(input, limits)? {
                            return Ok(Some(self.pos));
                        }
                    } else {
                        self.state = State::Tag(0);
                    }
                }
                State::Until(end) => {
                    let Some(len) = end.boundary(&bounded[self.start..], token.len() - 1) else {
                        self.pos = bounded.len();
                        break;
                    };
                    self.pos = self.start + len;
                    self.state = State::Content;
                }
                State::Tag(_) if b == b'<' => return Err(error(K::Syntax, self.pos - 1)),
                State::Tag(0) if matches!(b, b'\'' | b'"') => self.state = State::Tag(b),
                State::Tag(0) if b == b'>' => {
                    if self.close_tag(input, limits)? {
                        return Ok(Some(self.pos));
                    }
                }
                State::Tag(q) if q == b => self.state = State::Tag(0),
                State::Tag(q) => self.pos += tag_span(&bounded[self.pos..], q),
            }
        }
        if input.len() > limits.bytes {
            return Err(error(K::Limit, self.pos));
        }
        self.check_tail(input, limits)
    }

    /// Consume the exact opening name and final delimiter, or leave both
    /// cursor and stack untouched for the general tag scanner.
    fn consume_end(&mut self, bounded: &[u8]) -> bool {
        let Some(open) = self.stack.last() else {
            return false;
        };
        let name = &bounded[open.clone()];
        if !bounded[self.pos..]
            .strip_prefix(name)
            .is_some_and(|tail| tail.starts_with(b">"))
        {
            return false;
        }
        self.pos += name.len() + 1;
        self.stack.pop();
        true
    }

    fn check_tail(&mut self, input: &[u8], limits: Limits) -> Result<Option<usize>, E> {
        let tail = &input[self.checked..];
        let valid = match core::str::from_utf8(tail) {
            Ok(s) => s,
            Err(e) if e.error_len().is_none() => {
                core::str::from_utf8(&tail[..e.valid_up_to()]).map_err(|_| E::Unexpected)?
            }
            Err(e) => return Err(error(K::Character, self.checked + e.valid_up_to())),
        };
        if let Some(i) = crate::invalid_character(valid) {
            return Err(error(K::Character, self.checked + i));
        }
        self.checked += valid.len();
        if self.pos == limits.bytes {
            return Err(error(K::Limit, self.pos));
        }
        Ok(None)
    }

    // At EOF, validate all complete tokens without misclassifying a split
    // start tag, reference or UTF-8 character as permanently malformed.
    fn unfinished(&self, input: &[u8], limits: Limits) -> E {
        let mut end = if matches!(self.state, State::Content) {
            self.checked
        } else {
            self.start
        };
        if let Some(i) = input[..end]
            .iter()
            .rposition(|b| matches!(b, b'&' | b';' | b'>' | b'<'))
            && input[i] == b'&'
        {
            end = i;
        }
        let mut reader = Reader::with_checked_prefix(&input[..end], limits, end);
        loop {
            match reader.next_event() {
                Ok(Some(_)) => (),
                Err(e) if e.kind != K::Incomplete => return e.into(),
                _ => return error(K::Incomplete, input.len()),
            }
        }
    }

    /// Apply the completed tag and report whether it ended the frame.
    fn close_tag(&mut self, input: &[u8], limits: Limits) -> Result<bool, E> {
        let closing = input[self.start + 1] == b'/';
        let begin = self.start + 1 + usize::from(closing);
        let name = begin..self.name_end;
        if closing {
            if self
                .stack
                .pop()
                .is_none_or(|open| input[open] != input[name])
            {
                return Err(error(K::Mismatch, self.start));
            }
        } else {
            self.count += 1;
            if self.stack.len() >= limits.depth || self.count > limits.elements {
                return Err(error(K::Limit, self.start));
            }
            if input[self.pos - 2] != b'/' {
                self.stack.push(name);
            }
        }
        self.state = State::Content;
        self.complete = self.stack.is_empty();
        Ok(self.complete)
    }
}

/// Consume a single XML element with its prolog, leaving every subsequent byte untouched.
/// # Errors
/// Reports incomplete input or decoding failure.
pub fn decode_prefix<'a, T: XmlElement + XmlDecode<'a>>(
    input: &'a [u8],
) -> Result<(T, &'a [u8]), E> {
    Decoder::default().decode_prefix(input)
}
impl Decoder {
    /// Start an independent incremental decoder with these limits and policies.
    #[must_use]
    pub fn stream(&self) -> Stream {
        Stream {
            decoder: *self,
            bytes: Vec::new(),
            head: 0,
            end: 0,
            frame: Frame::default(),
            failure: None,
        }
    }
    /// Decode a single message and return its unread suffix.
    /// # Errors
    /// Reports incomplete input or decoding failure.
    pub fn decode_prefix<'a, T: XmlElement + XmlDecode<'a>>(
        &self,
        input: &'a [u8],
    ) -> Result<(T, &'a [u8]), E> {
        let mut frame = Frame::default();
        let end = frame
            .scan(input, self.limits)?
            .ok_or_else(|| frame.unfinished(input, self.limits))?;
        Ok((self.decode_exact(&input[..end])?, &input[end..]))
    }
}

/// A bounded sans-I/O stream. Malformed XML is terminal. Use [`Self::try_next`]
/// to retry another model on valid XML. Buffer-limit rejection by [`Self::receive`]
/// leaves pending bytes intact so callers can drain first.
pub struct Stream {
    /// Reusable configuration.
    decoder: Decoder,

    /// Initialized storage, including reusable space beyond the committed input.
    bytes: Vec<u8>,

    /// Start of unread input.
    head: usize,

    /// Exclusive end of committed input.
    end: usize,

    /// Progress through the current message.
    frame: Frame,

    /// Sticky parser or model failure.
    failure: Option<E>,
}
/// Writable tail of a [`Stream`]. Only [`commit`](Self::commit) advances the stream.
/// Storage may contain previous input. Always commit just the bytes written.
#[must_use = "commit the number of bytes read or discard the buffer"]
pub struct ReceiveBuffer<'a> {
    /// Initialized storage immediately following the committed input.
    bytes: &'a mut [u8],

    /// Exclusive end of committed input in the stream.
    end: &'a mut usize,

    /// Offset for reporting an oversized commit.
    pending: usize,
}

impl core::ops::Deref for ReceiveBuffer<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.bytes
    }
}

impl core::ops::DerefMut for ReceiveBuffer<'_> {
    fn deref_mut(&mut self) -> &mut [u8] {
        self.bytes
    }
}

impl ReceiveBuffer<'_> {
    pub(crate) fn rebase(&mut self, offset: usize) {
        self.pending = self.pending.saturating_add(offset);
    }

    /// Append the first `count` bytes. Zero leaves the stream unchanged.
    /// # Errors
    /// Returns [`ErrorKind::Limit`](crate::ErrorKind::Limit) without appending
    /// anything if `count` exceeds the offered length.
    #[inline]
    pub fn commit(self, count: usize) -> Result<(), E> {
        if count > self.len() {
            return Err(error(K::Limit, self.pending));
        }
        *self.end += count;
        Ok(())
    }
}

impl Stream {
    /// Append all bytes or none.
    /// # Errors
    /// Reports a previous failure or exhausted byte budget.
    pub fn receive(&mut self, chunk: &[u8]) -> Result<(), E> {
        if chunk.len() > self.available()? {
            return Err(error(K::Limit, self.remaining().len()));
        }
        self.compact_for(chunk.len());
        let end = self.end + chunk.len();
        if end <= self.bytes.len() {
            self.bytes[self.end..end].copy_from_slice(chunk);
        } else {
            self.bytes.truncate(self.end);
            self.bytes.extend_from_slice(chunk);
        }
        self.end = end;
        Ok(())
    }

    /// Borrow up to `max` initialized bytes for a transport read, clipped to
    /// the remaining byte budget. The returned slice is always nonempty.
    /// Pass it to a reader as `&mut buffer`, then call `buffer.commit(n)?`.
    /// Dropping it on EOF, cancellation or an I/O error appends nothing.
    /// Drain complete messages before requesting another buffer.
    /// # Errors
    /// Reports a previous failure or [`ErrorKind::Limit`](crate::ErrorKind::Limit)
    /// for a zero request, full buffer or unallocatable reservation.
    pub fn receive_buffer(&mut self, max: usize) -> Result<ReceiveBuffer<'_>, E> {
        let len = max.min(self.available()?);
        if len == 0 {
            return Err(error(K::Limit, self.remaining().len()));
        }
        self.compact_for(len);
        let limit = self.end + len;
        if limit > self.bytes.len() {
            self.bytes
                .try_reserve(limit - self.bytes.len())
                .map_err(|_| error(K::Limit, self.remaining().len()))?;
            self.bytes.resize(limit, 0);
        }
        Ok(ReceiveBuffer {
            pending: self.remaining().len(),
            bytes: &mut self.bytes[self.end..limit],
            end: &mut self.end,
        })
    }

    fn available(&self) -> Result<usize, E> {
        if let Some(e) = self.failure {
            return Err(e);
        }
        Ok(self.decoder.limits.bytes - self.remaining().len())
    }

    fn compact_for(&mut self, len: usize) {
        let pending = self.remaining().len();
        if self.head > 0 && (self.head >= pending || len > self.decoder.limits.bytes - self.end) {
            self.bytes.copy_within(self.head..self.end, 0);
            self.end = pending;
            self.head = 0;
        }
    }
    /// Unconsumed bytes including an incomplete message.
    #[must_use]
    pub fn remaining(&self) -> &[u8] {
        &self.bytes[self.head..self.end]
    }
    /// The enclosing token scanner already consumed the opening tag. Start
    /// framing at its content, retaining only offsets for future refills.
    pub(crate) fn begin_record(
        &mut self,
        len: usize,
        name_len: usize,
        limits: Limits,
    ) -> Result<(), E> {
        let input = &self.bytes[self.head..self.end];
        self.frame.pos = len;
        self.frame.checked = len;
        self.frame.name_end = 1 + name_len;
        self.frame.close_tag(input, limits)?;
        Ok(())
    }

    /// Frame a selected child under the remaining document budgets.
    pub(crate) fn record_boundary(&mut self, limits: Limits) -> Result<Option<(usize, usize)>, E> {
        let input = &self.bytes[self.head..self.end];
        let end = self.frame.scan(input, limits).map_err(|e| {
            // A shorter receive would have checked the preceding characters
            // before the framing error. Preserve that precedence on bulk reads.
            if let Err(
                character @ E::Xml(Error {
                    kind: K::Character, ..
                }),
            ) = self.frame.check_tail(&input[..self.frame.pos], limits)
            {
                return character;
            }
            e
        })?;
        Ok(end.map(|len| (len, self.frame.checked)))
    }

    /// Release a processed token or a complete record.
    pub(crate) fn discard(&mut self, len: usize) {
        self.frame.consume(&mut self.head, len);
    }

    #[cfg(test)]
    pub(crate) fn storage(&self) -> (usize, usize) {
        (self.bytes.capacity(), self.frame.stack.capacity())
    }

    fn boundary(&mut self) -> Result<Option<usize>, E> {
        if let Some(e) = self.failure {
            return Err(e);
        }
        self.frame
            .scan(&self.bytes[self.head..self.end], self.decoder.limits)
            .inspect_err(|&e| self.failure = Some(e))
    }
    /// Decode without consuming a complete message. A model mismatch leaves
    /// the message available to another type. XML errors remain terminal.
    /// # Errors
    /// Reports malformed or invalid input.
    pub fn peek<'a, T: XmlElement + XmlDecode<'a>>(&'a mut self) -> Result<Option<T>, E> {
        self.dispatch::<T, false>()
    }

    /// Consume a matching frame and return its value, which may borrow input.
    /// Returns `Ok(None)` only while waiting for a complete frame.
    /// # Errors
    /// Like [`Self::peek`], a model or policy error leaves valid XML available
    /// for another attempt. Malformed XML latches the failure.
    pub fn try_next<'a, T: XmlElement + XmlDecode<'a>>(&'a mut self) -> Result<Option<T>, E> {
        self.dispatch::<T, true>()
    }

    fn dispatch<'a, T: XmlElement + XmlDecode<'a>, const CONSUME: bool>(
        &'a mut self,
    ) -> Result<Option<T>, E> {
        let Some(len) = self.boundary()? else {
            return Ok(None);
        };
        let input = &self.bytes[self.head..self.head + len];
        let value = match self.decoder.decode_frame(input, self.frame.checked) {
            Ok(value) => value,
            Err(err) => {
                self.frame
                    .validate(input, self.decoder.limits)
                    .inspect_err(|&e| self.failure = Some(e))?;
                return Err(err);
            }
        };
        if CONSUME {
            self.frame.consume(&mut self.head, len);
        } else {
            // A successful peek decoded the entire document, including its end.
            self.frame.mark_validated();
        }
        Ok(Some(value))
    }

    /// Consume exactly `len` bytes as one document, including any XML epilog.
    /// Use a byte count supplied by the enclosing protocol. This bypasses the
    /// boundary scanner. Bytes after the document remain untouched.
    ///
    /// Returns `Ok(None)` without decoding if fewer bytes are buffered. The
    /// caller owns the length and must check for a short body at transport EOF.
    /// # Errors
    /// Zero or over-budget lengths return a recoverable [`ErrorKind::Limit`](crate::ErrorKind::Limit).
    /// Once all bytes arrive, any decoding failure is terminal, including
    /// incomplete XML within the declared document.
    pub fn next_exact<'a, T: XmlElement + XmlDecode<'a>>(
        &'a mut self,
        len: usize,
    ) -> Result<Option<T>, E> {
        if let Some(e) = self.failure {
            return Err(e);
        }
        if len == 0 || len > self.decoder.limits.bytes {
            return Err(error(K::Limit, 0));
        }
        if self.end - self.head < len {
            return Ok(None);
        }
        self.consume(len, 0)
    }

    /// Borrow a complete message until the next stream mutation.
    /// # Errors
    /// Reports malformed input or a type or policy mismatch.
    pub fn next_borrowed<'a, T: XmlElement + XmlDecode<'a>>(&'a mut self) -> Result<Option<T>, E> {
        let Some(len) = self.boundary()? else {
            return Ok(None);
        };
        self.consume(len, self.frame.checked)
    }

    fn consume<'a, T: XmlElement + XmlDecode<'a>>(
        &'a mut self,
        len: usize,
        checked: usize,
    ) -> Result<Option<T>, E> {
        let value = self
            .decoder
            .decode_frame(&self.bytes[self.head..self.head + len], checked)
            .inspect_err(|&e| self.failure = Some(e))?;
        self.frame.consume(&mut self.head, len);
        Ok(Some(value))
    }
    /// Return a message independent of the receive buffer.
    /// # Errors
    /// Reports malformed input or a type or policy mismatch.
    pub fn next_owned<T: XmlElement + for<'de> XmlDecode<'de>>(&mut self) -> Result<Option<T>, E> {
        self.next_borrowed()
    }
    /// Check for a clean end after draining messages. Trailing XML whitespace is accepted.
    /// # Errors
    /// Distinguishes malformed XML, a truncated frame and undrained messages.
    pub fn finish(&mut self) -> Result<(), E> {
        self.check_end().inspect_err(|&e| {
            if !matches!(
                e,
                E::Undrained
                    | E::Xml(Error {
                        kind: K::Incomplete,
                        ..
                    })
            ) {
                self.failure = Some(e);
            }
        })
    }
    fn check_end(&mut self) -> Result<(), E> {
        if let Some(e) = self.failure {
            return Err(e);
        }
        if self
            .remaining()
            .iter()
            .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        {
            return Ok(());
        }
        let len = self.boundary()?;
        let input = &self.bytes[self.head..self.end];
        if let Some(end) = len {
            self.frame.validate(&input[..end], self.decoder.limits)?;
            return Err(E::Undrained);
        }
        Err(self.frame.unfinished(input, self.decoder.limits))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::{ElementReader, Match, Name};

    struct Ping;
    impl XmlElement for Ping {
        fn element_name(&self) -> Name<'_> {
            "Ping".into()
        }
        fn match_name(name: Name<'_>) -> Match {
            if name == "Ping".into() {
                Match::Exact
            } else {
                Match::None
            }
        }
    }
    impl<'de> XmlDecode<'de> for Ping {
        fn xml_decode(_: &mut ElementReader<'de, '_>) -> Result<Self, E> {
            Ok(Self)
        }
    }

    #[test]
    fn quoted_spans_stop_at_the_quote_or_illegal_opener() {
        for &quote in b"'\"" {
            let other = if quote == b'\'' { b'"' } else { b'\'' };
            let mut rest = [other; 2 * crate::SCAN_BLOCK + 32];
            assert_eq!(tag_span(&rest, quote), rest.len());
            for marker in [b'<', quote] {
                for i in 0..rest.len() {
                    rest[i] = marker;
                    assert_eq!(tag_span(&rest, quote), i);
                    rest[i] = other;
                }
            }
        }
    }

    #[test]
    fn delimiter_search_matches_first_complete_sequence_across_block_boundaries() {
        fn check<const N: usize>(end: &[u8; N]) {
            for fill in [b'>', end[0], b'x'] {
                let mut bytes = [fill; 2 * crate::SCAN_BLOCK + 32];
                for offset in 0..=bytes.len() - N {
                    bytes.fill(fill);
                    bytes[offset..offset + N].copy_from_slice(end);
                    let expected = bytes.windows(N).position(|w| w == end);
                    assert_eq!(delimiter(&bytes, end), expected);
                    assert_eq!(
                        delimiter(&bytes[..offset + N - 1], end),
                        bytes[..offset + N - 1].windows(N).position(|w| w == end)
                    );
                }
            }
        }
        check(b"-->");
        check(b"--");
        check(b"]]>");
        check(b"?>");
    }

    #[test]
    fn retries_share_one_validation_across_compaction_and_finish() {
        let mut stream = Decoder::default().stream();
        stream.receive(b"<Ping></Ping><Other/>").unwrap();
        stream.next_owned::<Ping>().unwrap().unwrap();
        assert!(stream.try_next::<Ping>().is_err());
        assert_eq!(stream.frame.validation_walks, 1);
        assert_eq!(stream.frame.checked, b"<Other/>".len());

        // The consumed prefix is longer than the pending frame.
        stream.receive(b"<Ping/>").unwrap();
        assert_eq!(stream.head, 0);
        assert!(stream.peek::<Ping>().is_err());
        assert!(stream.try_next::<Ping>().is_err());
        assert_eq!(stream.finish(), Err(E::Undrained));
        assert_eq!(stream.frame.validation_walks, 1);
        assert_eq!(stream.remaining(), b"<Other/><Ping/>");
    }

    #[test]
    fn peek_and_finish_establish_validation_for_only_the_current_frame() {
        let mut stream = Decoder::default().stream();
        stream
            .receive(b"<Ping/><Ping/><Other>&bad;</Other>")
            .unwrap();
        stream.peek::<Ping>().unwrap().unwrap();
        assert_eq!(stream.finish(), Err(E::Undrained));
        assert_eq!(stream.frame.validation_walks, 0);
        stream.try_next::<Ping>().unwrap().unwrap();
        assert_eq!(stream.finish(), Err(E::Undrained));
        assert_eq!(stream.finish(), Err(E::Undrained));
        assert_eq!(stream.frame.validation_walks, 1);
        stream.next_exact::<Ping>(7).unwrap().unwrap();
        assert!(matches!(stream.try_next::<Ping>(), Err(E::Xml(_))));
        assert!(!stream.frame.validated);
        assert_eq!(stream.frame.validation_walks, 1);
    }

    #[test]
    fn stack_reuse_resets_per_frame_limits_and_offsets() {
        let mut stream = Decoder::builder()
            .limits(Limits {
                elements: 1,
                ..Limits::default()
            })
            .build()
            .unwrap()
            .stream();
        stream
            .receive(b"<Ping></Ping><Ping/><Ping></Ping>")
            .unwrap();
        assert_eq!(stream.boundary().unwrap(), Some(13));
        let stack = stream.frame.stack.as_ptr();
        assert!(stream.frame.stack.capacity() > 0);
        for _ in 0..3 {
            assert!(stream.next_owned::<Ping>().unwrap().is_some());
            assert_eq!(stream.frame.stack.len(), 0);
            assert_eq!(stream.frame.stack.as_ptr(), stack);
        }
        stream.finish().unwrap();
    }

    #[test]
    fn impossible_reservation_keeps_the_pending_prefix() {
        let mut stream = Decoder::builder()
            .limits(Limits {
                bytes: usize::MAX,
                ..Limits::default()
            })
            .build()
            .unwrap()
            .stream();
        stream.receive(b"<r").unwrap();
        assert_eq!(
            stream.receive_buffer(usize::MAX).err(),
            Some(error(K::Limit, 2))
        );
        assert_eq!(stream.remaining(), b"<r");
        stream.receive(b"/>").unwrap();
        assert_eq!(stream.boundary().unwrap(), Some(4));
    }

    #[test]
    fn only_a_valid_commit_publishes_input() {
        let mut stream = Decoder::default().stream();
        stream.receive(b"<r").unwrap();
        assert_eq!(stream.receive_buffer(0).err(), Some(error(K::Limit, 2)));
        {
            let mut slot = stream.receive_buffer(8192).unwrap();
            slot[..2].copy_from_slice(b"/>");
        }
        let storage = stream.bytes.as_ptr();
        stream.receive_buffer(8).unwrap().commit(0).unwrap();
        assert_eq!(
            stream.receive_buffer(1).unwrap().commit(2),
            Err(error(K::Limit, 2))
        );
        assert_eq!(stream.remaining(), b"<r");
        assert_eq!(stream.boundary().unwrap(), None);
        let mut slot = stream.receive_buffer(8192).unwrap();
        slot[..2].copy_from_slice(b"/>");
        slot.commit(2).unwrap();
        assert_eq!(stream.bytes.as_ptr(), storage);
        assert_eq!(stream.remaining(), b"<r/>");
        assert_eq!(stream.boundary().unwrap(), Some(4));
    }
}
