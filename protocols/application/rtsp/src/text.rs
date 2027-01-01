//! RTSP start lines, field syntax and body lengths.

use alloc::vec::Vec;
use core::fmt::Write;
use core::str;

use crate::{Error, MAX_BODY, MAX_HEAD};

/// The protocol version as received, including the prefix for unknown versions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Version<'a> {
    /// RTSP/1.0 (RFC 2326).
    V1,

    /// RTSP/2.0 (RFC 7826).
    V2,

    /// A different version in the same numeric syntax.
    Other(&'a str),
}

impl<'a> Version<'a> {
    fn has_prefix(raw: &str) -> bool {
        raw.as_bytes()
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"RTSP/"))
    }

    //~ models rfc2326#3.1
    //~ models rfc2068#3.1
    //~ models rfc7826#4.1
    fn numbers(raw: &'a str) -> Result<(&'a str, &'a str), Error> {
        // The components have no machine-integer limit.
        fn significant(s: &str) -> &str {
            match s.trim_start_matches('0') {
                "" => "0",
                other => other,
            }
        }

        if !Self::has_prefix(raw) {
            return Err(Error::StartLine);
        }
        let (major, minor) = raw[5..].split_once('.').ok_or(Error::StartLine)?;
        if !digits(major) || !digits(minor) {
            return Err(Error::StartLine);
        }

        Ok((significant(major), significant(minor)))
    }

    fn parse(raw: &'a str) -> Result<Self, Error> {
        match raw {
            "RTSP/1.0" => Ok(Self::V1),
            "RTSP/2.0" => Ok(Self::V2),
            _ => match Self::numbers(raw)? {
                ("1", "0") => Ok(Self::V1),
                ("2", "0") => Ok(Self::V2),
                _ => Ok(Self::Other(raw)),
            },
        }
    }

    /// Complete version token.
    #[must_use]
    pub const fn as_str(self) -> &'a str {
        match self {
            Self::V1 => "RTSP/1.0",
            Self::V2 => "RTSP/2.0",
            Self::Other(raw) => raw,
        }
    }
}

/// Case-sensitive method. Unknown tokens remain available to the application.
//~ models rfc2326#6.1
//~ models rfc7826#20.2.2
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method<'a> {
    /// Query supported methods and extensions.
    Options,

    /// Request a presentation description.
    Describe,

    /// Supply a presentation description (1.0).
    Announce,

    /// Negotiate transport for a stream.
    Setup,

    /// Begin or resume playback.
    Play,

    /// Notify a player of a presentation event (2.0).
    PlayNotify,

    /// Suspend delivery.
    Pause,

    /// Release a stream or session.
    Teardown,

    /// Read parameter values or check liveness.
    GetParameter,

    /// Modify parameter values or check liveness.
    SetParameter,

    /// Direct the client to another location.
    Redirect,

    /// Begin recording (1.0).
    Record,

    /// Extension or unrecognized token.
    Other(&'a str),
}

impl<'a> Method<'a> {
    fn parse(value: &'a str) -> Self {
        match value {
            "OPTIONS" => Self::Options,
            "DESCRIBE" => Self::Describe,
            "ANNOUNCE" => Self::Announce,
            "SETUP" => Self::Setup,
            "PLAY" => Self::Play,
            "PLAY_NOTIFY" => Self::PlayNotify,
            "PAUSE" => Self::Pause,
            "TEARDOWN" => Self::Teardown,
            "GET_PARAMETER" => Self::GetParameter,
            "SET_PARAMETER" => Self::SetParameter,
            "REDIRECT" => Self::Redirect,
            "RECORD" => Self::Record,
            _ => Self::Other(value),
        }
    }

    /// Method token in the request line.
    #[must_use]
    pub const fn as_str(self) -> &'a str {
        match self {
            Self::Options => "OPTIONS",
            Self::Describe => "DESCRIBE",
            Self::Announce => "ANNOUNCE",
            Self::Setup => "SETUP",
            Self::Play => "PLAY",
            Self::PlayNotify => "PLAY_NOTIFY",
            Self::Pause => "PAUSE",
            Self::Teardown => "TEARDOWN",
            Self::GetParameter => "GET_PARAMETER",
            Self::SetParameter => "SET_PARAMETER",
            Self::Redirect => "REDIRECT",
            Self::Record => "RECORD",
            Self::Other(raw) => raw,
        }
    }
}

