//! A named job, independent of the caller's working directory and argument spelling.

use std::error::Error;
use std::path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::convert::Video;
use crate::cut::Time;
use crate::files::{Files, Place};

/// The operation to repeat. Output formats follow the destination extension.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    /// Absolute UTF-8 name, preserving symbolic links and parent components.
    pub(super) input: String,

    /// A new file or, for HLS and DASH, a new directory.
    pub(super) destination: String,

    /// Options that affect the media.
    pub(super) task: Task,
}

/// What to make. Times are seconds and nanoseconds, never rounded to a floating-point value.
#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Task {
    /// Keep a time interval without changing the codecs.
    Cut {
        time: Time,
        fragments: Option<Duration>,
    },

    /// Copy complete tracks.
    Remux { fragments: Option<Duration> },

    /// Copy selected tracks, optionally stripping the transport container.
    Extract {
        /// Which tracks supply the output.
        tracks: Selection,

        /// Write only the transport stream's elementary payload.
        elementary: bool,

        /// Shortest requested MP4 fragment duration.
        fragments: Option<Duration>,

        /// Optional cut on a standalone subtitle export.
        #[serde(default, skip_serializing_if = "Time::is_empty")]
        time: Time,
    },

    /// Write one playlist and its media.
    Hls {
        time: Time,
        tracks: Selection,
        segment_duration: Duration,
        mpeg_ts: bool,
    },

    /// Package audio, video or both as a static manifest and numbered files.
    Dash {
        tracks: Selection,
        segment_duration: Duration,
    },

    /// Encode one video track, optionally copying sound.
    Video {
        /// Part of the source timeline to encode.
        time: Time,

        /// Selected video track, if explicit.
        track: Option<u32>,

        /// Codec for the new video track.
        codec: Video,

        /// Audio tracks to keep with their original encoding.
        copy_audio: Option<Selection>,

        /// Subtitle tracks to keep with their original encoding.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        copy_subtitles: Option<Selection>,

        /// Omit an absent limit to preserve existing version 1 requests.
        #[serde(skip_serializing_if = "Option::is_none")]
        width: Option<u32>,

        /// Effective H.264 QP or AV1 quantizer index.
        quantizer: u8,

        /// Maximum number of pictures per group.
        key_interval: u32,

        /// Shortest requested MP4 fragment duration.
        fragments: Option<Duration>,
    },

    /// Decode and export one audio track.
    Audio {
        time: Time,
        track: Option<u32>,
        bitrate: Option<u32>,
    },

    /// Make a still image at the requested size and time.
    Thumbnail {
        track: Option<u32>,
        at: Option<Duration>,
        keyframe: bool,
        width: Option<u32>,
        height: Option<u32>,
        quality: Option<u8>,
    },
}

/// Which tracks to take, before resolving indexes against the source.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Selection {
    /// Every track.
    All,

    /// Every sound track.
    Audio,

    /// Every video track.
    Video,

    /// All subtitles.
    Subtitles,

    /// Explicit source indexes in command-line order.
    Numbers(Vec<u32>),
}

impl Selection {
    /// Apply the same track limit before opening a source or replaying a plan.
    pub(crate) fn check_dash_numbers(tracks: &[u32]) -> Result<(), Box<dyn Error>> {
        match tracks {
            [_] => Ok(()),
            [one, two] if one != two => Ok(()),
            _ => Err(Files::wrong(
                "DASH accepts one or two distinct track numbers",
            )),
        }
    }

    /// Maximum explicit list length on both save and replay.
    pub(super) const LIMIT: usize = 4096;

    pub(crate) fn new(audio: bool, video: bool, subtitles: bool, tracks: &[u32]) -> Self {
        if audio {
            Self::Audio
        } else if video {
            Self::Video
        } else if subtitles {
            Self::Subtitles
        } else if tracks.is_empty() {
            Self::All
        } else {
            Self::Numbers(tracks.to_vec())
        }
    }
}

impl Task {
    /// A segmented presentation always names a new directory.
    const fn directory(&self) -> bool {
        matches!(self, Self::Hls { .. } | Self::Dash { .. })
    }
}

impl Request {
    pub(crate) fn new(
        input: &Place,
        destination: &Place,
        task: Task,
    ) -> Result<Self, Box<dyn Error>> {
        let input = name(input, false)?;
        let destination = name(destination, task.directory())?;
        let request = Self {
            input,
            destination,
            task,
        };
        request.check_options()?;
        Ok(request)
    }

    /// Both MP4 and Matroska readers accept at most 4096 tracks. Do not
    /// expand a list of repeated indexes into an unbounded set of flags.
    pub(super) fn check_options(&self) -> Result<(), Box<dyn Error>> {
        let selection = match &self.task {
            Task::Extract { tracks, .. } | Task::Hls { tracks, .. } => Some(tracks),
            Task::Dash { tracks, .. } => {
                match tracks {
                    Selection::All | Selection::Video | Selection::Audio => {}
                    Selection::Numbers(numbers) => Selection::check_dash_numbers(numbers)?,
                    Selection::Subtitles => {
                        return Err(Files::wrong("DASH cannot package subtitles"));
                    }
                }
                None
            }
            Task::Video {
                copy_audio,
                copy_subtitles,
                ..
            } => {
                for selected in [copy_audio, copy_subtitles].into_iter().flatten() {
                    if matches!(selected, Selection::Numbers(numbers) if numbers.len() > Selection::LIMIT)
                    {
                        return Err(Files::wrong(
                            "a saved plan accepts at most 4096 track numbers",
                        ));
                    }
                }
                None
            }
            _ => None,
        };
        if matches!(selection, Some(Selection::Numbers(numbers)) if numbers.len() > Selection::LIMIT)
        {
            return Err(Files::wrong(
                "a saved plan accepts at most 4096 track numbers",
            ));
        }
        Ok(())
    }

    pub(super) fn check_names(&self) -> Result<(), Box<dyn Error>> {
        check_name(&self.input, false)?;
        check_name(&self.destination, self.task.directory())
    }
}

fn check_name(text: &str, directory: bool) -> Result<(), Box<dyn Error>> {
    if !directory
        && matches!(
            text.rsplit(path::is_separator).next(),
            Some("" | "." | "..")
        )
    {
        return Err(Files::wrong(
            "a JSON plan needs a file name here, not a directory",
        ));
    }
    Ok(())
}

fn name(place: &Place, directory: bool) -> Result<String, Box<dyn Error>> {
    let Place::Path(path) = place else {
        return Err(Files::wrong(
            "a JSON plan needs names for both input and output. For pipes use --plan alone",
        ));
    };

    // An absolute path can lose a final "/.". Never turn a name that
    // requires a directory into one that could create a regular file.
    let text = path
        .to_str()
        .ok_or_else(|| Files::wrong("a JSON plan needs UTF-8 paths"))?;
    check_name(text, directory)?;
    path::absolute(path)?
        .into_os_string()
        .into_string()
        .map_err(|_| Files::wrong("a JSON plan needs UTF-8 paths"))
}
