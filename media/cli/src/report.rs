//! What `rmedia inspect --json` prints. The README says what each field means.
//!
//! These types are apart from those of `media` so that a change there does not change the output unseen.

use std::borrow::Cow;
use std::fmt::Write;
use std::path::Path;

use media::media_mpegts::ProgramMap;
use media::media_picture::Turn;
use media::media_types::{Clock, Packing, Span};
use media::{
    Coverage, Fault, Format, FrameRate, Length, Moment, Note, Plain, Setup, Source, Still, Stored,
    Track,
};
use serde::Serialize;

/// A file.
#[derive(Serialize)]
pub(crate) struct Report<'a> {
    /// With U+FFFD for what is not Unicode, which JSON can't hold.
    path: Option<Cow<'a, str>>,

    format: String,

    /// `None` for containers that have no fragments.
    fragmented: Option<bool>,

    /// Present only for an MPEG transport stream.
    #[serde(skip_serializing_if = "Option::is_none")]
    transport: Option<TransportReport>,

    size: u64,
    length: Option<Lasting>,
    tracks: Vec<TrackReport<'a>>,
    images: Vec<ImageReport>,
    coverage: Reach,
    notes: Vec<Remark<'a>>,
}

impl<'a> Report<'a> {
    pub(crate) fn new(source: &'a Source) -> Self {
        let format = source.format();
        Self {
            path: source.path().map(Path::to_string_lossy),
            format: format.to_string(),
            fragmented: match format {
                Format::Mp4 { fragmented } | Format::QuickTime { fragmented } => Some(fragmented),
                _ => None,
            },
            transport: TransportReport::new(source.stored()),
            size: source.size(),
            length: source.length().map(Lasting::new),
            tracks: source.tracks().iter().map(TrackReport::new).collect(),
            images: source.images().iter().map(ImageReport::new).collect(),
            coverage: Reach::new(source),
            notes: source.notes().iter().map(Remark::new).collect(),
        }
    }

    /// JSON that is safe to show in a terminal, whatever the file holds.
    pub(crate) fn to_json(&self) -> serde_json::Result<String> {
        Ok(terminal_safe(serde_json::to_string_pretty(self)?))
    }

    /// The destination is already absolute in the request. Never save the
    /// differently spelled name from a relative invocation.
    pub(crate) fn planned(source: &'a Source) -> Self {
        Self {
            path: None,
            ..Self::new(source)
        }
    }
}

/// Escape terminal control characters even in JSON strings from paths and metadata.
pub(crate) fn terminal_safe(json: String) -> String {
    let escape = |character| character != '\n' && Plain::escapes(character);
    if !json.chars().any(escape) {
        return json;
    }
    let mut safe = String::with_capacity(json.len());
    for character in json.chars() {
        // Line breaks are never part of a text, where they are escaped already. All that is escaped here
        // has at most 16 bits, as JSON needs it.
        if escape(character) {
            write!(safe, "\\u{:04x}", u32::from(character)).expect("text takes any text");
        } else {
            safe.push(character);
        }
    }
    safe
}

/// The first program directory in an MPEG transport stream.
#[derive(Serialize)]
struct TransportReport {
    /// Identity and version of the current program association table.
    transport_stream_id: u16,

    version: u8,

    /// Network information is outside the program list.
    network_pid: Option<u16>,

    /// Program association table order, including programs whose maps are missing.
    programs: Vec<Program>,
}

/// A program announced in the directory.
#[derive(Serialize)]
struct Program {
    /// Program number, independent of track indices.
    number: u16,

    /// Packet identifier of the program map.
    map_pid: u16,

    /// Map version, or absent if the map was never received.
    version: Option<u8>,

    /// None for a program with no clock or no map.
    pcr_pid: Option<u16>,

    /// A present map can list zero streams.
    streams: Option<Vec<Element>>,
}

/// One entry of a program map. A shared PID refers to the same track in each program.
#[derive(Serialize)]
struct Element {
    /// Packet identifier of the elementary stream.
    pid: u16,

    /// Stored eight-bit stream type, including private values.
    stream_type: u8,

    /// Index in the top-level list of tracks.
    track: u32,
}

