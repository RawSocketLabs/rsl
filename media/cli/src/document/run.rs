//! Replay validated media options with the same argument checks and publication path.

use std::error::Error;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, Parser};
use media::Plain;
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

use super::{Document, LIMIT, Mode, Output, Request, Selection, Task};
use crate::convert::Video;
use crate::cut::Time;
use crate::files::Place;
use crate::{Cli, Command};

/// Check a saved JSON plan and write its output
///
/// Only run a plan you trust. It names the file to read and where to create
/// the result. Use --plan first to check both the input and the planned result
/// without creating the destination.
#[derive(Args)]
pub(crate) struct Run {
    /// A regular file saved with --plan --json
    file: PathBuf,

    /// Verify the plan and show it without creating the destination
    #[arg(long)]
    plan: bool,
}

/// Fields to check before accepting the typed document.
#[derive(Deserialize)]
struct Header {
    /// Determines which schema applies to the rest.
    version: u32,

    /// The original values, before durations normalize and options default.
    request: Value,

    /// Must be present even when null.
    problem: Value,
}

impl Run {
    pub(crate) fn run(&self, text: &mut impl Write) -> Result<ExitCode, Box<dyn Error>> {
        let plan = Place::Path(self.file.clone());
        if plan.is_stderr() {
            return Ok(ExitCode::FAILURE);
        }
        let bytes = match read_plan(&self.file) {
            Ok(bytes) => bytes,
            Err(_) if Place::stderr_may_be_file() => return Ok(ExitCode::FAILURE),
            Err(error) => return Err(error),
        };
        let document = match Document::parse(&bytes) {
            Ok(document) => document,
            Err(_) if redirects_error(&bytes) => return Ok(ExitCode::FAILURE),
            Err(error) => return Err(error),
        };

        // Check stderr before reporting even a conflicting stdout. Both
        // streams can have been redirected to the same file.
        let source = Place::Path(PathBuf::from(&document.request.input));
        let destination = Place::Path(PathBuf::from(&document.request.destination));
        if source.is_stderr() || destination.is_stderr() {
            return Ok(ExitCode::FAILURE);
        }
        if plan.is_into_source() {
            return Err("standard output would be written into the saved plan".into());
        }
        if destination.is_into_source() {
            return Err("standard output would be written into the planned destination".into());
        }
        let command = document.request.command(self.plan)?;
        let mut out = Output {
            text,
            mode: Mode::Replay {
                saved: &document,
                bytes: &bytes,
            },
        };
        command.execute(&mut out)?;
        Ok(ExitCode::SUCCESS)
    }
}

/// A rejected request may still name files that diagnostics must leave
/// untouched. Require both names before writing an error to a regular
/// file. A truncated object, duplicate key or invalid name is ambiguous.
fn redirects_error(bytes: &[u8]) -> bool {
    /// Skip the rest of the document without materializing any lists.
    #[derive(Deserialize)]
    struct Envelope {
        /// Names from the saved command.
        request: Names,
    }

    /// Both values must be unambiguous.
    #[derive(Deserialize)]
    struct Names {
        /// Media to leave intact.
        input: PathBuf,

        /// Output that might already exist.
        destination: PathBuf,
    }

    if !Place::stderr_may_be_file() {
        return false;
    }
    let Ok(Envelope { request }) = serde_json::from_slice(bytes) else {
        return true;
    };
    Place::Path(request.input).is_stderr() || Place::Path(request.destination).is_stderr()
}

