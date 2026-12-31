//! Reading Matroska and `WebM` files.

use media_matroska::{
    Error, ErrorKind as Wrong, Event, Header, Id, Info, Language, Reader, Segment, Step,
    Track as MatroskaTrack,
};
use media_types::{Clock, Span};

use crate::codec_string::CodecString;
use crate::input::Input;
use crate::note::Notes;
use crate::{
    Codec, Coverage, ErrorKind, Fault, Format, FrameRate, Kind, Length, Note, Picture, Setup,
    Sound, Track,
};

/// A Matroska or `WebM` file as it is stored, up to its first frame.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Matroska {
    /// What kind of file it is.
    pub header: Header,

    /// Where its contents are.
    pub segment: Segment,

    /// Facts about all of it, such as its title.
    pub info: Info,

    /// Its tracks, with their delays and codec setup.
    pub tracks: Vec<MatroskaTrack>,
}

impl Matroska {
    /// Reads everything up to the first frame.
    pub(crate) fn read(
        input: &mut Input<'_>,
        notes: &mut Notes,
    ) -> Result<(Self, Coverage), ErrorKind> {
        let mut reader = Reader::new();
        reader.set_len(input.len);
        let (mut header, mut segment, mut info) = (None, None, None);
        let mut tracks = Vec::new();
        let coverage = loop {
            let event = match reader.read(input.at, &input.bytes) {
                Ok(Step::Need(range)) => {
                    input.fetch(range)?;
                    continue;
                }
                Ok(Step::Event(event)) => event,
                Ok(Step::Done) => break Coverage::Whole,
                Err(fault) if tracks.is_empty() => {
                    return Err(ErrorKind::without_tracks(Some(fault.into()), false, notes));
                }
                Err(fault) => break Coverage::Stopped(fault.into()),
            };
            match event {
                Event::Header(found) => header = Some(found),
                Event::Segment(found) => {
                    let missing = found.end.unwrap_or(0).saturating_sub(input.len);
                    if missing > 0 {
                        notes.push(Note::CutShort { missing });
                    }
                    segment = Some(found);
                }
                Event::Info(found) => info = Some(found),
                Event::Track(track) => tracks.push(*track),
                Event::Block(block) => {
                    break Coverage::UpTo {
                        at: block.element.at,
                    };
                }
                Event::Element(element) => notes.element(&element),
                Event::Damaged(fault) => notes.damaged(fault.into()),
                Event::Trailing(at) => notes.push(Note::Trailing { at }),
                _ => {}
            }
        };
        if tracks.is_empty() {
            return Err(ErrorKind::without_tracks(None, true, notes));
        }
        let missing = |id| {
            Fault::from(Error {
                at: 0,
                kind: Wrong::Missing(id),
            })
        };
        let stored = Self {
            header: header.ok_or_else(|| missing(Id::EBML))?,
            segment: segment.ok_or_else(|| missing(Id::SEGMENT))?,
            info: info.ok_or_else(|| missing(Id::INFO))?,
            tracks,
        };
        Ok((stored, coverage))
    }

    pub(crate) fn format(&self) -> Format {
        if self.header.doc_type == "webm" {
            Format::WebM
        } else {
            Format::Matroska
        }
    }

    pub(crate) fn describe(&self) -> Vec<Track> {
        self.tracks.iter().map(Track::of_matroska).collect()
    }

    /// How long the file says it is.
    pub(crate) fn length(&self) -> Option<Length> {
        let nanoseconds = self.info.duration? * f64::from(self.info.timestamp_scale);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "it is above zero, and one too large becomes the largest"
        )]
        let ticks = nanoseconds.round() as u64;
        Some(Length::Declared(Span::new(ticks, Clock::NANOSECONDS)))
    }
}

impl Track {
    fn of_matroska(track: &MatroskaTrack) -> Self {
        let kind = Kind::of_matroska(track.kind);
        let language = match &track.language {
            Language::Undeclared => None,
            language => Some(language.as_str()).filter(|&code| code != "und"),
        };
        let frame = track.timing.frame.filter(|_| kind == Kind::Video);
        let frame = frame.map(|ticks| Span::new(ticks, track.timing.clock));
        Self {
            index: track.index,
            kind,
            setups: vec![Setup::of_matroska(track)],
            language: language.map(Into::into),
            name: track.name.clone(),
            start: None,
            length: None,
            frame_rate: frame.map(FrameRate::Declared),
        }
    }
}

impl Setup {
    fn of_matroska(track: &MatroskaTrack) -> Self {
        let codec = Codec::of_matroska(&track.codec);
        Self {
            codec,
            stored_name: track.codec.clone(),
            codec_string: CodecString::of_matroska(track),
            packing: track.timing.packing.clone(),
            external: false,
            picture: track.video.map(|video| Picture {
                width: video.width,
                height: video.height,
                alpha_mode: Some(video.alpha_mode),
            }),
            sound: track.audio.map(|audio| Sound {
                rate: Some(audio.output_rate),
                channels: audio.channels,
                bits: audio.bit_depth.filter(|_| codec == Codec::Pcm),
            }),
        }
    }
}