impl TransportReport {
    fn new(stored: &Stored) -> Option<Self> {
        let Stored::MpegTs(ts) = stored else {
            return None;
        };
        let directory = ts.associations().first()?;
        let programs = ts
            .entries()
            .map(|entry| {
                let map = ts.map(entry.number);
                Program {
                    number: entry.number,
                    map_pid: entry.pid,
                    version: map.map(ProgramMap::version),
                    pcr_pid: map.and_then(ProgramMap::pcr_pid),
                    streams: map.map(|map| {
                        map.streams()
                            .map(|stream| Element {
                                pid: stream.pid,
                                stream_type: stream.stream_type,
                                track: ts
                                    .track_index(stream.pid)
                                    .expect("one track per elementary PID"),
                            })
                            .collect()
                    }),
                }
            })
            .collect();
        Some(Self {
            transport_stream_id: directory.transport_stream_id(),
            version: directory.version(),
            network_pid: ts.network_pid(),
            programs,
        })
    }
}

/// A point in time or a length, exactly and for convenience.
#[derive(Serialize)]
struct Time {
    seconds: f64,
    ticks: i128,
    ticks_per_second: u32,
}

impl Time {
    #[expect(clippy::cast_precision_loss, reason = "the ticks are exact")]
    fn new(ticks: i128, clock: Clock) -> Self {
        let ticks_per_second = clock.ticks_per_second();
        Self {
            seconds: ticks as f64 / f64::from(ticks_per_second),
            ticks,
            ticks_per_second,
        }
    }

    fn of_moment(moment: Moment) -> Self {
        Self::new(moment.ticks.into(), moment.clock)
    }

    fn of_span(span: Span) -> Self {
        Self::new(span.ticks.into(), span.clock)
    }
}

/// How long something plays.
#[derive(Serialize)]
struct Lasting {
    #[serde(flatten)]
    time: Time,

    /// Whether the file only says so.
    declared: bool,
}

impl Lasting {
    fn new(length: Length) -> Self {
        Self {
            time: Time::of_span(length.span()),
            declared: matches!(length, Length::Declared(_)),
        }
    }
}

/// How fast pictures follow each other: so many in so long.
#[derive(Serialize)]
struct Rate {
    per_second: Option<f64>,
    frames: u64,
    over: Time,
    declared: bool,
    varies: bool,
}

impl Rate {
    fn new(rate: FrameRate) -> Option<Self> {
        let (frames, over) = match rate {
            FrameRate::Declared(frame) | FrameRate::Constant(frame) => (1, frame),
            FrameRate::Varying { frames, over } => (frames, over),
            _ => return None,
        };
        Some(Self {
            per_second: rate.per_second(),
            frames,
            over: Time::of_span(over),
            declared: matches!(rate, FrameRate::Declared(_)),
            varies: matches!(rate, FrameRate::Varying { .. }),
        })
    }
}

/// A track.
#[derive(Serialize)]
pub(crate) struct TrackReport<'a> {
    index: u32,
    kind: String,
    language: Option<&'a str>,
    name: Option<&'a str>,
    start: Option<Time>,
    length: Option<Lasting>,
    frame_rate: Option<Rate>,
    setups: Vec<SetupReport<'a>>,
}

impl<'a> TrackReport<'a> {
    pub(crate) fn new(track: &'a Track) -> Self {
        Self {
            index: track.index,
            kind: track.kind.to_string(),
            language: track.language.as_deref(),
            name: track.name.as_deref(),
            start: track.start.map(Time::of_moment),
            length: track.length.map(Lasting::new),
            frame_rate: track.frame_rate.and_then(Rate::new),
            setups: track.setups.iter().map(SetupReport::new).collect(),
        }
    }
}

/// One way that a track is coded.
#[derive(Serialize)]
struct SetupReport<'a> {
    codec: String,
    stored_name: &'a str,
    codec_string: Option<&'a str>,
    packing: &'static str,
    external: bool,
    width: Option<u32>,
    height: Option<u32>,
    alpha_mode: Option<u64>,
    sample_rate: Option<f64>,
    channels: Option<u32>,
    bits: Option<u32>,
}

