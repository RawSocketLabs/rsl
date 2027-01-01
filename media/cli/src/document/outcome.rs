//! Describe the actual plans, not estimates derived a second time from the arguments.

use std::ops::Range;

use media::media_types::Segment;
use media::{
    Caveat, Codec, Conversion, DashPlan, DashTrack, ElementaryPlan, HlsPlan, Image, Plan, Shown,
    Thumbnail,
};
use serde::{Serialize, Serializer};
use serde_json::{Value, json};

use super::Task;
use crate::report::{Report, TrackReport};

/// The parts of a plan to save and compare before running it.
pub(crate) trait Forecast {
    /// Pin options whose defaults depend on the chosen output.
    fn defaults(&self, _task: &mut Task) {}

    /// Names and numbers that describe the output without embedding the media itself.
    fn forecast(&self) -> impl Serialize;
}

impl<To> Forecast for Plan<To> {
    fn forecast(&self) -> impl Serialize {
        let hidden: Vec<_> = self.hidden().iter().map(|h| json!({
            "track": h.track, "before": h.before, "between": h.between, "after": h.after, "bytes": h.bytes,
        })).collect();
        json!({
            "tracks": self.tracks(),
            "range": self.range(),
            "hidden": hidden,
            "result": Report::planned(self.result()),
            "caveats": caveats(self.caveats()),
        })
    }
}

impl Forecast for media::SubtitlePlan {
    fn forecast(&self) -> impl Serialize {
        json!({
            "track": self.track(),
            "format": self.format().to_string(),
            "bytes": self.size(),
            "cues": self.cues(),
            "first": self.first(),
            "end": self.end(),
        })
    }
}

impl Forecast for ElementaryPlan {
    fn forecast(&self) -> impl Serialize {
        json!({
            "track": self.track(),
            "pid": self.pid(),
            "bytes": self.size(),
            "packets": self.packets(),
            "ends_at_input": self.ends_at_input(),
        })
    }
}

impl Forecast for Conversion {
    fn defaults(&self, task: &mut Task) {
        if let Task::Audio { bitrate, .. } = task
            && let Some(setup) = self.track().setups.first()
            && setup.codec == Codec::Opus
            && let Some(sound) = setup.sound
        {
            bitrate.get_or_insert(64_000 * sound.channels);
        }
    }

    fn forecast(&self) -> impl Serialize {
        json!({
            "track": TrackReport::new(self.track()),
            "bytes": self.size(),
            "range": self.range(),
            "caveats": caveats(self.caveats()),
        })
    }
}

impl Forecast for Thumbnail {
    fn defaults(&self, task: &mut Task) {
        if let Task::Thumbnail { quality, .. } = task
            && self.image() == Image::Jpeg
        {
            quality.get_or_insert(90);
        }
    }

    fn forecast(&self) -> impl Serialize {
        let shown = match self.shown() {
            Shown::Video {
                track,
                at,
                instead_of,
            } => json!({"track": track, "at": at, "instead_of": instead_of}),
            Shown::Image => json!("image"),
            _ => json!("unknown"),
        };
        json!({
            "format": self.image().to_string(),
            "width": self.width(),
            "height": self.height(),
            "bytes": self.bytes().len(),
            "shown": shown,
            "caveats": caveats(self.caveats()),
        })
    }
}

/// Borrow the full playlist and stream its ranges into the serializer one at a time.
#[derive(Serialize)]
struct Delivery<'a, M> {
    /// Name of the media file relative to the playlist.
    media_name: &'static str,

    /// Planned content of that file.
    media: M,

    /// Complete playlist text.
    playlist: &'a str,

    /// Empty in the absence of a separate initialization range.
    initialization: &'a Range<u64>,

    /// Ordered media byte ranges and their end times.
    #[serde(serialize_with = "ranges")]
    segments: &'a [Segment],
}

fn ranges<S: Serializer>(segments: &[Segment], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(segments.iter().map(|s| {
        json!({
            "bytes": s.bytes,
            "end": {"ticks": s.end.ticks, "ticks_per_second": s.end.clock.ticks_per_second()},
        })
    }))
}

impl Forecast for HlsPlan {
    fn forecast(&self) -> impl Serialize {
        Delivery {
            media_name: self.media_name(),
            media: self.media().forecast(),
            playlist: self.playlist(),
            initialization: &self.segments().initialization,
            segments: &self.segments().media,
        }
    }
}

/// Keep the original video fields at the top level so video-only
/// plans still compare equal. Audio has its own clock and byte ranges.
#[derive(Serialize)]
struct DashSummary<'a, M> {
    /// Complete static XML, including the duration and relative filenames.
    manifest: &'a str,

    /// Video, when selected.
    #[serde(flatten)]
    video: Option<Representation<'a, M>>,

    /// Audio, including its coded and audible start times.
    #[serde(skip_serializing_if = "Option::is_none")]
    audio: Option<Representation<'a, M>>,
}

/// Files in the MPD address ranges in one concatenated movie per track.
#[derive(Serialize)]
struct Representation<'a, M> {
    /// Planned content of this track's initialization and media files.
    media: M,

    /// First coded audio timestamp. Video starts at the presentation offset.
    #[serde(skip_serializing_if = "Option::is_none")]
    first_timestamp: Option<u64>,

    /// Audio before clipping to a common Period, excluding priming and padding.
    #[serde(skip_serializing_if = "Option::is_none")]
    playback_span: Option<Value>,

    /// Origin of playback on the unedited track clock.
    presentation_time_offset: u64,

    /// Bits per second declared for this representation.
    bandwidth: u32,

    /// Initialization range at the beginning of the assembled movie.
    initialization: &'a Range<u64>,

    /// One range per numbered media file with its cumulative coded end time.
    #[serde(serialize_with = "ranges")]
    segments: &'a [Segment],
}

