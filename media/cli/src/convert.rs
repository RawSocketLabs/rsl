//! `rmedia convert` decodes sound or pictures and encodes a new file.

use std::error::Error;
use std::io::Write;
use std::time::Duration;

use clap::{Args, ValueEnum};
use media::{Caveat, Container, ErrorKind};

use crate::cut::{Time, parse_time};
use crate::files::{FileKind, Files};

/// Convert sound to WAV, FLAC or Ogg Opus, or video to H.264
///
/// With --video-only h264, take one AV1, H.264, HEVC or VP9 track and make a silent MP4 or Matroska file.
/// With --video h264 --audio copy, keep the selected audio packets in a new MP4 file. All tracks
/// follow the same cut. Pictures must be upright, progressive SDR 4:2:0 with even dimensions,
/// square pixels and no transparency.
/// Encoding is lossy. Planning encodes the selected pictures into a temporary file, even with --plan.
///
/// For sound, choose WAV, FLAC or Ogg Opus (.opus or .ogg). WAV and FLAC keep every
/// sample of integer PCM and FLAC. Opus input is decoded to 16 bits at 48000 Hz.
///
/// Opus output is lossy. It accepts mono or left/right stereo from 8000 to 384000 Hz
/// and resamples to 48000 Hz when needed. Use --as opus for a pipe.
///
/// Where some samples are damaged or missing there is silence instead, so all others stay where they were. If the last
/// are missing, it ends earlier. What is printed says so, and rmedia exits with 1, so that you don't delete the source
/// by mistake.
#[derive(Args)]
pub(crate) struct Convert {
    #[command(flatten)]
    files: Files,

    /// Pipe output for sound (wav, flac or opus) or video (mp4 or mkv)
    #[arg(long = "as", value_name = "KIND", hide_possible_values = true)]
    kind: Option<FileKind>,

    /// Encode only video, leaving out sound and all other tracks
    #[arg(long, group = "encoder", conflicts_with_all = ["audio", "audio_track"], value_name = "CODEC")]
    video_only: Option<Video>,

    /// Encode one video track in MP4. Pair with --audio copy to keep sound
    #[arg(long, group = "encoder", requires = "audio", value_name = "CODEC")]
    video: Option<Video>,

    /// Copy audio without re-encoding it. Requires --video h264
    #[arg(long, requires = "video", value_name = "MODE")]
    audio: Option<Audio>,

    /// Keep this audio track with --audio copy. Repeat to keep several. The default is all
    #[arg(long, requires = "audio", value_name = "NUMBER")]
    audio_track: Vec<u32>,

    /// H.264 quantizer from 0 to 51. Lower keeps more detail. The default is 26
    #[arg(long, requires = "encoder", value_name = "QP", value_parser = clap::value_parser!(u8).range(0..=51))]
    quantizer: Option<u8>,

    /// Maximum pictures between keyframes, by default 60. Use 1 for every picture
    #[arg(long, requires = "encoder", value_name = "PICTURES", value_parser = clap::value_parser!(u32).range(1..=1_073_741_824))]
    key_interval: Option<u32>,

    /// With --video-only, start an MP4 fragment on the first keyframe after at least this much time
    #[arg(long, requires = "video_only", conflicts_with_all = ["video", "audio", "audio_track"], value_name = "TIME", value_parser = parse_time)]
    fragments: Option<Duration>,

    /// Opus bits per second, e.g. 96000 or 96k. Defaults to 64k mono or 128k stereo
    #[arg(long, conflicts_with_all = ["encoder", "audio", "audio_track", "fragments", "quantizer", "key_interval"], value_name = "RATE", value_parser = parse_bitrate)]
    bitrate: Option<u32>,

    /// Choose the video track or the sound track. `rmedia inspect` lists them
    #[arg(long, value_name = "NUMBER")]
    track: Option<u32>,

    #[command(flatten)]
    time: Time,
}

