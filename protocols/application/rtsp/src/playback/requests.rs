//! Unsupported methods and transports leave playback unchanged.

use alloc::string::String;
use core::time::Duration;

use super::{Decision, Playback, State, TRACK};
use crate::{Channels, Error, Headers, Method};

const BAD: Decision = Decision::Refuse(400, "Bad Request");
const SESSION: Decision = Decision::Refuse(454, "Session Not Found");
const STATE: Decision = Decision::Refuse(455, "Method Not Valid in This State");
const UNSUPPORTED: Decision = Decision::Refuse(456, "Header Field Not Valid for Resource");
const RANGE: Decision = Decision::Refuse(457, "Invalid Range");
const UNKNOWN: Decision = Decision::Refuse(501, "Not Implemented");

impl Playback<'_> {
    /// Negotiate one resource. The supplied URL is only compared, never
    /// resolved, opened or copied into a response.
    //~ models rfc2326#10
    pub(super) fn decide(
        &self,
        method: Method<'_>,
        target: &str,
        headers: Headers<'_>,
        body: bool,
    ) -> Result<Decision, Error> {
        let track = target.strip_prefix(self.base) == Some(TRACK);
        let presentation = target == self.base || self.base.strip_suffix('/') == Some(target);
        if !(track || presentation || (method == Method::Options && target == "*")) {
            return Ok(Decision::Refuse(404, "Not Found"));
        }
        if let Some(features) = required(headers) {
            return Ok(Decision::Unsupported(features));
        }
        let session = headers.single("Session")?;
        if session.is_some_and(|id| self.channels.is_none() || id != self.id) {
            return Ok(SESSION);
        }
        Ok(match method {
            Method::Announce
            | Method::Record
            | Method::Redirect
            | Method::Other(_)
            | Method::PlayNotify => UNKNOWN,
            Method::GetParameter | Method::SetParameter if body => {
                Decision::Refuse(451, "Parameter Not Understood")
            }
            _ if body => Decision::Refuse(415, "Unsupported Media Type"),
            Method::Options => Decision::Options,
            Method::Describe if !accepts_sdp(headers) => Decision::Refuse(406, "Not Acceptable"),
            Method::Describe => Decision::Describe,
            Method::GetParameter | Method::SetParameter => Decision::KeepAlive,
            Method::Setup if !track => Decision::Refuse(459, "Aggregate Operation Not Allowed"),
            Method::Setup if self.channels.is_some() && session.is_none() => SESSION,
            Method::Setup if !matches!(self.state, State::Idle | State::Ready) => STATE,
            Method::Setup => match Channels::select(headers) {
                Some(pair) => Decision::Setup(pair),
                None => Decision::Refuse(461, "Unsupported Transport"),
            },
            Method::Play | Method::Pause | Method::Teardown if session.is_none() => SESSION,
            Method::Play => self.play(headers)?,
            Method::Pause if self.state != State::Playing => STATE,
            Method::Pause if headers.single("Range")?.is_some() => UNSUPPORTED,
            Method::Pause => Decision::Pause,
            Method::Teardown => Decision::Teardown,
        })
    }

    //~ models rfc2326#10.5
    fn play(&self, headers: Headers<'_>) -> Result<Decision, Error> {
        for name in ["Scale", "Speed"] {
            if headers.single(name)?.is_some_and(|s| !decimal(s, "1")) {
                return Ok(UNSUPPORTED);
            }
        }
        if let Some(value) = headers.single("Range")? {
            let Some((unit, interval)) = value.split_once('=') else {
                return Ok(BAD);
            };
            if !unit.trim().eq_ignore_ascii_case("npt") {
                return Ok(UNKNOWN);
            }
            let Some((begin, end)) = interval.split_once('-') else {
                return Ok(RANGE);
            };
            let (begin, end) = (begin.trim(), end.trim());
            if begin == "now" || end == "now" || end.contains(';') {
                return Ok(UNSUPPORTED);
            }
            let zero = (Duration::ZERO, "");
            let limit = (self.duration, "");
            let Some(start) = point(begin).or_else(|| begin.is_empty().then_some(zero)) else {
                return Ok(RANGE);
            };
            if start >= limit {
                return Ok(RANGE);
            }
            if !end.is_empty() {
                return Ok(match point(end) {
                    // Players can echo the full range from DESCRIBE.
                    Some(stop) if self.state == State::Ready && start == zero && stop == limit => {
                        Decision::Play
                    }
                    Some(stop) if stop > start && stop <= limit => UNSUPPORTED,
                    _ => RANGE,
                });
            }
            if begin.is_empty() {
                return Ok(RANGE);
            }
            if self.state != State::Ready || start != zero {
                return Ok(UNSUPPORTED);
            }
        }
        Ok(Decision::Play)
    }
}

