//! Why something can't be done with a file.

use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fmt, io};

use media_flac::ErrorKind as FlacFault;
use media_isobmff::{Code, ErrorKind as Mp4Fault};
use media_matroska::{ErrorKind as MatroskaFault, Id};
use media_ogg::ErrorKind as PagesFault;
use media_wav::{Code as Chunk, ErrorKind as WavFault};

use crate::note::Notes;
use crate::show::{Bytes, Plain, Time};
use crate::{Fault, Format, Image, Kind, OggFault};

/// What can't be done with a file, and why.
#[derive(Debug, thiserror::Error)]
#[error("can't {action} {}", Plain(&path.to_string_lossy()))]
#[non_exhaustive]
pub struct Error {
    /// What can't be done.
    pub action: Action,

    /// The file. For [`Action::Store`] it is the folder. What has no path is called `piped input` if it is a source,
    /// and `new file` if not.
    pub path: PathBuf,

    /// What is wrong.
    #[source]
    pub kind: ErrorKind,
}

impl Error {
    pub(crate) fn new(action: Action, path: &Path, kind: impl Into<ErrorKind>) -> Self {
        Self {
            action,
            path: path.into(),
            kind: kind.into(),
        }
    }
}

/// What is done with a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Action {
    /// Finding out what is in it.
    Open,

    /// Keeping a copy of what came through a pipe in this folder.
    Store,

    /// Taking something of it for a new file.
    Copy,

    /// The same, but to store it in another way.
    Convert,

    /// Making a [`Thumbnail`](crate::Thumbnail) of it.
    Picture,

    /// Delivering a prepared stream one datagram at a time.
    Stream,

    /// Making it.
    Write,
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Open => "open",
            Self::Store => "store piped input in",
            Self::Copy => "copy from",
            Self::Convert => "convert",
            Self::Picture => "take a picture from",
            Self::Stream => "stream",
            Self::Write => "write",
        })
    }
}