/// Start line of either kind of control message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Line<'a> {
    /// An operation on a resource.
    Request {
        /// Exact, case-sensitive operation.
        method: Method<'a>,

        /// Request URI or asterisk, without normalization.
        target: &'a str,
    },

    /// A reply to a request.
    Response {
        /// Three-digit status code.
        status: u16,

        /// Text after the code.
        reason: &'a str,
    },
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            matches!(b, 0x21 | 0x23..=0x27 | 0x2a..=0x2b | 0x2d..=0x2e
            | b'0'..=b'9' | b'A'..=b'Z' | 0x5e..=0x7a | 0x7c | 0x7e)
        })
}

fn text(s: &str) -> bool {
    s.bytes().all(|b| b == b'\t' || !b.is_ascii_control())
}

impl<'a> Line<'a> {
    fn parse(s: &'a str) -> Result<(Self, Version<'a>), Error> {
        let (first, tail) = s.split_once(' ').ok_or(Error::StartLine)?;
        let (second, third) = tail.split_once(' ').ok_or(Error::StartLine)?;
        let (line, version) = if Version::has_prefix(first) {
            if second.len() != 3 || !digits(second) {
                return Err(Error::StartLine);
            }
            let status = second.parse().map_err(|_| Error::StartLine)?;
            (
                Self::Response {
                    status,
                    reason: third,
                },
                Version::parse(first)?,
            )
        } else {
            (
                Self::Request {
                    method: Method::parse(first),
                    target: second,
                },
                Version::parse(third)?,
            )
        };
        line.check()?;
        Ok((line, version))
    }

    fn check(self) -> Result<(), Error> {
        let valid = match self {
            Self::Request { method, target } => {
                let name = method.as_str();
                token(name)
                    && !name.starts_with('$')
                    && !target.is_empty()
                    && target.bytes().all(|b| b.is_ascii_graphic())
            }
            Self::Response { status, reason } => status <= 999 && text(reason),
        };
        valid.then_some(()).ok_or(Error::StartLine)
    }

    //~ models rfc2326#4.4
    fn no_body(self, version: Version<'_>) -> bool {
        version == Version::V1
            && matches!(
                self,
                Self::Response {
                    status: 100..=199 | 204 | 304,
                    ..
                }
            )
    }
}

/// Borrowed fields in wire order, preserving spelling and repetition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Headers<'a> {
    /// Exactly the field lines, each terminated by CRLF.
    raw: &'a str,
}

fn field(line: &str) -> Option<(&str, &str)> {
    let (name, value) = line.split_once(':')?;
    Some((
        name.trim_end_matches([' ', '\t']),
        value.trim_matches([' ', '\t']),
    ))
}

impl<'a> Headers<'a> {
    /// All name/value pairs, trimming horizontal whitespace around values.
    pub fn iter(self) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.raw.split_terminator("\r\n").filter_map(field)
    }

    /// The original header lines without the final empty line.
    #[must_use]
    pub const fn as_str(self) -> &'a str {
        self.raw
    }

    /// Look up a field that must occur at most once. Field names ignore case.
    ///
    /// # Errors
    /// [`Error::Header`] if repeated. Use [`Self::iter`] for list-valued fields.
    pub fn single(self, name: &str) -> Result<Option<&'a str>, Error> {
        let mut found = self
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(name));
        let value = found.next().map(|(_, value)| value);
        if found.next().is_some() {
            return Err(Error::Header);
        }
        Ok(value)
    }

    //~ models rfc2326#12.14
    //~ models rfc7826#18.17
    fn length(self, ignore: bool) -> Result<usize, Error> {
        let mut length = None;
        for line in self.raw.split_terminator("\r\n") {
            let (name, value) = field(line).ok_or(Error::Header)?;
            if !token(name) || !text(value) {
                return Err(Error::Header);
            }
            if name.eq_ignore_ascii_case("Transfer-Encoding") {
                return Err(Error::Length);
            }
            if name.eq_ignore_ascii_case("Content-Length") {
                if length.is_some() || !digits(value) {
                    return Err(Error::Length);
                }
                length = Some(value);
            }
        }
        match length {
            Some(raw) if !ignore => raw.parse().map_err(|_| Error::BodyTooLong),
            _ => Ok(0),
        }
    }
}