/// Requested output video codec.
#[derive(Clone, Copy, ValueEnum)]
enum Video {
    H264,
}

/// What happens to the sound when encoding video.
#[derive(Clone, Copy, ValueEnum)]
enum Audio {
    Copy,
}

/// Total packet bitrate in bits per second. A decimal k suffix is common in media tools.
fn parse_bitrate(value: &str) -> Result<u32, &'static str> {
    let (number, multiplier) = match value.strip_suffix(['k', 'K']) {
        Some(number) => (number, 1_000),
        None => (value, 1),
    };
    let rate = number
        .parse::<u32>()
        .ok()
        .and_then(|n| n.checked_mul(multiplier))
        .ok_or("use bits per second such as 96000 or 96k")?;

    // Validate what is knowable before opening the input. Once the selected
    // layout is known the converter also checks the higher stereo minimum.
    media::media_opus::Encoder::mono()
        .bitrate(rate)
        .map_err(|_| "Opus needs a multiple of 400 from 24000 to 510000 bits per second")?;
    Ok(rate)
}

impl Convert {
    /// Check the destination before waiting for a pipe.
    fn container(&self) -> Result<Container, Box<dyn Error>> {
        let container = self.files.container(self.kind)?;
        if self.bitrate.is_some() && !matches!(container, None | Some(Container::OggOpus { .. })) {
            return Err(Files::wrong("--bitrate needs .opus, .ogg or --as opus"));
        }
        if self.video.is_some() {
            return match container {
                Some(Container::Mp4 { .. }) => Ok(Container::Mp4 { fragments: None }),
                None => Err(Files::wrong(
                    "for video with sound into a pipe, add --as mp4",
                )),
                _ => Err(Files::wrong("--video h264 --audio copy needs MP4 output")),
            };
        }
        match (self.video_only, container) {
            (Some(Video::H264), Some(Container::Mp4 { .. })) => Ok(Container::Mp4 {
                fragments: self.fragments,
            }),
            (Some(_), Some(Container::Matroska)) if self.fragments.is_some() => {
                Err(Files::wrong("only an MP4 file can have --fragments"))
            }
            (Some(Video::H264), Some(Container::Matroska)) => Ok(Container::Matroska),
            (Some(_), None) => Err(Files::wrong(
                "for video into a pipe, add --as mp4 or --as mkv",
            )),
            (Some(Video::H264), _) => Err(Files::wrong(
                "--video-only h264 needs MP4 or Matroska output",
            )),
            (None, Some(Container::OggOpus { .. })) => Ok(Container::OggOpus {
                bitrate: self.bitrate,
            }),
            (None, Some(audio @ (Container::Wav | Container::Flac))) => Ok(audio),
            (None, None) => Err(Files::wrong(
                "for sound into a pipe, add --as wav, --as flac or --as opus",
            )),
            (None, _) => Err(Files::wrong(
                "for sound, choose .wav, .flac, .opus or .ogg. For a silent .mp4 or .mkv file, add --video-only h264",
            )),
        }
    }