fn representation(track: &DashTrack, audio: bool) -> Representation<'_, impl Serialize> {
    let span = track.playback_span();
    Representation {
        media: track.media().forecast(),
        first_timestamp: audio.then(|| track.first_timestamp()),
        playback_span: audio.then(|| {
            json!({
                "ticks": span.ticks, "ticks_per_second": span.clock.ticks_per_second(),
            })
        }),
        presentation_time_offset: track.presentation_time_offset(),
        bandwidth: track.bandwidth(),
        initialization: &track.segments().initialization,
        segments: &track.segments().media,
    }
}

impl Forecast for DashPlan {
    fn forecast(&self) -> impl Serialize {
        DashSummary {
            manifest: self.manifest(),
            video: self.video().map(|track| representation(track, false)),
            audio: self.audio().map(|track| representation(track, true)),
        }
    }
}

fn caveats(all: &[Caveat]) -> Vec<Value> {
    all.iter().map(caveat).collect()
}

/// Keep the exact numbers alongside the short description shown to a person.
fn caveat(caveat: &Caveat) -> Value {
    let mut detail = match caveat {
        Caveat::TransportStart {
            track,
            original,
            dts,
            pts,
        } => {
            json!({"code": "transport_start", "track": track, "original": { "ticks": original.ticks, "ticks_per_second": original.clock.ticks_per_second() }, "dts": dts, "pts": pts, "ticks_per_second": 90_000})
        }
        Caveat::Damaged => json!({"code": "damaged"}),
        Caveat::Wider { before, after } => {
            json!({"code": "wider", "before": before, "after": after})
        }
        Caveat::LeftOut { track } => json!({"code": "left_out", "track": track}),
        Caveat::Unsupported { track, codec } => {
            json!({"code": "unsupported", "track": track, "codec": codec})
        }
        Caveat::StartsLate { track, by } => {
            json!({"code": "starts_late", "track": track, "by": by})
        }
        Caveat::StartsEarly { track, by } => {
            json!({"code": "starts_early", "track": track, "by": by})
        }
        Caveat::Silence { at, length } => json!({"code": "silence", "at": at, "length": length}),
        Caveat::Pause { at, length } => json!({"code": "pause", "at": at, "length": length}),
        Caveat::Overlaps {
            track,
            count,
            longest,
        } => json!({"code": "overlaps", "track": track, "count": count, "longest": longest}),
        Caveat::NotSound { track, kind } => {
            json!({"code": "not_sound", "track": track, "kind": kind.to_string()})
        }
        Caveat::SampleSize { counted, stored } => {
            json!({"code": "sample_size", "counted": counted, "stored": stored})
        }
        Caveat::OtherSound => json!({"code": "other_sound"}),
        Caveat::CutShort { track } => json!({"code": "cut_short", "track": track}),
        Caveat::MissingPicture { track } => json!({"code": "missing_picture", "track": track}),
        Caveat::DamagedPicture { track } => json!({"code": "damaged_picture", "track": track}),
        Caveat::VideoDepth { track, bits } => {
            json!({"code": "video_depth", "track": track, "bits": bits})
        }
        Caveat::VideoTransferAssumed { track } => {
            json!({"code": "video_transfer_assumed", "track": track})
        }
        Caveat::Uncropped { track } => json!({"code": "uncropped", "track": track}),
        Caveat::ColorsAssumed {
            track,
            primaries,
            matrix,
        } => {
            json!({"code": "colors_assumed", "track": track, "primaries": primaries, "matrix": matrix})
        }
        Caveat::UnknownColors => json!({"code": "unknown_colors"}),
        Caveat::OnWhite => json!({"code": "on_white"}),
        Caveat::NoEnd { track } => json!({"code": "no_end", "track": track}),
        Caveat::NoKeyframe { track } => json!({"code": "no_keyframe", "track": track}),
        Caveat::Disabled { track } => json!({"code": "disabled", "track": track}),
        Caveat::AudioEnd { track } => json!({"code": "audio_end", "track": track}),
        Caveat::Gaps {
            track,
            count,
            longest,
        } => {
            json!({"code": "gaps", "track": track, "count": count, "longest": { "ticks": longest.ticks, "ticks_per_second": longest.clock.ticks_per_second() }})
        }
        Caveat::Trailing { at } => json!({"code": "trailing", "at": at}),
        Caveat::AnotherFile { at } => json!({"code": "another_file", "at": at}),
        Caveat::SetupInFrames { track } => json!({"code": "setup_in_frames", "track": track}),
        Caveat::RangeAssumed { track } => json!({"code": "range_assumed", "track": track}),
        Caveat::Concealed { track, length } => {
            json!({"code": "concealed", "track": track, "length": length})
        }
        Caveat::Clipped { track, count } => {
            json!({"code": "clipped", "track": track, "count": count})
        }
        Caveat::Resampled { track, from, to } => {
            json!({"code": "resampled", "track": track, "from": from, "to": to})
        }
        Caveat::SpeakersAssumed { track } => json!({"code": "speakers_assumed", "track": track}),
        Caveat::Incomplete { track } => json!({"code": "incomplete", "track": track}),
        Caveat::TagsMoved => json!({"code": "tags_moved"}),
        Caveat::NotCopied { name, count } => {
            json!({"code": "not_copied", "name": name, "count": count})
        }
        Caveat::More { count } => json!({"code": "more", "count": count}),
        Caveat::Outdated { name } => json!({"code": "outdated", "name": name}),
        _ => json!({"code": "unknown"}),
    };
    detail["message"] = Value::String(caveat.to_string());
    detail
}