/// One request or response. The body can contain arbitrary octets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Message<'a> {
    /// Request method and target, or status and reason.
    pub line: Line<'a>,

    /// Protocol token from the start line.
    pub version: Version<'a>,

    /// Header fields as received.
    pub headers: Headers<'a>,

    /// Exactly the declared body, or an empty slice for bodyless messages.
    pub body: &'a [u8],
}

impl<'a> Message<'a> {
    /// Read a complete head through the empty line and return its required body length.
    pub(super) fn head(bytes: &'a [u8]) -> Result<(Self, usize), Error> {
        let raw = str::from_utf8(bytes).map_err(|_| Error::Header)?;
        let (start, rest) = raw.split_once("\r\n").ok_or(Error::StartLine)?;
        let (line, version) = Line::parse(start)?;
        let headers = Headers {
            raw: rest.strip_suffix("\r\n").ok_or(Error::Header)?,
        };
        let length = headers.length(line.no_body(version))?;
        if length > MAX_BODY {
            return Err(Error::BodyTooLong);
        }
        Ok((
            Self {
                line,
                version,
                headers,
                body: &[],
            },
            length,
        ))
    }
}

impl Line<'_> {
    /// Build a message, deriving Content-Length in bytes. Supply the other
    /// fields, including `CSeq`, in the order wanted on the wire.
    ///
    /// # Errors
    /// Invalid start line, fields with control characters, explicit length
    /// or transfer coding, a body on a bodyless reply or a size limit.
    pub fn encode(
        self,
        version: Version<'_>,
        fields: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Vec<u8>, Error> {
        self.check()?;
        let version = Version::parse(version.as_str())?;
        if version == Version::V2 && matches!(self, Self::Response { reason: "", .. }) {
            return Err(Error::StartLine);
        }

        // RFC 7826 sections 5.3 and 17.3.2, 17.3.3 and 17.3.5. Accept
        // the length on input to consume unexpected data, never send it.
        let bodyless = self.no_body(version)
            || (version == Version::V2
                && matches!(
                    self,
                    Self::Response {
                        status: 301 | 302 | 304,
                        ..
                    }
                ));
        if bodyless && !body.is_empty() {
            return Err(Error::Length);
        }
        if body.len() > MAX_BODY {
            return Err(Error::BodyTooLong);
        }
        let normalized;
        let ver = if let Version::Other(raw) = version {
            if raw.len() > MAX_HEAD {
                return Err(Error::HeadTooLong);
            }
            let (major, minor) = Version::numbers(raw)?;
            normalized = alloc::format!("RTSP/{major}.{minor}");
            normalized.as_str()
        } else {
            version.as_str()
        };
        let mut head = match self {
            Self::Request { method, target } => {
                let method = method.as_str();
                if method
                    .len()
                    .saturating_add(target.len())
                    .saturating_add(ver.len())
                    > MAX_HEAD
                {
                    return Err(Error::HeadTooLong);
                }
                alloc::format!("{method} {target} {ver}\r\n")
            }
            Self::Response { status, reason } => {
                if ver.len() + reason.len() > MAX_HEAD {
                    return Err(Error::HeadTooLong);
                }
                alloc::format!("{ver} {status:03} {reason}\r\n")
            }
        };
        for &(name, value) in fields {
            if !token(name) || !text(value) {
                return Err(Error::Header);
            }
            if name.eq_ignore_ascii_case("Content-Length")
                || name.eq_ignore_ascii_case("Transfer-Encoding")
            {
                return Err(Error::Length);
            }
            if (head.len() + 4)
                .saturating_add(name.len())
                .saturating_add(value.len())
                > MAX_HEAD
            {
                return Err(Error::HeadTooLong);
            }
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }
        if !bodyless {
            let _ = write!(head, "Content-Length: {}\r\n", body.len());
        }
        head.push_str("\r\n");
        if head.len() > MAX_HEAD {
            return Err(Error::HeadTooLong);
        }
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(body);
        Ok(bytes)
    }
}

/// Split a header list without treating commas in quoted parameters
/// as the beginning of another offer.
pub(crate) fn list(value: &str) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    let mut escaped = false;
    value.split(move |ch| {
        if escaped {
            escaped = false;
        } else if quoted && ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            quoted = !quoted;
        } else {
            return !quoted && ch == ',';
        }
        false
    })
}