/// Keep all significant digits after nanoseconds. For equal durations,
/// comparing these decimal tails lexically gives exact bounds checks.
//~ models rfc2326#3.6
fn point(value: &str) -> Option<(Duration, &str)> {
    fn digits(value: &str) -> Option<u64> {
        value
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| value.parse().ok())?
    }
    fn component(value: &str) -> Option<u64> {
        digits(value).filter(|&n| value.len() <= 2 && n < 60)
    }
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let seconds = if let Some((hours, rest)) = whole.split_once(':') {
        let (minutes, seconds) = rest.split_once(':')?;
        digits(hours)?
            .checked_mul(3600)?
            .checked_add(component(minutes)? * 60 + component(seconds)?)?
    } else {
        digits(whole)?
    };
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let width = fraction.len().min(9);
    let (head, tail) = fraction.split_at(width);
    let nanos = digits(head).unwrap_or(0) * 10u64.pow(u32::try_from(9 - width).ok()?);
    let time = Duration::from_secs(seconds).checked_add(Duration::from_nanos(nanos))?;
    Some((time, tail.trim_end_matches('0')))
}

fn decimal(s: &str, expected: &str) -> bool {
    let (whole, fraction) = s.split_once('.').unwrap_or((s, ""));
    !whole.is_empty()
        && whole.trim_start_matches('0') == expected.trim_start_matches('0')
        && fraction.bytes().all(|b| b == b'0')
}

//~ models rfc2326#12.27
//~ models rfc2326#12.32
fn required(headers: Headers<'_>) -> Option<String> {
    let mut unsupported = String::new();
    for (name, value) in headers.iter() {
        if name.eq_ignore_ascii_case("Require") || name.eq_ignore_ascii_case("Proxy-Require") {
            for feature in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if !unsupported.is_empty() {
                    unsupported.push_str(", ");
                }
                unsupported.push_str(feature);
            }
        }
    }
    (!unsupported.is_empty()).then_some(unsupported)
}

/// Prefer the most specific matching media range. An explicit refusal of
/// application/sdp takes precedence over an accepted wildcard.
fn accepts_sdp(headers: Headers<'_>) -> bool {
    let mut present = false;
    let mut best = 0;
    let mut allowed = false;
    for (name, value) in headers.iter() {
        if !name.eq_ignore_ascii_case("Accept") {
            continue;
        }
        present = true;
        for item in crate::text::list(value) {
            let mut fields = item.split(';').map(str::trim);
            let kind = fields.next().unwrap_or_default();
            let rank = if kind.eq_ignore_ascii_case("application/sdp") {
                3
            } else if kind.eq_ignore_ascii_case("application/*") {
                2
            } else if kind == "*/*" {
                1
            } else {
                continue;
            };
            // A parameter before q narrows the media range. Plain SDP
            // has none. Fields after q are acceptance extensions.
            let accept = match fields.next() {
                None => true,
                Some(parameter) => match parameter.split_once('=') {
                    Some((name, value)) if name.trim().eq_ignore_ascii_case("q") => {
                        !decimal(value.trim(), "0")
                    }
                    _ => continue,
                },
            };
            if rank > best {
                best = rank;
                allowed = accept;
            } else if rank == best {
                allowed |= accept;
            }
        }
    }
    !present || allowed
}
