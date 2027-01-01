//! Reading what comes before the frames of a FLAC file.

use std::ops::{BitAnd, BitOr, Shl};

use media_flac::{BlockKind, ChannelMask, ErrorKind as Wrong, MetadataBlock, Setup, StreamInfo};
use media_types::{Clock, Packing, Span};

use crate::input::Input;
use crate::note::Notes;
use crate::{Codec, Coverage, ErrorKind, Fault, Kind, Length, Setup as TrackSetup, Sound, Track};

/// A FLAC file as it is stored, up to its first frame.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Flac {
    /// Offset of its first byte. An ID3 tag can come before it.
    pub at: u64,

    /// What it says about all of its frames.
    pub info: StreamInfo,

    /// Which speakers its channels are for, if a tag says so. If not, it is [`ChannelMask::usual`].
    pub speakers: Option<ChannelMask>,

    /// Offset of the first frame. If something before it is damaged, it can also start later.
    pub frames: u64,
}

impl Flac {
    /// What an ID3 tag starts with. Some programs put one before a FLAC file, where it does not belong.
    const TAG: &[u8] = b"ID3";

    /// The size of the header of such a tag, and of its footer if it has one.
    const TAG_HEADER: u64 = 10;

    /// Whether these first bytes of a file can be those of one.
    pub(crate) fn may_start_with(start: &[u8]) -> bool {
        start.starts_with(&Setup::MARKER) || start.starts_with(Self::TAG)
    }

    /// Where it starts if there is an ID3 tag before it.
    fn after_tag(start: &[u8]) -> Option<u64> {
        let [_, _, _, _version, _revision, flags, size @ ..] = *start.first_chunk::<10>()?;
        // Seven bits each.
        let size = size.iter().try_fold(0_u64, |size, &byte| {
            byte.is_ascii()
                .then(|| size.shl(7_u32).bitor(u64::from(byte)))
        })?;
        let has_footer = flags.bitand(0x10) != 0;
        Some(Self::TAG_HEADER + size + u64::from(has_footer) * Self::TAG_HEADER)
    }

    /// Reads everything up to the first frame, but not what pictures and the like hold.
    pub(crate) fn read(
        input: &mut Input<'_>,
        notes: &mut Notes,
    ) -> Result<(Self, Coverage), ErrorKind> {
        let mut at = 0;
        if input.bytes.starts_with(Self::TAG) {
            at = Self::after_tag(&input.bytes).ok_or(ErrorKind::UnknownFormat)?;
            notes.not_read("ID3".into(), 0);
        }
        let start = at;
        if Self::bytes(input, at)? != Some(Setup::MARKER) {
            return Err(ErrorKind::UnknownFormat);
        }
        at += Setup::MARKER.len() as u64;
        let (mut info, mut speakers, mut comment) = (None, None, None);
        let end = loop {
            let fault = |kind| Fault::Flac { at, kind };
            let Some(header) = Self::bytes(input, at)? else {
                break Some(fault(Wrong::Short));
            };
            let (block, is_last) = match MetadataBlock::read(header, 0) {
                Ok(block) => block,
                Err(kind) => break Some(fault(kind)),
            };
            let content = at + MetadataBlock::HEADER_SIZE as u64;
            let content = content..content + block.size as u64;
            if content.end > input.len {
                break Some(fault(Wrong::Short));
            }
            // The stream info has to be the first block, and the only one of its kind.
            if (block.kind == BlockKind::StreamInfo) == info.is_some() {
                notes.damaged(fault(Wrong::Value("order of the metadata blocks")));
            }
            match block.kind {
                BlockKind::StreamInfo if info.is_none() => {
                    let read = StreamInfo::read(input.get(content.clone())?);
                    info = Some(read.map_err(|kind| ErrorKind::Unreadable(fault(kind)))?);
                }
                BlockKind::Comment if comment.is_none() => {
                    comment = Some(at);
                    let read = ChannelMask::read(input.get(content.clone())?);
                    speakers = read.unwrap_or_else(|kind| {
                        notes.damaged(fault(kind));
                        None
                    });
                }
                _ => {}
            }
            if let Some(name) = Self::name(block.kind) {
                notes.not_read(name, at);
            }
            at = content.end;
            if is_last {
                break None;
            }
        };
        let Some(info) = info else {
            return Err(ErrorKind::without_tracks(end, false, notes));
        };
        if let Some(fault) = end {
            notes.damaged(fault);
        }
        if speakers.is_some_and(|mask| mask.0.count_ones() > info.channels.into()) {
            speakers = None;
            let kind = Wrong::Value("channel mask");
            notes.damaged(Fault::Flac {
                at: comment.unwrap_or(start),
                kind,
            });
        }
        let stored = Self {
            at: start,
            info,
            speakers,
            frames: at,
        };
        Ok((stored, Coverage::UpTo { at }))
    }

    /// The four bytes at `at`, if the file has them.
    fn bytes(input: &mut Input<'_>, at: u64) -> Result<Option<[u8; 4]>, ErrorKind> {
        if at.saturating_add(4) > input.len {
            return Ok(None);
        }
        Ok(input.get(at..at + 4)?.first_chunk().copied())
    }

    /// What to call a block that was not read, unless it only helps to find frames or fills space.
    fn name(kind: BlockKind) -> Option<String> {
        Some(match kind {
            BlockKind::StreamInfo | BlockKind::Padding | BlockKind::SeekTable => return None,
            BlockKind::Application => "Application".into(),
            BlockKind::Comment => "Vorbis comment".into(),
            BlockKind::CueSheet => "Cuesheet".into(),
            BlockKind::Picture => "Picture".into(),
            BlockKind::Reserved(number) => format!("metadata block of type {number}"),
            _ => "metadata block".into(),
        })
    }

    /// The only track, as the start of the file has it.
    pub(crate) fn describe(&self) -> Track {
        Self::track(&self.info)
    }

    /// The only track of a file that says this about its frames.
    pub(crate) fn track(info: &StreamInfo) -> Track {
        let samples = info.samples.filter(|_| info.rate > 0);
        let length = samples.map(|samples| Span::new(samples, Clock::per_second(info.rate)));
        Track {
            index: 0,
            kind: Kind::Audio,
            setups: vec![TrackSetup {
                codec: Codec::Flac,
                stored_name: "fLaC".into(),
                codec_string: Some("fLaC".into()),
                packing: Packing::Whole,
                external: false,
                picture: None,
                sound: Some(Sound {
                    rate: (info.rate > 0).then(|| info.rate.into()),
                    channels: info.channels.into(),
                    bits: Some(info.bits.into()),
                }),
            }],
            language: None,
            name: None,
            start: None,
            length: length.map(Length::Declared),
            frame_rate: None,
        }
    }
}