fn read_plan(path: &Path) -> Result<Vec<u8>, Box<dyn Error>> {
    if !fs::metadata(path)?.is_file() {
        return Err("the plan must be a regular file".into());
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

impl Document<IgnoredAny> {
    fn parse(bytes: &[u8]) -> Result<Self, Box<dyn Error>> {
        if bytes.len() > LIMIT {
            return Err("the JSON plan exceeds 16 MiB".into());
        }
        let invalid =
            |error: serde_json::Error| format!("invalid JSON plan: {}", Plain(&error.to_string()));

        super::shape::check(bytes).map_err(invalid)?;
        let header: Header = serde_json::from_slice(bytes).map_err(invalid)?;
        if header.version != 1 {
            return Err(format!(
                "unsupported plan version {}. This rmedia reads version 1",
                header.version
            )
            .into());
        }
        let plan: Self = serde_json::from_slice(bytes).map_err(invalid)?;

        // An omitted optional field or a denormalized Duration must not pick
        // up a default silently when the request is replayed.
        if serde_json::to_value(&plan.request)? != header.request
            || serde_json::to_value(&plan.problem)? != header.problem
        {
            return Err("incomplete plan options or a time outside the saved format".into());
        }
        if plan.source.sha256.len() != 64
            || !plan
                .source
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        {
            return Err("invalid SHA-256 in the saved plan".into());
        }
        Ok(plan)
    }
}

impl Request {
    /// Re-enter clap in this process. Only a typed task can supply a verb
    /// or options. Both absolute names come after the end of options.
    fn command(&self, dry_run: bool) -> Result<Command, Box<dyn Error>> {
        if !Path::new(&self.input).is_absolute() || !Path::new(&self.destination).is_absolute() {
            return Err("a saved plan needs absolute input and destination paths".into());
        }
        self.check_names()?;
        self.check_options()?;
        let mut args = vec![String::from("rmedia")];
        self.task.arguments(&mut args)?;
        if dry_run {
            args.push("--plan".into());
        }
        args.extend([
            "--".to_owned(),
            self.input.clone(),
            self.destination.clone(),
        ]);
        let cli = Cli::try_parse_from(args).map_err(|error| {
            format!(
                "invalid options in the saved plan: {}",
                Plain(&error.to_string())
            )
        })?;
        Ok(cli.command)
    }
}

impl Task {
    fn arguments(&self, args: &mut Vec<String>) -> Result<(), Box<dyn Error>> {
        match self {
            Self::Cut { time, fragments } => {
                args.push("cut".into());
                bounds(args, *time);
                duration(args, "--fragments", *fragments);
            }
            Self::Remux { fragments } => {
                args.push("remux".into());
                duration(args, "--fragments", *fragments);
            }
            Self::Extract {
                tracks,
                elementary,
                fragments,
                time,
            } => {
                args.push("extract".into());
                bounds(args, *time);
                tracks.arguments(args, None)?;
                if *elementary {
                    args.push("--elementary".into());
                }
                duration(args, "--fragments", *fragments);
            }
            Self::Hls {
                time,
                tracks,
                segment_duration,
                mpeg_ts,
            } => {
                args.push("hls".into());
                bounds(args, *time);
                tracks.arguments(args, None)?;
                duration(args, "--segment-duration", Some(*segment_duration));
                if *mpeg_ts {
                    args.push("--mpeg-ts".into());
                }
            }
            Self::Dash {
                tracks,
                segment_duration,
            } => {
                args.push("dash".into());
                tracks.arguments(args, None)?;
                duration(args, "--segment-duration", Some(*segment_duration));
            }
            Self::Audio {
                time,
                track,
                bitrate,
            } => {
                args.push("convert".into());
                bounds(args, *time);
                number(args, "--track", *track);
                number(args, "--bitrate", *bitrate);
            }
            Self::Video {
                time,
                track,
                codec,
                copy_audio,
                copy_subtitles,
                width,
                quantizer,
                key_interval,
                fragments,
            } => {
                args.push("convert".into());
                bounds(args, *time);
                codec.arguments(args, copy_audio.as_ref(), copy_subtitles.as_ref())?;
                number(args, "--track", *track);
                number(args, "--width", *width);
                number(args, "--quantizer", Some(*quantizer));
                number(args, "--key-interval", Some(*key_interval));
                duration(args, "--fragments", *fragments);
            }
            Self::Thumbnail {
                track,
                at,
                keyframe,
                width,
                height,
                quality,
            } => {
                args.push("thumbnail".into());
                number(args, "--track", *track);
                duration(args, "--at", *at);
                if *keyframe {
                    args.push("--keyframe".into());
                }
                number(args, "--width", *width);
                number(args, "--height", *height);
                number(args, "--quality", *quality);
            }
        }
        Ok(())
    }
}

impl Video {
    fn arguments(
        self,
        args: &mut Vec<String>,
        copy_audio: Option<&Selection>,
        copy_subtitles: Option<&Selection>,
    ) -> Result<(), Box<dyn Error>> {
        let option = if copy_audio.is_some() || copy_subtitles.is_some() {
            "--video"
        } else {
            "--video-only"
        };
        args.extend([option.into(), self.name().into()]);
        for (tracks, mode, number_option) in [
            (copy_audio, "--audio", "--audio-track"),
            (copy_subtitles, "--subtitle", "--subtitle-track"),
        ] {
            if let Some(tracks) = tracks {
                args.extend([mode.into(), "copy".into()]);
                tracks.arguments(args, Some(number_option))?;
            }
        }
        Ok(())
    }
}

impl Selection {
    fn arguments(&self, args: &mut Vec<String>, copy: Option<&str>) -> Result<(), Box<dyn Error>> {
        match self {
            Self::All => {}
            Self::Numbers(tracks) => {
                if tracks.is_empty() {
                    return Err("the saved track list is empty".into());
                }
                let option = copy.unwrap_or("--track");
                for track in tracks {
                    number(args, option, Some(*track));
                }
            }
            _ if copy.is_some() => {
                return Err("copied tracks need all or a list of track numbers".into());
            }
            Self::Audio => args.push("--audio".into()),
            Self::Video => args.push("--video".into()),
            Self::Subtitles => args.push("--subtitles".into()),
        }
        Ok(())
    }
}

fn number(args: &mut Vec<String>, name: &str, value: Option<impl ToString>) {
    if let Some(n) = value {
        args.extend([name.to_owned(), n.to_string()]);
    }
}

fn bounds(args: &mut Vec<String>, time: Time) {
    duration(args, "--from", time.from);
    duration(args, "--to", time.to);
}

fn duration(args: &mut Vec<String>, name: &str, value: Option<Duration>) {
    if let Some(time) = value {
        let exact = format!("{}.{:09}", time.as_secs(), time.subsec_nanos());
        args.extend([name.to_owned(), exact]);
    }
}
