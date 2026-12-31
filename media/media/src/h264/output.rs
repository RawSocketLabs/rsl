//! New container headers and the positions of the encoded samples.

use std::num::NonZeroU32;
use std::time::Duration;

use media_isobmff::{self as mp4, Code};
use media_matroska as mkv;
use media_picture::Format;
use media_types::{Clock, Packet, Payload};

use super::timeline::Slot;
use crate::output::Output;
use crate::{Container, ErrorKind, Refusal, Track};

/// Container tables. Payload ranges refer to the temporary file.
pub(super) enum Index {
    /// Conventional or fragmented MP4.
    Mp4 {
        /// Accumulates timings and sample locations.
        index: Box<mp4::Index>,

        /// Time of the first sample of the current fragment.
        start: i64,

        /// Minimum fragment length in track ticks, rounded up.
        span: Option<u128>,
    },

    /// Blocks with explicit durations.
    Matroska(Box<mkv::Index>),
}

impl Index {
    pub(super) fn new(
        to: Container,
        track: &Track,
        clock: Clock,
        format: Format,
        setup: &[u8],
    ) -> Result<Self, ErrorKind> {
        let refused = |r: Refusal| ErrorKind::refused(Some(track.index), r);
        let (width, height) = (format.width, format.height);
        match to {
            Container::Mp4 { fragments } => {
                let w = u16::try_from(width).map_err(|_| refused(Refusal::VideoDisplay))?;
                let h = u16::try_from(height).map_err(|_| refused(Refusal::VideoDisplay))?;
                let avc = Code(*b"avc1");
                let mut entry = mp4::NewEntry::picture(avc, w, h);
                entry.push(Code::AVCC, setup);
                let mut new = mp4::NewTrack::new(NonZeroU32::MIN, clock, entry);
                new.name = track.name.clone().unwrap_or_default();
                if let Some(lang) = track
                    .language
                    .as_ref()
                    .filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_lowercase()))
                {
                    new.language = mp4::Language::Iso639(lang.clone());
                }
                let tracks = vec![mp4::TrackPreface::new(&new).map_err(|e| refused(e.into()))?];
                let preface = mp4::Preface::new(
                    Code::ISOM,
                    &[Code::ISOM, Code(*b"iso2"), avc, Code(*b"mp41")],
                );
                let index = if fragments.is_some() {
                    mp4::Index::fragmented(preface, tracks)
                } else {
                    mp4::Index::new(preface, tracks)
                };
                let index = index.map_err(|e| refused(e.into()))?;
                let ticks = |span: Duration| {
                    (span.as_nanos() * u128::from(clock.ticks_per_second())).div_ceil(1_000_000_000)
                };
                Ok(Self::Mp4 {
                    index: Box::new(index),
                    start: 0,
                    span: fragments.map(ticks),
                })
            }
            Container::Matroska => {
                let mut new = mkv::NewTrack::new(1, mkv::Kind::Video, "V_MPEG4/ISO/AVC");
                new.setup = Some(setup.to_vec());
                new.video = Some(mkv::Video::new(width, height));
                new.name.clone_from(&track.name);
                if let Some(lang) = &track.language {
                    new.language = mkv::Language::Matroska(lang.clone());
                }
                let entry = mkv::Entry::new(&new).map_err(|e| refused(e.into()))?;
                let preface = mkv::Preface::new(
                    mkv::DocType::Matroska,
                    concat!(env!("CARGO_PKG_NAME"), " ", env!("CARGO_PKG_VERSION")),
                );
                let index = mkv::Index::new(preface, vec![entry]).map_err(|e| refused(e.into()))?;
                Ok(Self::Matroska(Box::new(index)))
            }
            _ => Err(ErrorKind::VideoContainer),
        }
    }

    pub(super) fn add(&mut self, slot: Slot, key: bool, payload: Payload) -> Result<(), ErrorKind> {
        let mut packet = Packet::new(0, payload);
        packet.key = key;
        match self {
            Self::Mp4 { index, start, span } => {
                if key
                    && slot.at > *start
                    && span.is_some_and(|n| u128::from(slot.at.abs_diff(*start)) >= n)
                {
                    index.start_fragment();
                    *start = slot.at;
                }
                packet.pts = Some(slot.at);
                packet.dts = packet.pts;
                packet.duration = Some(slot.duration.into());
                index
                    .add(0, &packet)
                    .map_err(|e| ErrorKind::refused(None, e))
            }
            Self::Matroska(index) => {
                packet.pts = Some(slot.at.checked_mul(1_000_000).ok_or(ErrorKind::TimeRange)?);
                packet.duration = Some(u64::from(slot.duration) * 1_000_000);
                index
                    .add_packet(&packet)
                    .map_err(|e| ErrorKind::refused(None, e))
            }
        }
    }

    pub(super) fn finish(self) -> Result<Output, ErrorKind> {
        match self {
            Self::Mp4 { index, .. } => Ok(index
                .finish()
                .map_err(|e| ErrorKind::refused(None, e))?
                .into()),
            Self::Matroska(index) => Ok(index.finish().into()),
        }
    }
}
