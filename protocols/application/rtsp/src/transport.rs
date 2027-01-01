//! Select a single interleaved RTP/AVP transport.

use crate::Headers;

/// Negotiated channels on the same reliable connection as RTSP.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Channels {
    /// Channel carrying RTP data.
    pub media: u8,

    /// Channel carrying RTCP packets in both directions.
    pub control: u8,
}

impl Channels {
    fn parse(value: &str) -> Option<Self> {
        let channel = |s: &str| {
            let s = s.trim();
            if s.len() > 3 || !s.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            s.parse::<u8>().ok()
        };
        let (media, control) = if let Some((a, b)) = value.split_once('-') {
            (channel(a)?, channel(b)?)
        } else {
            let media = channel(value)?;
            (media, media.checked_add(1)?)
        };
        (media != control).then_some(Self { media, control })
    }

    //~ models rfc2326#12.39
    fn offered(spec: &str) -> Option<Self> {
        let mut fields = spec.split(';').map(str::trim);
        if !fields.next()?.eq_ignore_ascii_case("RTP/AVP/TCP") {
            return None;
        }
        let mut pair = None;
        let mut unicast = false;
        let mut play = false;
        for parameter in fields {
            if !unicast && parameter.eq_ignore_ascii_case("unicast") {
                unicast = true;
                continue;
            }
            // Only RECORD gives append a meaning. This server only plays.
            if parameter.eq_ignore_ascii_case("append") {
                continue;
            }
            let (name, value) = parameter.split_once('=')?;
            let value = value.trim();
            if pair.is_none() && name.trim().eq_ignore_ascii_case("interleaved") {
                pair = Some(Self::parse(value)?);
            } else if !play
                && name.trim().eq_ignore_ascii_case("mode")
                && matches!(value, "PLAY" | "\"PLAY\"")
            {
                play = true;
            } else {
                return None;
            }
        }
        if unicast { pair } else { None }
    }

    /// First supported alternative in the client's order, including repeated fields.
    pub(super) fn select(headers: Headers<'_>) -> Option<Self> {
        headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("Transport"))
            .flat_map(|(_, value)| crate::text::list(value))
            .find_map(Self::offered)
    }
}