    /// Keep the chosen sound tracks in source order. An explicit number
    /// must designate the kind it was requested for.
    fn select<'a>(
        &self,
        source: &'a media::Source,
        part: media::Selection<'a>,
    ) -> Result<media::Selection<'a>, Box<dyn Error>> {
        if self.audio.is_none() {
            return Ok(match self.track {
                Some(track) => part.keep([track]),
                None => part,
            });
        }
        let tracks = source.tracks();
        let mut wanted = Vec::new();
        if let Some(track) = self.track {
            wanted.push(track);
        } else {
            wanted.extend(
                tracks
                    .iter()
                    .filter(|t| t.kind == media::Kind::Video)
                    .map(|t| t.index),
            );
        }
        if self.audio_track.is_empty() {
            wanted.extend(
                tracks
                    .iter()
                    .filter(|t| t.kind == media::Kind::Audio)
                    .map(|t| t.index),
            );
        } else {
            for &track in &self.audio_track {
                if let Some(t) = tracks.get(track as usize)
                    && t.kind != media::Kind::Audio
                {
                    return Err(Files::wrong(&format!(
                        "track {track} is not audio. rmedia inspect lists the tracks"
                    )));
                }
                wanted.push(track);
            }
        }
        Ok(part.keep(wanted))
    }

    pub(crate) fn run(&self, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
        let range = self.time.range()?;
        let container = self.container()?;
        let source = self.files.open_tracks()?;
        let part = self.select(&source, source.range(range))?;
        if let Some(Video::H264) = self.video_only.or(self.video) {
            let mut job = part.h264();
            if let Some(Audio::Copy) = self.audio {
                job = job.copy_audio();
            }
            if let Some(qp) = self.quantizer {
                job = job.quantizer(qp);
            }
            if let Some(interval) = self.key_interval {
                job = job.key_interval(interval);
            }
            let new = job
                .plan_as(container)
                .map_err(|e| self.explain(e, &source))?;
            return self.files.finish(new, None, out);
        }
        let new = part
            .convert_as(container)
            .map_err(|e| self.explain(e, &source))?;
        let problem = Self::problem(new.caveats());
        self.files.finish(new, problem, out)
    }

    /// Says what to do about it, if that is an option of this command.
    fn explain(&self, error: media::Error, source: &media::Source) -> Box<dyn Error> {
        match (&error.kind, self.track) {
            (ErrorKind::NoTrackOf(media::Kind::Video), Some(track)) => {
                format!("{error}: track {track} is not video. rmedia inspect lists the tracks")
                    .into()
            }
            (ErrorKind::NoSound, _) if self.audio.is_some() => {
                let reason = if source
                    .tracks()
                    .iter()
                    .any(|track| track.kind == media::Kind::Audio)
                {
                    "a selected audio track has no sound in this range. Use --audio-track to choose a track that plays here"
                } else {
                    "the source has no audio track"
                };
                format!("{error}: {reason}. To omit sound, use --video-only h264").into()
            }
            (
                ErrorKind::Refused {
                    reason: media::Refusal::OpusEncode(media::media_opus::EncodeError::Bitrate),
                    ..
                },
                _,
            ) => format!("{error}: stereo Opus needs --bitrate 48k or higher").into(),
            (ErrorKind::SeveralVideos(tracks), _) => {
                let tracks = tracks
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{error}: choose one video track with --track from {tracks}").into()
            }
            (ErrorKind::SeveralTracks(_), _) => {
                format!("{error}: {}. Choose one with --track", error.kind).into()
            }
            (ErrorKind::NoSound | ErrorKind::NoTrackOf(_), _) => {
                format!("{error}: {}. rmedia inspect lists the tracks", error.kind).into()
            }
            _ => error.into(),
        }
    }

    /// Why the new file can't replace the source, if so.
    fn problem(caveats: &[Caveat]) -> Option<&'static str> {
        let is_missing = |caveat: &Caveat| {
            matches!(
                caveat,
                Caveat::Damaged
                    | Caveat::StartsLate { .. }
                    | Caveat::Silence { .. }
                    | Caveat::CutShort { .. }
            )
        };
        let is_twice = |caveat: &Caveat| matches!(caveat, Caveat::Overlaps { .. });
        let is_another = |caveat: &Caveat| matches!(caveat, Caveat::AnotherFile { .. });
        if caveats.iter().any(is_missing) {
            Some("the source is damaged or incomplete: the new file has the rest")
        } else if caveats.iter().any(is_twice) {
            Some(
                "the source has sound that plays at the same time: the new file has only the first of it",
            )
        } else if caveats.iter().any(is_another) {
            Some("the source has another file after its end: the new file has only the first")
        } else if caveats.contains(&Caveat::OtherSound) {
            Some(
                "the source has a checksum of other sound than it holds: the new file has what it holds",
            )
        } else {
            None
        }
    }
}