impl<'a> SetupReport<'a> {
    fn new(setup: &'a Setup) -> Self {
        let (picture, sound) = (setup.picture, setup.sound);
        Self {
            codec: setup.codec.to_string(),
            stored_name: &setup.stored_name,
            codec_string: setup.codec_string.as_deref(),
            packing: match setup.packing {
                Packing::Whole => "none",
                Packing::Stripped(_) => "stripped",
                Packing::Zlib => "zlib",
                Packing::Encrypted => "encrypted",
                Packing::Unknown => "unknown",
            },
            external: setup.external,
            width: picture.map(|picture| picture.width),
            height: picture.map(|picture| picture.height),
            alpha_mode: picture.and_then(|picture| picture.alpha_mode),
            sample_rate: sound.and_then(|sound| sound.rate),
            channels: sound.map(|sound| sound.channels),
            bits: sound.and_then(|sound| sound.bits),
        }
    }
}

/// An image.
#[derive(Serialize)]
struct ImageReport {
    codec: String,
    width: u32,
    height: u32,
    bits: u8,
    mirrored: bool,

    /// In degrees, clockwise.
    turned: u16,

    transparency: bool,
}

impl ImageReport {
    fn new(image: &Still) -> Self {
        Self {
            codec: image.codec.to_string(),
            width: image.width,
            height: image.height,
            bits: image.bits,
            mirrored: image.is_mirrored,
            turned: match image.turn {
                Turn::None => 0,
                Turn::Quarter => 90,
                Turn::Half => 180,
                Turn::ThreeQuarters => 270,
            },
            transparency: image.has_alpha,
        }
    }
}

/// How much of the file was read.
#[derive(Serialize)]
#[serde(tag = "read", rename_all = "snake_case")]
enum Reach {
    Whole,

    /// Offset after the last transport packet inspected.
    Prefix {
        at: u64,
    },

    UpToFrames {
        at: u64,
    },

    Stopped {
        #[serde(flatten)]
        fault: Damage,
    },

    /// Something newer than this program knows of.
    Other,
}

impl Reach {
    fn new(source: &Source) -> Self {
        match source.coverage() {
            Coverage::Whole => Self::Whole,
            Coverage::UpTo { at } if source.format() == Format::MpegTs => Self::Prefix { at: *at },
            Coverage::UpTo { at } => Self::UpToFrames { at: *at },
            Coverage::Stopped(fault) => Self::Stopped {
                fault: Damage::new(fault),
            },
            _ => Self::Other,
        }
    }
}

/// What is wrong, and where.
#[derive(Serialize)]
struct Damage {
    at: Option<u64>,
    reason: String,
}

impl Damage {
    fn new(fault: &Fault) -> Self {
        Self {
            at: match fault {
                Fault::Mp4(error) => Some(error.at),
                Fault::Matroska(error) => Some(error.at),
                Fault::Flac { at, .. } | Fault::MpegTs { at, .. } | Fault::Ogg { at, .. } => {
                    Some(*at)
                }
                Fault::Wav(error) => Some(error.at),
                _ => None,
            },
            reason: fault.to_string(),
        }
    }
}

/// Something worth knowing about the file.
#[derive(Serialize)]
#[serde(tag = "note", rename_all = "snake_case")]
enum Remark<'a> {
    Damaged {
        #[serde(flatten)]
        fault: Damage,
    },

    CutShort {
        missing: u64,
    },

    NotRead {
        name: &'a str,
        at: u64,
        count: u64,
    },

    MissingProgramMaps {
        searched: u64,
        count: u64,
    },

    MoreFiles,

    NoEnd {
        track: u32,
    },

    Animation,

    Trailing {
        at: u64,
    },

    More {
        count: u64,
    },

    /// Something newer than this program knows of.
    Other {
        text: String,
    },
}

impl<'a> Remark<'a> {
    fn new(note: &'a Note) -> Self {
        match note {
            Note::Damaged(fault) => Self::Damaged {
                fault: Damage::new(fault),
            },
            Note::CutShort { missing } => Self::CutShort { missing: *missing },
            Note::NotRead { name, at, count } => Self::NotRead {
                name,
                at: *at,
                count: *count,
            },
            Note::MissingProgramMaps { searched, count } => Self::MissingProgramMaps {
                searched: *searched,
                count: *count,
            },
            Note::MoreFiles => Self::MoreFiles,
            Note::NoEnd { track } => Self::NoEnd { track: *track },
            Note::Animation => Self::Animation,
            Note::Trailing { at } => Self::Trailing { at: *at },
            Note::More { count } => Self::More { count: *count },
            note => Self::Other {
                text: format!("{note:?}"),
            },
        }
    }
}