/// Why something can't be done with a file.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The operating system could not read or write it.
    #[error(transparent)]
    Io(#[from] io::Error),

    /// It is a folder, a pipe or a device. For what comes through a pipe there is [`spool`](crate::spool).
    #[error("it is not a regular file")]
    NotAFile,

    /// It holds nothing, as when a recording failed.
    #[error("it is empty")]
    Empty,

    /// It does not start as any file does that this crate reads.
    #[error(
        "it is not an MP4, QuickTime, Matroska, WebM, MPEG-TS, Ogg, FLAC, WAV, JPEG or PNG file"
    )]
    UnknownFormat,

    /// It is an image as phones and some web pages have them, in the container that MP4 has too.
    #[error("it is an image in HEIF, as HEIC and AVIF files are, and those can't be read yet")]
    Heif,

    /// It is an image with more bytes than are read.
    #[error("an image of {} is too large", Bytes(*bytes))]
    LargeImage {
        /// How many.
        bytes: u64,
    },

    /// It ends before its tracks are listed, or never lists them.
    #[error(
        "the list of its tracks is missing, as in an unfinished recording or download, or one piece of a \
         stream"
    )]
    NoTrackList(#[source] Fault),

    /// Its tracks are too damaged to be used, or it has none. This is the first damage, if any.
    #[error("it has no track that can be read")]
    NoTracks(#[source] Option<Fault>),

    /// It is damaged, or uses something that is not supported, before its tracks are known.
    #[error(transparent)]
    Unreadable(Fault),

    /// Text export requires one supported subtitle track.
    #[error("select one MP4 tx3g, Matroska SubRip (S_TEXT/UTF8) or WebVTT (S_TEXT/WEBVTT) track")]
    SubtitleInput,

    /// Standalone text records cue endpoints in whole milliseconds.
    #[error("use a positive subtitle interval with boundaries in whole milliseconds")]
    SubtitleRange,

    /// Raw elementary output needs an MPEG transport stream and a single audio or video PID.
    #[error("elementary extraction needs an MPEG-TS audio or video track")]
    ElementaryInput,

    /// It has no track with this index.
    #[error("it has no track {0}")]
    NoTrack(u32),

    /// It has no track of this kind.
    #[error("it has no {0} track")]
    NoTrackOf(Kind),

    /// No sound was selected for audio conversion.
    #[error("there is no sound in what was asked for")]
    NoSound,

    /// It has several tracks of sound, or that many were asked for, and the new file can only have one. These are
    /// their indices.
    #[error(
        "it has several tracks of sound, of which the new file can only have one: {}",
        .0.iter().map(u32::to_string).collect::<Vec<_>>().join(", ")
    )]
    SeveralTracks(Vec<u32>),

    /// It has several video tracks, and a picture can only be of one. These are their indices.
    #[error(
        "it has several video tracks, and the picture can only be of one: {}",
        .0.iter().map(u32::to_string).collect::<Vec<_>>().join(", ")
    )]
    SeveralVideos(Vec<u32>),

    /// A time was asked for, or a keyframe, and it is an image.
    #[error("it is an image, so there is no time to choose")]
    NoTimes,

    /// No picture can be made of it.
    #[error("{}", match track {
        Some(track) => format!("no picture can be made of track {track}"),
        None => "no picture can be made of it".into(),
    })]
    NoPicture {
        /// The track. `None` if it is an image.
        track: Option<u32>,

        /// Why.
        #[source]
        reason: Refusal,
    },

    /// That time is after the video track that was chosen.
    #[error("{} end at {}", if *is_damaged { "the pictures that can be read" } else { "its pictures" }, Time(*end))]
    PastEnd {
        /// When it ends.
        end: Duration,

        /// Whether a part of the source is missing or damaged, so that there may have been more.
        is_damaged: bool,
    },

    /// None of the pictures that it shows is a keyframe, and only one of those was asked for.
    #[error("it shows no keyframe")]
    NoKeyframe,

    /// No track is all that was asked for.
    #[error("no track is all that was asked for")]
    NothingSelected,

    /// Its tracks are listed, and none of their frames are there. So it is if a download has just started.
    #[error("none of its frames are there")]
    NoFrames,

    /// Nothing of the tracks that were asked for plays in that time.
    #[error("nothing plays in that time")]
    NothingPlays,

    /// Something may play in that time, but it started before. Sound of a Matroska file is only taken in whole
    /// blocks.
    #[error("nothing starts in that time, and blocks of sound are not taken in part")]
    NothingStarts,

    /// That time is too far off to be counted, or something in the file is.
    #[error("a time is too large")]
    TimeRange,

    /// The start or the end of a cut is where this track plays faster or slower than normal.
    #[error("track {0} plays at another speed where it would be cut")]
    OtherSpeed(u32),

    /// It can't be stored in the new file.
    #[error("{}", match track {
        Some(track) => format!("track {track} can't be stored in the new file"),
        None => "it can't be stored in the new file".into(),
    })]
    Refused {
        /// The track that can't be, if it is only one.
        track: Option<u32>,

        /// Why.
        #[source]
        reason: Refusal,
    },

    /// It is no longer the file that was opened.
    #[error("it was changed after it was opened")]
    Changed,

    /// There is a file of that name already. None is ever replaced.
    #[error("it exists already")]
    Exists,

    /// The name does not say what kind of file it is to be.
    #[error(
        "its name has to end in .mp4, .m4a, .m4b, .m4v, .mov, .mkv, .mka, .mks, .mk3d, .webm, .weba, .ts, .wav, .flac, .opus or .ogg"
    )]
    UnknownName,

    /// The name does not say what kind of picture it is to be.
    #[error("its name has to end in .png, .jpg or .jpeg")]
    UnknownImageName,

    /// There is no such quality for a new picture.
    #[error("the quality of a picture goes from 1 to 100, and this is {0}")]
    Quality(u8),

    /// A quality was asked for, and there is none to choose for this kind of picture.
    #[error("{0} keeps every pixel as it is, and has no quality to choose")]
    NoQuality(Image),

    /// It can't be made from a file of this kind yet.
    #[error("{}", match .0 {
        Format::Mp4 { .. } => "from MP4, .mov can't be made yet",
        Format::QuickTime { .. } => "from QuickTime, only .mov, .mkv and .ts can be made yet",
        Format::Matroska => "from Matroska, .mov and .webm can't be made yet",
        Format::WebM => "from WebM, .mov can't be made yet",
        Format::Flac => "from FLAC, only audio conversion is supported",
        Format::MpegTs => "MPEG-TS supports inspection and elementary stream extraction only",
        Format::Ogg => "from Ogg, use audio conversion to make a new file",
        Format::Wav => "from WAV, only audio conversion is supported",
        Format::Jpeg | Format::Png => "from an image, only .png and .jpg can be made, as a thumbnail",
    })]
    OtherFormat(Format),

    /// The transport writer needs exactly one selected AVC video track.
    #[error("select one H.264 (avc1) video track from MP4 or QuickTime")]
    TransportInput,

    /// Cutting could leave an undecodable start or require hiding extra pictures.
    #[error("H.264 delivery needs the complete video track without a range")]
    TransportRange,

    /// Only a complete, prepared MPEG transport stream has a delivery clock.
    #[error("scheduled transport requires a plan for MPEG-TS output")]
    Mp2tPlan,

    /// Even a single 188-byte transport packet needs a twelve-byte RTP header.
    #[error("RTP needs at least 200 bytes per MP2T datagram, got {0}")]
    Mp2tBudget(u16),

    /// Each scheduled message must fit a complete transport packet.
    #[error("MPEG-TS needs at least 188 payload bytes per message, got {0}")]
    TransportBudget(u16),

    /// The prepared single-program stream lost a usable program clock.
    #[error("invalid MPEG-TS delivery clock at byte {0}")]
    Mp2tClock(u64),

    /// This session needs a dynamic payload type for direct H.264.
    #[error("choose an RTP payload type from 96 through 127 for H.264, got {0}")]
    H264PayloadType(u8),

    /// AAC packet copy needs a complete MPEG-4 audio track.
    #[error("select one complete AAC-LC track from MP4 or MOV without a range")]
    AacRtpInput,

    /// The selected track is disabled for playback.
    #[error("AAC track {0} is disabled in the movie")]
    AacDisabled(u32),

    /// Movie, fragment or track headers contradict the AAC interval.
    #[error("the MP4 movie, fragment or track duration disagrees with the AAC playback interval")]
    AacPresentation,

    /// A separate playback trim indication may suppress additional audio.
    #[error("AAC delivery cannot resolve iTunSMPB or metadata outside the movie")]
    AacGapless,

    /// A sample points outside the contents of a media data box.
    #[error("cannot verify the AAC sample is inside one MP4 media data box")]
    AacMediaData,

    /// The track would copy more data than the media bodies contain.
    #[error("AAC sample sizes add up to more than the MP4 media data")]
    AacPayloadSize,

    /// The setup cannot be signaled by the supported AAC-hbr mapping.
    #[error("AAC delivery needs one mono or stereo AAC-LC configuration at 44100 or 48000 Hz")]
    AacRtpConfig,

    /// The file cannot be represented as one run of complete raw AAC frames.
    #[error(
        "AAC delivery needs continuous 1024-sample frames and one sample-aligned playback interval"
    )]
    AacRtpTiming,

    /// The session needs a dynamic payload type for MPEG4-GENERIC.
    #[error("choose an RTP payload type from 96 through 127 for AAC, got {0}")]
    AacPayloadType(u8),

    /// The largest AAC frame must fit a single RTP packet.
    #[error("AAC needs at least {needed} bytes per RTP datagram, got {available}")]
    AacBudget {
        /// Largest packet including both headers.
        needed: u16,

        /// Maximum bytes the caller can send.
        available: u16,
    },

    /// RTP cannot convey a file's edits or the shortened last sample duration.
    #[error(
        "RTP would expose {before} leading and {after} trailing samples per channel hidden by MP4"
    )]
    AacTrimmed {
        /// Encoded samples before the playback interval.
        before: u64,

        /// Encoded samples after the playback interval.
        after: u64,
    },

    /// Opus packet copy needs one complete Ogg Opus track.
    #[error("select one complete Ogg Opus track without a range")]
    OpusRtpInput,

    /// The mandatory comment packet has invalid lengths or text, or exceeds the reader's limit.
    #[error("the OpusTags header is malformed or exceeds 120 MiB")]
    OpusTags,

    /// Neither a channel mapping table nor playback gain can travel with this payload.
    #[error("Opus RTP needs mapping family 0, zero output gain and no stereo-to-mono downmix")]
    OpusRtpMapping,

    /// Export requires an intact logical stream and an exact count of encoded samples.
    #[error("Opus RTP needs a complete Ogg stream with continuous sample positions")]
    OpusRtpTiming,

    /// A packet, counting from zero, cannot be sent intact as audio.
    #[error("Opus packet {0} is malformed, has missing frames or exceeds 61440 bytes")]
    OpusRtpPacket(u64),

    /// The requested payload type is outside the dynamic range.
    #[error("choose an RTP payload type from 96 through 127 for Opus, got {0}")]
    OpusPayloadType(u8),

    /// One whole Opus packet plus the RTP header must fit each datagram.
    #[error("Opus needs at least {needed} bytes per RTP datagram, got {available}")]
    OpusBudget {
        /// Minimum bytes for the largest packet, including the RTP header.
        needed: u16,

        /// Maximum bytes the caller can send.
        available: u16,
    },

    /// RTP has no field for the samples the Ogg file suppresses.
    #[error(
        "RTP would expose {before} leading and {after} trailing samples per channel hidden by Ogg"
    )]
    OpusTrimmed {
        /// Leading samples skipped by the identification header.
        before: u16,

        /// Trailing samples discarded at the final granule position.
        after: u64,
    },

    /// An RTP packet could not be assembled.
    #[error(transparent)]
    Rtp(#[from] rtp::Error),

    /// WAV, FLAC and Ogg Opus output require conversion. See
    /// [`Source::convert`](crate::Source::convert).
    #[error("use conversion for WAV, FLAC or Ogg Opus output")]
    NeedsConversion,

    /// Interleaving compressed audio with a newly encoded track needs MP4 edits.
    #[error("copying sound with new video needs an MP4 file without fragments")]
    AudioContainer,

    /// Timed text passthrough uses the original MP4 sample descriptions.
    #[error(
        "copying subtitles with new video needs an MP4 source and an MP4 destination without fragments"
    )]
    SubtitleCopyContainer,

    /// An H.264 video needs an MP4 or Matroska destination.
    #[error("H.264 video needs MP4 or Matroska output")]
    VideoContainer,

    /// AV1 video can also go into `WebM`.
    #[error("AV1 video needs MP4, Matroska or WebM output")]
    Av1Container,

    /// This track is neither primary video nor audio.
    #[error(
        "track {0} cannot be packaged for HLS here, select only primary video and audio tracks"
    )]
    HlsTrack(u32),

    /// A single media playlist has one video timeline.
    #[error(
        "HLS here needs one video track at most, choose among tracks {}",
        .0.iter().map(u32::to_string).collect::<Vec<_>>().join(", ")
    )]
    HlsVideos(Vec<u32>),

    /// The source cannot supply a single DASH Period with these tracks.
    #[error(
        "for DASH select one complete H.264 (avc1) video track, one AAC-LC audio track or both from MP4"
    )]
    DashInput,

    /// The sound would need a separate edit, a partial frame or a decoder.
    #[error(
        "DASH needs independent AAC frames with at most 1024 priming samples and less than one frame of end padding"
    )]
    DashAudio,

    /// Audio and video need a common playback start on their original clocks.
    #[error(
        "DASH needs audio and video that start together, select one track to package it separately"
    )]
    DashStart,

    /// The fragment layout cannot be described in a DASH manifest.
    #[error(transparent)]
    Manifest(#[from] dash::Error),

    /// The segment layout cannot be stated in the media playlist.
    #[error(transparent)]
    Playlist(#[from] hls::Error),

    /// The operating system could not supply an Ogg stream serial number.
    #[error("could not choose a random Ogg stream serial number")]
    OggSerial,

    /// It can't be converted into that kind of file yet.
    #[error("for audio conversion choose .wav, .flac, .opus or .ogg")]
    OtherConversion,
}

/// Why a track can't be used for a new file.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// MP4 or `QuickTime`.
    #[error(transparent)]
    Mp4(#[from] media_isobmff::WriteError),

    /// Matroska or `WebM`.
    #[error(transparent)]
    Matroska(#[from] media_matroska::WriteError),

    /// Subtitle export would lose or misrepresent a cue.
    #[error("byte {at}: {kind}")]
    Subtitle {
        /// Offset of the track entry, block or damaged element.
        at: u64,

        /// Why a text file cannot preserve it.
        kind: crate::SubtitleFault,
    },

    /// The elementary stream could not be followed without loss.
    #[error("byte {at}: {kind}")]
    MpegTs {
        /// Offset of the transport packet or end of input.
        at: u64,

        /// Why the stream could not be copied.
        kind: crate::MpegTsFault,
    },

    /// This codec can't be moved to another kind of file yet. The name that the source has for it is in
    /// parentheses.
    #[error("{0} can't be moved to another kind of file yet")]
    Codec(String),

    /// The AV1 encoder cannot represent these pictures.
    #[error(transparent)]
    Av1Encode(#[from] media_av1::EncodeError),

    /// The H.264 encoder cannot represent these pictures.
    #[error(transparent)]
    H264Encode(#[from] media_h264::EncodeError),

    /// Switching descriptions would require a fresh decoder and possibly a new output setup.
    #[error("the video needs one sample description throughout the track")]
    VideoSetups,

    /// The requested bound cannot hold a single output column or H.264 column pair.
    #[error("video width must allow at least 2 pixels for H.264 or 1 for AV1")]
    VideoWidth,

    /// The source needs tone mapping for 8-bit output.
    #[error("video conversion needs standard dynamic range video")]
    VideoHdr,

    /// The input needs a display transform before it can be encoded.
    #[error(
        "the output needs upright, progressive, flat, monoscopic pictures with square pixels and no extra cropping or transparency"
    )]
    VideoDisplay,

    /// The program clock or the access unit layout is unsupported.
    #[error(transparent)]
    TransportMux(#[from] media_mpegts::MuxError),

    /// A discontinuity or a rounding would change the stream's timing.
    #[error("H.264 delivery needs continuous frames and timestamps that fit 90 kHz exactly")]
    TransportTiming,

    /// The original container would have to override the AVC picture description.
    #[error(
        "H.264 delivery cannot preserve this file's picture size, placement, aspect ratio or color overrides"
    )]
    TransportDisplay,

    /// The track does not store one supported picture per sample.
    #[error("H.264 delivery needs one progressive picture per sample with fixed parameter sets")]
    TransportPicture,

    /// MP4 samples must cover the segment timeline once in both orders.
    #[error("DASH needs one constant frame duration with no gaps, cuts or overlapping pictures")]
    DashTiming,

    /// A segment must begin with a real IDR that also comes first in display order.
    #[error("DASH needs an IDR picture at each sync sample and no leading pictures in a segment")]
    DashAccess,

    /// Missing, overlapping or damaged packets cannot be copied in sync.
    #[error("the sound cannot be copied with its original timing")]
    AudioTiming,

    /// The subtitle sample format has no passthrough route here.
    #[error("copying subtitles with new video supports only MP4 timed text (tx3g)")]
    SubtitleCopy,

    /// A timed text sample entry lacks a resolved local data reference.
    #[error("the subtitles do not have a valid self-contained data reference")]
    SubtitleReference,

    /// Missing, overlapping or damaged timed text packets cannot be copied in sync.
    #[error("the subtitles cannot be copied with their original timing")]
    SubtitleTiming,

    /// The video has per-block data that could change the decoded picture.
    #[error("video conversion cannot preserve Matroska block additions")]
    VideoAdditions,

    /// An interval, delay or discard operation cannot be represented here.
    #[error("video conversion cannot preserve this track's timing or discard padding")]
    VideoTiming,

    /// The minimum fragment duration exceeds the MP4 writer's capacity.
    #[error("a fragment would be too large, choose a shorter fragment duration")]
    FragmentLength,

    /// One or more expected pictures are missing or damaged.
    #[error("the video has missing or damaged pictures")]
    DamagedVideo,

    /// This codec can't be decoded yet. The name that the source has for it is in parentheses.
    #[error("{0} can't be decoded yet")]
    Undecoded(String),

    /// The source says that a sample of all channels together takes another number of bytes than they have bits for.
    #[error("the source has {bytes} bytes for {channels} × {bits} bits")]
    BlockSize {
        /// How many channels there are.
        channels: u16,

        /// How many bits each has in a sample.
        bits: u16,

        /// How many bytes they are said to take.
        bytes: u16,
    },

    /// The source plays some of it at another speed, or stands still in it.
    #[error("the source does not play all of it at normal speed")]
    Speed,

    /// It has more frames than fit in memory, or plays them that often.
    #[error("it has too many frames")]
    TooManyFrames,

    /// What a decoder of this codec needs before the first frame is missing or damaged.
    #[error("what a decoder needs to start with {0} is missing or damaged")]
    Setup(String),

    /// The source plays several parts of the track, or one at another speed. Only MP4 and `QuickTime` files without
    /// fragments can say that.
    #[error("the source plays parts of it one after another, or at another speed")]
    Edits,

    /// Pictures are to be shown stretched, or turned by something other than a quarter of a circle.
    #[error("its pictures are stretched or tilted")]
    Placement,

    /// It is encrypted.
    #[error("it is encrypted")]
    Encrypted,

    /// Its frames are compressed once more, or have bytes left out that a player has to put back.
    #[error("its frames are packed in a way that can't be moved to another kind of file yet")]
    Packed,

    /// Its frames are in another file.
    #[error("its frames are in another file")]
    External,

    /// A WAV file can't say what its samples are, or how many.
    #[error(transparent)]
    Wav(#[from] media_wav::WriteError),

    /// The encoder cannot represent the requested rate or the supplied samples.
    #[error(transparent)]
    OpusEncode(#[from] media_opus::EncodeError),

    /// An encoded packet could not be put on an Ogg page.
    #[error(transparent)]
    OggPage(#[from] media_ogg::WriteError),

    /// The sound cannot be used as mono or left and right without a remix.
    #[error("Opus output needs mono or left and right stereo")]
    OpusChannels,

    /// The input rate is outside the supported resampling range.
    #[error("Opus output needs input from 8000 to 384000 Hz, found {0} Hz")]
    OpusRate(u32),

    /// A FLAC file can't.
    #[error(transparent)]
    Flac(#[from] media_flac::EncodeError),

    /// It does not say how many samples a second has, or that there are none, or a fraction of one too.
    #[error("it does not state its rate as a whole number of samples a second")]
    Rate,

    /// More of it can't be read than can, up to the end of what was asked for, or none of that is there. Or it takes too long to look for what can be decoded.
    #[error("too much of it is damaged")]
    TooDamaged,

    /// By their numbers, some frames belong before others that come first.
    #[error("its frames are out of order")]
    OutOfOrder,

    /// Frames are missing, and nothing says how much time they take.
    #[error("frames are missing at {}, and it does not say how long they are", Time(*at))]
    UnknownGap {
        /// When they would play.
        at: Duration,
    },

    /// The new file can only have sound of one kind.
    #[error("its sample rate, sample size or channels change at {}", Time(*at))]
    Changes {
        /// When the first of another kind plays.
        at: Duration,
    },

    /// It has no pictures.
    #[error("it has no pictures")]
    NoPictures,

    /// Its edits show none of its pictures.
    #[error("it shows none of its pictures")]
    NothingShown,

    /// The picture that is on then is missing in the source.
    #[error("the picture at {} is missing", Time(*at))]
    NotThere {
        /// The time.
        at: Duration,
    },

    /// A frame has more bytes than are decoded.
    #[error("a frame of {} is too large", Bytes(*bytes))]
    LargeFrame {
        /// How many.
        bytes: u64,
    },

    /// What is stored as a frame has no part of a picture.
    #[error("its frame has no picture in it")]
    EmptyFrame,

    /// Its frames have several images each, as when every image has only every second row. They can't be joined yet.
    #[error("its frames have several images each, which can't be joined yet")]
    SeveralImages,

    /// It is a JPEG image that can't be decoded, or Motion JPEG.
    #[error(transparent)]
    JpegImage(#[from] media_jpeg::Error),

    /// It is a PNG image that can't be decoded.
    #[error(transparent)]
    PngImage(#[from] media_png::Error),

    /// Its AV1 can't be decoded.
    #[error(transparent)]
    Av1(#[from] media_av1::Error),

    /// Its H.264 can't be decoded.
    #[error(transparent)]
    H264(#[from] media_h264::Error),

    /// Its H.265 can't be decoded.
    #[error(transparent)]
    H265(#[from] media_h265::Error),

    /// Its VP9 can't be decoded.
    #[error(transparent)]
    Vp9(#[from] media_vp9::Error),

    /// Extra data on the VP9 track is ambiguous, or a declared alpha plane is missing.
    #[error("its VP9 alpha data is missing or the block additions are unsupported")]
    Vp9Additions,

    /// The Matroska element carrying a second picture is malformed.
    #[error(transparent)]
    BlockAddition(#[from] media_matroska::Error),

    /// Its pictures can't be shown on a screen.
    #[error(transparent)]
    Render(#[from] media_picture::Error),

    /// They can't be stored as PNG.
    #[error(transparent)]
    Png(#[from] media_png::EncodeError),

    /// They can't be stored as JPEG.
    #[error(transparent)]
    Jpeg(#[from] media_jpeg::EncodeError),

    /// `WebM` only takes a few codecs, and this is none of them.
    #[error("WebM has no {0}")]
    NotInWebM(String),
}

impl ErrorKind {
    /// Why `track`, or all of it, can't be stored.
    pub(crate) fn refused(track: Option<u32>, reason: impl Into<Refusal>) -> Self {
        let reason = reason.into();
        Self::Refused { track, reason }
    }

    /// Why there can't be a picture of `track`, or of an image.
    pub(crate) fn no_picture(track: impl Into<Option<u32>>, reason: impl Into<Refusal>) -> Self {
        let (track, reason) = (track.into(), reason.into());
        Self::NoPicture { track, reason }
    }

    /// The same, which was found with this track.
    pub(crate) fn of_track(self, index: u32) -> Self {
        match self {
            Self::Refused {
                track: None,
                reason,
            } => Self::refused(Some(index), reason),
            other => other,
        }
    }

    /// Why reading ended without a track. `end` is the fault that ended it, if that was not the end of the
    /// file, and `listed` says whether a list of tracks was seen.
    pub(crate) fn without_tracks(end: Option<Fault>, listed: bool, notes: &Notes) -> Self {
        match (notes.first_damage(), end) {
            (None, Some(fault)) if !listed => fault.into(),
            (first, end) => Self::NoTracks(first.cloned().or(end)),
        }
    }
}

impl From<Fault> for ErrorKind {
    /// What `fault` means before anything is known of the tracks.
    fn from(fault: Fault) -> Self {
        let is_missing = match &fault {
            Fault::Mp4(error) => matches!(
                error.kind,
                Mp4Fault::Truncated | Mp4Fault::Missing(Code::MOOV)
            ),
            Fault::Matroska(error) => matches!(
                error.kind,
                MatroskaFault::Truncated | MatroskaFault::Missing(Id::TRACKS)
            ),
            Fault::Flac { kind, .. } => *kind == FlacFault::Short,
            Fault::Wav(error) => matches!(
                error.kind,
                WavFault::Truncated | WavFault::Missing(Chunk::FMT)
            ),
            Fault::MpegTs { kind, .. } => matches!(
                kind,
                crate::MpegTsFault::NoDirectory
                    | crate::MpegTsFault::MissingMaps(_)
                    | crate::MpegTsFault::Packet(media_mpegts::Error::Size(_))
            ),
            Fault::Ogg { kind, .. } => *kind == OggFault::Unreadable(PagesFault::NoStream),
            Fault::Jpeg(_) | Fault::Png(_) => false,
        };
        if is_missing {
            Self::NoTrackList(fault)
        } else {
            Self::Unreadable(fault)
        }
    }
}
