//! Structural feedback views. Sequence comparisons belong to a live send window.

use bnb::{bin, bitfield, u31};

use crate::Error;

/// The four words shared by small and full ACKs.
#[bin(big, no_builder)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measurements {
    /// Sequence number of the first packet still needed.
    pub next: u32,

    /// Receiver estimate of round-trip time, in microseconds.
    pub rtt: u32,

    /// Variation in round-trip time, in microseconds.
    pub variation: u32,

    /// Free receiver buffer slots, in packets.
    pub available: u32,
}

/// Three additional words carried in a full ACK.
#[bin(big, no_builder)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rates {
    /// Received packets per second.
    pub packets: u32,

    /// Link capacity estimate in packets per second.
    pub capacity: u32,

    /// Received bytes per second.
    pub bytes: u32,
}

/// Receiver acknowledgment. Only the full layout calls for an ACKACK.
//~ models ietf-sharabayko-srt#3.2.4
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ack {
    /// First unacknowledged packet number alone.
    Light(u32),

    /// Includes receiver buffer space and timing.
    Small(Measurements),

    /// Includes the link estimates as well.
    Full {
        /// Packet progress, timing and space.
        measurements: Measurements,

        /// Arrival rates and capacity.
        rates: Rates,
    },
}

impl Ack {
    /// Read the control information field of an ACK.
    ///
    /// # Errors
    /// [`Error::AckSize`] unless the payload holds one, four or seven words.
    /// The enclosing [`crate::Packet`] retains the payload of other layouts.
    pub fn decode(payload: &[u8]) -> Result<Self, Error> {
        let size = Error::AckSize(payload.len());
        if let Ok(word) = payload.try_into() {
            return Ok(Self::Light(u32::from_be_bytes(word)));
        }
        let (head, rest) = payload.split_at_checked(16).ok_or(size)?;
        let measurements = Measurements::decode_exact(head).map_err(|_| size)?;
        if rest.is_empty() {
            return Ok(Self::Small(measurements));
        }
        let rates = Rates::decode_exact(rest).map_err(|_| size)?;
        Ok(Self::Full {
            measurements,
            rates,
        })
    }

    /// The acknowledgment covers packets strictly before this number.
    #[must_use]
    pub const fn next_sequence(self) -> u32 {
        match self {
            Self::Light(next) => next,
            Self::Small(m)
            | Self::Full {
                measurements: m, ..
            } => m.next,
        }
    }
}

/// One word in a compressed sequence list.
#[bitfield(u32, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
struct Entry {
    /// This word starts a two-word range.
    range: bool,

    /// First, last or individual packet sequence number.
    number: u31,
}

/// One entry in a negative acknowledgment. A range is kept compressed
/// even if it spans most of the sequence space.
//~ models ietf-sharabayko-srt#3.2.5
//~ models ietf-sharabayko-srt#A
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loss {
    /// One packet.
    Single(u32),

    /// Both endpoints are inclusive.
    Range {
        /// First packet requested.
        first: u32,

        /// Final packet requested.
        last: u32,
    },
}

impl Loss {
    /// Iterate over the payload of a NAK in wire order without allocating.
    /// A short word, missing endpoint or nested range marker yields one
    /// [`Error::LossList`] and ends the iterator. An empty slice has no entries.
    /// Validate the entire list against the send window before retransmitting.
    pub fn read(mut bytes: &[u8]) -> impl Iterator<Item = Result<Self, Error>> + Clone + '_ {
        core::iter::from_fn(move || {
            if bytes.is_empty() {
                return None;
            }
            let result = Self::take(&mut bytes);
            if result.is_err() {
                bytes = &[];
            }
            Some(result)
        })
    }

    fn take(bytes: &mut &[u8]) -> Result<Self, Error> {
        let (word, rest) = bytes.split_first_chunk().ok_or(Error::LossList)?;
        let begin = Entry::from_bytes(*word);
        let first = begin.number().value();
        if !begin.range() {
            *bytes = rest;
            return Ok(Self::Single(first));
        }
        let (word, rest) = rest.split_first_chunk().ok_or(Error::LossList)?;
        let end = Entry::from_bytes(*word);
        if end.range() {
            return Err(Error::LossList);
        }
        *bytes = rest;
        Ok(Self::Range {
            first,
            last: end.number().value(),
        })
    }
}
