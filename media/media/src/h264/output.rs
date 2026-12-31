//! New container headers and the positions of the encoded samples.

use std::num::NonZeroU32;
use std::time::Duration;

use media_isobmff::{self as mp4, Code};
use media_matroska as mkv;
use media_picture::Format;
use media_types::{Clock, Edit, Packet, Payload};

use super::timeline::Slot;
use crate::exact::Exact;
use crate::output::Output;
use crate::splice::Audio;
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
        delay: Exact,
        format: Format,
        setup: &[u8],
        audio: Option<&mut Audio<'_>>,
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
                let id = audio.as_ref().map_or(NonZeroU32::MIN, |a| a.video_id);
                let mut new = mp4::NewTrack::new(id, clock, entry);
                if delay != Exact::ZERO {
                    new.edits
                        .push(Edit::Empty(delay.span().ok_or(ErrorKind::TimeRange)?));
                    new.edits.push(Edit::Play {
                        start: 0,
                        length: None,
                    });
                }
                new.name = track.name.clone().unwrap_or_default();
                if let Some(lang) = track
                    .language
                    .as_ref()
                    .filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_lowercase()))
                {
                    new.language = mp4::Language::Iso639(lang.clone());
                }
                let mut tracks = vec![mp4::TrackPreface::new(&new).map_err(|e| refused(e.into()))?];
                if let Some(audio) = audio {
                    audio.add_headers(&mut tracks);
                }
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

    /// False means the current picture would start a fragment but is
    /// dependent. The caller must retry this picture as an IDR.
    pub(super) fn add(
        &mut self,
        slot: Slot,
        key: bool,
        payload: Payload,
    ) -> Result<bool, ErrorKind> {
        let mut packet = Packet::new(0, payload);
        packet.key = key;
        match self {
            Self::Mp4 { index, start, span } => {
                if let Some(minimum) = *span {
                    let elapsed = u128::from(slot.at.abs_diff(*start));
                    if key && slot.at > *start && elapsed >= minimum {
                        index.start_fragment();
                        *start = slot.at;
                    } else if index
                        .needs_fragment(0, &packet)
                        .map_err(|e| ErrorKind::refused(None, e))?
                    {
                        if elapsed < minimum {
                            return Err(ErrorKind::refused(None, Refusal::FragmentLength));
                        }
                        return Ok(false);
                    }
                }
                packet.pts = Some(slot.at);
                packet.dts = packet.pts;
                packet.duration = Some(slot.duration.into());
                index
                    .add(0, &packet)
                    .map_err(|e| ErrorKind::refused(None, e))?;
            }
            Self::Matroska(index) => {
                let pts = slot.at.checked_mul(1_000_000).ok_or(ErrorKind::TimeRange)?;
                let duration = u64::from(slot.duration) * 1_000_000;
                let end = pts
                    .checked_add_unsigned(duration)
                    .ok_or(ErrorKind::TimeRange)?;
                packet.pts = Some(pts);
                packet.duration = Some(duration);
                index
                    .add_packet(&packet)
                    .map_err(|e| ErrorKind::refused(None, e))?;

                // Segment Duration includes the wait before the first picture.
                index.lasts(u64::try_from(end).map_err(|_| ErrorKind::TimeRange)?);
            }
        }
        Ok(true)
    }

    pub(super) fn finish(
        self,
        audio: Option<&mut Audio<'_>>,
        tracks: &mut Vec<u32>,
        hidden: &mut Vec<crate::Hidden>,
    ) -> Result<Output, ErrorKind> {
        match self {
            Self::Mp4 { index, .. } => {
                let written = index.finish().map_err(|e| ErrorKind::refused(None, e))?;
                if let Some(audio) = audio {
                    audio.report(&written, tracks, hidden)?;
                }
                Ok(written.into())
            }
            Self::Matroska(index) => Ok(index.finish().into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_requires_a_keyframe_and_respects_the_minimum_length() {
        let source = crate::spool(&include_bytes!("../../tests/clips/talk.mp4")[..]).unwrap();
        let format = Format::new(160, 90, media_picture::Layout::Yuv420, 8);
        let encoder = media_h264::Encoder::new(format, (30, 1), 26).unwrap();
        let make = |seconds| {
            let to = Container::Mp4 {
                fragments: Some(Duration::from_secs(seconds)),
            };
            Index::new(
                to,
                &source.tracks()[0],
                Clock::per_second(30),
                Exact::ZERO,
                format,
                encoder.setup(),
                None,
            )
            .unwrap()
        };

        // Represent a full fragment with a single range, without allocating its bytes.
        let first = Slot {
            packet: 0,
            at: 0,
            duration: 30,
        };
        let second = Slot {
            packet: 1,
            at: 30,
            duration: 1,
        };
        let full = || Payload::contiguous(0, 1 << 30).unwrap();
        let sample = || Payload::contiguous(1 << 30, 10).unwrap();
        let mut allowed = make(1);
        assert!(allowed.add(first, true, full()).unwrap());
        assert!(!allowed.add(second, false, sample()).unwrap());
        assert!(allowed.add(second, true, sample()).unwrap());
        let Index::Mp4 { index, .. } = allowed else {
            unreachable!()
        };
        assert_eq!(index.finish().unwrap().pieces.len(), 2);

        let mut too_early = make(2);
        assert!(too_early.add(first, true, full()).unwrap());
        for key in [true, false] {
            assert!(matches!(
                too_early.add(second, key, sample()),
                Err(ErrorKind::Refused {
                    reason: Refusal::FragmentLength,
                    ..
                })
            ));
        }
    }
}
