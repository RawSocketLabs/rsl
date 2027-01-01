//! A [`Source`] and a [`Plan`] as text for people.

use std::fmt::{self, Write};
use std::ops::Range;
use std::slice;
use std::time::Duration;

use media_picture::Turn;
use media_types::Packing;
use media_wav::Signature;

use crate::origin::Origin;
use crate::{
    Caveat, Codec, Conversion, Coverage, Format, FrameRate, Hidden, Length, Moment, Note, Picture,
    Plan, Setup, Shown, Sound, Source, Still, Stored, Thumbnail, Track,
};

/// Things to list one by one, damaged or not read. What is beyond that is only counted.
const LISTED: usize = 10;

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_summary(f)?;
        self.write_tracks(f)?;
        if let Stored::MpegTs(transport) = self.stored() {
            transport.write_programs(f)?;
        }
        for image in self.images() {
            writeln!(f, "  image  {image}")?;
        }
        self.write_notes(f)
    }
}

/// One line without its end.
impl fmt::Display for Still {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (width, height, bits) = (self.width, self.height, self.bits);
        let plural = if bits == 1 { "" } else { "s" };
        write!(f, "{}  {width}x{height}, {bits} bit{plural}", self.codec)?;
        if self.has_alpha {
            f.write_str(", with transparency")?;
        }
        let turn = match self.turn {
            Turn::None => "",
            Turn::Quarter => "turned by 90° clockwise",
            Turn::Half => "turned by 180°",
            Turn::ThreeQuarters => "turned by 90° counterclockwise",
        };
        match (self.is_mirrored, turn) {
            (false, "") => Ok(()),
            (false, turn) => write!(f, ", shown {turn}"),
            (true, "") => f.write_str(", shown mirrored"),
            (true, turn) => write!(f, ", shown mirrored, then {turn}"),
        }
    }
}

impl Source {
    /// One line about the whole file.
    fn write_summary(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_summary_as(f, &self.origin().name().to_string_lossy())
    }

    fn write_summary_as(&self, f: &mut fmt::Formatter<'_>, name: &str) -> fmt::Result {
        let format = self.format();
        let size = Size {
            length: self.length(),
            bytes: Some(self.size()),
        };
        write!(f, "{}  {format}", Plain(name))?;
        f.write_str(match (format, self.stored()) {
            (Format::Mp4 { fragmented } | Format::QuickTime { fragmented }, _) if fragmented => {
                ", fragmented"
            }
            (_, Stored::Wav(stored)) => match stored.signature {
                Signature::Rf64 => ", RF64",
                Signature::Bw64 => ", BW64",
                _ => "",
            },
            _ => "",
        })?;
        size.write(f)
    }

    /// One line for each track, or for each setup if there are more, in columns.
    fn write_tracks(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Track::write_rows(self.tracks(), f)
    }

    /// What is wrong or was left out.
    fn write_notes(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.coverage() {
            Coverage::Whole => {}
            Coverage::UpTo { at } if self.format() == Format::MpegTs => {
                writeln!(f, "read the first {at} bytes for program maps")?;
            }
            Coverage::UpTo { .. } => {
                writeln!(
                    f,
                    "the frames were not read: lengths and rates are what the file says"
                )?;
            }
            Coverage::Stopped(fault) => writeln!(f, "reading stopped at {fault}")?,
        }
        let (mut damaged, mut unread) = (0, 0);
        let mut not_read = String::new();
        let mut more = None;
        for note in self.notes() {
            match note {
                Note::More { count } => more = Some(count),
                Note::Damaged(fault) => {
                    damaged += 1;
                    if damaged <= LISTED {
                        writeln!(f, "damaged: {fault}")?;
                    }
                }
                Note::CutShort { missing } => {
                    writeln!(f, "cut short: the last {} are missing", Bytes(*missing))?;
                }
                Note::NotRead { name, at, count } => {
                    unread += 1;
                    if unread > LISTED {
                        continue;
                    }
                    let comma = if not_read.is_empty() { "" } else { ", " };
                    write!(not_read, "{comma}{name} at byte {at}")?;
                    if *count > 1 {
                        write!(not_read, " and {} more", count - 1)?;
                    }
                }
                Note::MissingProgramMaps { searched, count } => {
                    let plural = if *count == 1 { "" } else { "s" };
                    writeln!(
                        f,
                        "{count} program map{plural} missing in the first {searched} bytes"
                    )?;
                }
                Note::Animation => writeln!(
                    f,
                    "not read: the animation, only the image that programs without animations show"
                )?,
                Note::MoreFiles => {
                    writeln!(f, "not read: all files after the first in this one")?;
                }
                Note::NoEnd { track } => writeln!(
                    f,
                    "no end: track {track} does not say that it ends where it does, so some may be missing"
                )?,
                Note::Trailing { at } => {
                    writeln!(
                        f,
                        "not read: everything from byte {at}, where the file should end"
                    )?;
                }
            }
        }
        if damaged > LISTED {
            writeln!(f, "damaged: {} more", damaged - LISTED)?;
        }
        if unread > LISTED {
            write!(not_read, ", and {} other names", unread - LISTED)?;
        }
        if !not_read.is_empty() {
            writeln!(f, "not read: {not_read}")?;
        }
        if let Some(count) = more {
            writeln!(f, "damaged or not read: {count} more")?;
        }
        Ok(())
    }
}

impl crate::MpegTs {
    /// Show which track to choose for a program, even if several share one.
    fn write_programs(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let id = self.associations()[0].transport_stream_id();
        write!(f, "transport stream {id}")?;
        if let Some(pid) = self.network_pid() {
            write!(f, ", network PID {pid}")?;
        }
        writeln!(f)?;
        let mut programs = self.entries();
        for program in programs.by_ref().take(LISTED) {
            write!(f, "  program {}  map PID {}", program.number, program.pid)?;
            let Some(map) = self.map(program.number) else {
                writeln!(f, ", map missing")?;
                continue;
            };
            if let Some(pid) = map.pcr_pid() {
                write!(f, ", PCR PID {pid}")?;
            }
            let mut streams = map.streams();
            for stream in streams.by_ref().take(LISTED) {
                if let Some(index) = self.track_index(stream.pid) {
                    write!(f, ", track {index} PID {}", stream.pid)?;
                }
            }
            let more = streams.count();
            if more > 0 {
                write!(f, ", {more} more streams")?;
            }
            writeln!(f)?;
        }
        let more = programs.count();
        if more > 0 {
            writeln!(f, "  {more} more programs")?;
        }
        Ok(())
    }
}

/// The end of the line about a whole file: length, size, and what they make together.
struct Size {
    length: Option<Length>,
    bytes: Option<u64>,
}

impl Size {
    fn write(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let length = self.length.map(|length| length.span().to_duration());
        if let Some(length) = length {
            write!(f, "  {}", Time(length))?;
        }
        if let Some(bytes) = self.bytes {
            write!(f, "  {}", Bytes(bytes))?;
            if let Some(length) = length.filter(|length| !length.is_zero()) {
                #[expect(clippy::cast_precision_loss, reason = "a rate for people to read")]
                let bits = bytes as f64 * 8.0;
                write!(f, "  {:.0} kb/s", bits / length.as_secs_f64() / 1000.0)?;
            }
        }
        writeln!(f)
    }
}

impl<To> fmt::Display for Conversion<To> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = self.new.name().to_string_lossy();
        write!(f, "{}  {}", Plain(&name), self.kind())?;
        let size = Size {
            length: self.track().length,
            bytes: self.size(),
        };
        size.write(f)?;
        Track::write_rows(slice::from_ref(self.track()), f)?;
        f.write_str("converts ")?;
        self.from.write_range(self.range(), self.to_end, f)?;
        Caveat::write_all(self.caveats(), f)
    }
}

impl<To> fmt::Display for Thumbnail<To> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = self.new.name().to_string_lossy();
        let (width, height) = (self.width(), self.height());
        let bytes = Bytes(self.bytes().len() as u64);
        writeln!(
            f,
            "{}  {}  {width}x{height}  {bytes}",
            Plain(&name),
            self.image()
        )?;
        let from = self.from.name().to_string_lossy();
        write!(f, "shows {}", Plain(&from))?;
        let (at, instead_of) = match self.shown() {
            Shown::Video { at, instead_of, .. } => (Some(at), instead_of),
            Shown::Image => (None, None),
        };
        if let Some(at) = at {
            write!(f, " at {}", Time(at))?;
        }
        match instead_of {
            Some(asked) if at > Some(asked) => {
                let kind = if self.is_keyframe {
                    "keyframe"
                } else {
                    "picture"
                };
                write!(f, ", its first {kind}")?;
            }
            Some(asked) => write!(f, ", the last keyframe before {}", Time(asked))?,
            None => {}
        }
        writeln!(f)?;
        Caveat::write_all(self.caveats(), f)
    }
}

impl Origin {
    /// The rest of a line on what is taken of it.
    fn write_range(
        &self,
        range: Option<&Range<Duration>>,
        to_end: bool,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        write!(f, "{}", Plain(&self.name().to_string_lossy()))?;
        if let Some(range) = range {
            let end = if to_end { "its end at " } else { "" };
            write!(f, " from {} to {end}{}", Time(range.start), Time(range.end))?;
        }
        writeln!(f)
    }
}

impl<To> fmt::Display for Plan<To> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.describe_as(f, &self.result().origin().name().to_string_lossy())
    }
}

impl<To> Plan<To> {
    /// A DASH package has a total byte count but no single media filename.
    pub(crate) fn describe_as(&self, f: &mut fmt::Formatter<'_>, name: &str) -> fmt::Result {
        self.result().write_summary_as(f, name)?;
        self.result().write_tracks(f)?;
        self.write_origin(f)?;
        // Without a cut, what is hidden is what the source hides too.
        if self.range().is_some() {
            self.hidden()
                .iter()
                .try_for_each(|hidden| hidden.write(f))?;
        }
        Caveat::write_all(self.caveats(), f)
    }
}

impl Caveat {
    /// A line for each, but only for the first few silences and pauses, and one for everything that is not copied.
    fn write_all(all: &[Self], f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (not_copied, others): (Vec<_>, Vec<_>) = all
            .iter()
            .partition(|caveat| matches!(caveat, Self::NotCopied { .. }));
        let (mut silences, mut pauses) = (0, 0);
        for caveat in others {
            let count = match caveat {
                Self::Silence { .. } => &mut silences,
                Self::Pause { .. } => &mut pauses,
                _ => &mut 0,
            };
            *count += 1;
            if *count <= LISTED {
                writeln!(f, "{caveat}")?;
            }
        }
        for (name, count) in [("silence", silences), ("pause", pauses)] {
            if count > LISTED {
                writeln!(f, "{name}: {} more times", count - LISTED)?;
            }
        }
        let mut names = String::new();
        for caveat in not_copied.iter().take(LISTED) {
            let Self::NotCopied { name, count } = caveat else {
                continue;
            };
            let comma = if names.is_empty() { "" } else { ", " };
            write!(names, "{comma}{}", Plain::shortened(name))?;
            if *count > 1 {
                write!(names, " ({count} times)")?;
            }
        }
        if not_copied.len() > LISTED {
            write!(names, ", and {} other names", not_copied.len() - LISTED)?;
        }
        if names.is_empty() {
            Ok(())
        } else {
            writeln!(f, "not copied: {names}")
        }
    }
}

impl<To> Plan<To> {
    /// One line on what is taken of which file.
    fn write_origin(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tracks = self.tracks();
        let mixed = self.encodes_video() && tracks.len() > 1;
        let tracks = if mixed {
            write!(f, "encodes track {} and copies ", tracks[0])?;
            &tracks[1..]
        } else {
            f.write_str(if self.encodes_video() {
                "encodes "
            } else {
                "copies "
            })?;
            tracks
        };
        if mixed || tracks.len() < self.of_tracks {
            f.write_str(if tracks.len() == 1 {
                "track "
            } else {
                "tracks "
            })?;
            for (place, track) in tracks.iter().enumerate() {
                let before = match place {
                    0 => "",
                    _ if place + 1 == tracks.len() => " and ",
                    _ => ", ",
                };
                write!(f, "{before}{track}")?;
            }
            f.write_str(" of ")?;
        }
        self.from.write_range(self.range(), self.to_end, f)
    }
}

impl Hidden {
    /// One line, unless it is too little to be shown.
    fn write(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shown = |time: Duration| time >= Duration::from_micros(500);
        let before = shown(self.before).then(|| format!("{} before the start", Time(self.before)));
        let between = shown(self.between).then(|| format!("{} between edits", Time(self.between)));
        let after = shown(self.after).then(|| format!("{} after the end", Time(self.after)));
        let bytes = (self.bytes > 0).then(|| Bytes(self.bytes).to_string());
        let parts: Vec<_> = [before, between, after, bytes]
            .into_iter()
            .flatten()
            .collect();
        if parts.is_empty() {
            return Ok(());
        }
        writeln!(f, "hidden in track {}: {}", self.track, parts.join(", "))
    }
}

/// One line without its end.
impl fmt::Display for Caveat {
    #[expect(clippy::too_many_lines, reason = "each kind has its own words")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TransportStart { track, original, dts, pts } => write!(
                f,
                "track {track} starts decoding at {dts}/90000 s (was {}/{} s) and playing at {pts}/90000 s",
                original.ticks, original.clock.ticks_per_second(),
            ),
            Self::Damaged => f.write_str("damaged: what can't be read of the source is left out"),
            Self::Wider { before, after } => {
                f.write_str("wider: ")?;
                let parts = [(before, "starts", "earlier"), (after, "ends", "later")];
                let parts = parts.iter().filter(|(by, ..)| !by.is_zero());
                for (place, (by, what, how)) in parts.enumerate() {
                    let and = if place > 0 { " and " } else { "" };
                    write!(f, "{and}{what} {} {how}", Time(**by))?;
                }
                f.write_str(", for pictures that others depend on")
            }
            Self::LeftOut { track } => {
                write!(f, "left out: track {track}, which has nothing to copy then")
            }
            Self::Unsupported { track, codec } => write!(
                f,
                "left out: track {track}, as {codec} can't be moved to another kind of file yet"
            ),
            Self::StartsLate { track, by } => {
                write!(f, "starts late: the first {} of track {track} are missing", Time(*by))
            }
            Self::StartsEarly { track, by } => write!(
                f,
                "starts early: track {track} starts {} earlier, with pictures that others depend on",
                Time(*by)
            ),
            Self::Silence { at, length } => write!(
                f,
                "silence: {} at {}, for what is missing or damaged in the source",
                Time(*length),
                Time(*at)
            ),
            Self::Pause { at, length } => write!(
                f,
                "pause: {} at {}, where the source plays nothing either",
                Time(*length),
                Time(*at)
            ),
            Self::Overlaps {
                track,
                count,
                longest,
            } => write!(
                f,
                "overlaps: {count} in track {track} of up to {}, where only what comes first is kept",
                Time(*longest)
            ),
            Self::NotSound { track, kind } => write!(
                f,
                "left out: track {track} ({kind}), as the new file only has sound"
            ),
            Self::SampleSize { counted, stored } => write!(
                f,
                "sample size: {stored} bits, of which the source says that only {counted} count"
            ),
            Self::OtherSound => f.write_str(
                "other sound: it is not what the checksum in the source is of, though no frame is damaged",
            ),
            Self::CutShort { track } => {
                write!(
                    f,
                    "cut short: the last frames of track {track} are missing or damaged in the source"
                )
            }
            Self::MissingPicture { track } => write!(
                f,
                "missing picture: the one at that time is missing in track {track}, and this is another"
            ),
            Self::VideoDepth { track, bits: (y, c) } => write!(
                f,
                "track {track} was rounded from {y}-bit luma and {c}-bit chroma to 8 bits"
            ),
            Self::VideoTransferAssumed { track } => write!(
                f,
                "track {track} has no transfer function or chroma position, assuming BT.709 transfer for AV1"
            ),
            Self::Uncropped { track } => write!(
                f,
                "not cropped: track {track} has edges that are not to be shown, but not for a picture of this size"
            ),
            Self::DamagedPicture { track: Some(track) } => write!(
                f,
                "damaged picture: parts of it may be gray or from another one, as track {track} is damaged there"
            ),
            Self::DamagedPicture { track: None } => f.write_str(
                "damaged picture: parts of it may be gray or wrong, as the source is damaged",
            ),
            Self::UnknownColors => f.write_str(
                "colors assumed: what the image says of them is not known here in full, and the rest is taken for sRGB",
            ),
            Self::OnWhite => f.write_str(
                "on white: the image is transparent in places, which a JPEG file can't be",
            ),
            Self::ColorsAssumed {
                track,
                primaries,
                matrix,
            } => {
                let (unsaid, number) = match matrix {
                    Some(number) => ("how they are stored", Some(*number)),
                    None => ("which red, green and blue they are made of", *primaries),
                };
                let usual = if number == Some(1) {
                    "high definition (BT.709)"
                } else {
                    "standard definition (BT.601)"
                };
                write!(
                    f,
                    "colors assumed: track {track} does not say {unsaid}, and they are read as those of {usual}"
                )
            }
            Self::NoEnd { track } => write!(
                f,
                "no end: track {track} does not say that it ends where it does, so some may be missing"
            ),
            Self::NoKeyframe { track } => write!(
                f,
                "no keyframe: track {track} may start with frames that can't be decoded"
            ),
            Self::Disabled { track } => {
                write!(f, "not enabled: track {track}, which players may leave out")
            }
            Self::AudioEnd { track } => write!(
                f,
                "delayed sound: some players may trim the end of track {track} differently"
            ),
            Self::Gaps {
                track,
                count,
                longest,
            } => write!(
                f,
                "gaps: {count} in track {track} of up to {}, filled by the frames before",
                Time(longest.to_duration())
            ),
            Self::AnotherFile { at } => {
                write!(f, "left out: another file in this one, which starts at byte {at}")
            }
            Self::Trailing { at } => write!(
                f,
                "left out: everything from byte {at}, where the source should end"
            ),
            Self::SetupInFrames { track } => write!(
                f,
                "setup in frames: track {track} has what a decoder starts with between its frames, where some players don't look"
            ),
            Self::RangeAssumed { track } => write!(
                f,
                "color range assumed: track {track} does not say whether it is limited or full, and the new file says limited"
            ),
            Self::Concealed { track, length } => write!(
                f,
                "made up: {} in track {track}, where frames have no sound in them and the decoder goes on from what was before",
                Time(*length)
            ),
            Self::Clipped { track, count } => write!(
                f,
                "too loud: {count} samples in track {track} are louder than the new file has numbers for, and are as loud as can be"
            ),
            Self::Resampled { track, from, to } => write!(
                f,
                "resampled track {track} from {from} Hz to {to} Hz, limiting any peaks above full scale"
            ),
            Self::SpeakersAssumed { track } => write!(
                f,
                "speakers assumed: track {track} does not say which its channels are for, and the new file plays them on the usual ones"
            ),
            Self::Incomplete { track } => write!(
                f,
                "incomplete: track {track} is put together from tracks that are left out"
            ),
            Self::TagsMoved => f.write_str(
                "tags moved: those between frames are all at the start, and no longer say from when they hold",
            ),
            Self::More { count } => {
                write!(f, "more: {count} other things are damaged or not copied")
            }
            Self::NotCopied { name, count } => {
                write!(f, "not copied: {} ({count})", Plain::shortened(name))
            }
            Self::Outdated { name } => {
                let what = match &name[..] {
                    "chpl" => "the list of chapters",
                    "iTunSMPB" => "a tag on where sound starts and ends",
                    "tmcd" => "the time code",
                    "hint" => "a track of hints for streaming",
                    _ => "something",
                };
                write!(
                    f,
                    "outdated: {what} ({name}) is copied and still about the source"
                )
            }
        }
    }
}

/// How many columns the list of tracks has.
const COLUMNS: usize = 7;

impl Track {
    /// One line for each, or for each setup if there are more, in columns.
    fn write_rows(tracks: &[Self], f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rows: Vec<_> = tracks.iter().flat_map(Track::rows).collect();
        let width = |column: usize| rows.iter().map(|row| row[column].chars().count()).max();
        let widths: [_; COLUMNS] = std::array::from_fn(|column| width(column).unwrap_or(0));
        for row in &rows {
            let mut line = String::new();
            for (cell, width) in row.iter().zip(widths).filter(|&(_, width)| width > 0) {
                write!(line, "  {cell:width$}")?;
            }
            writeln!(f, "{}", line.trim_end())?;
        }
        Ok(())
    }

    /// The track's line, and one more for each further setup.
    fn rows(&self) -> Vec<[String; COLUMNS]> {
        let plain = |text: &Option<String>| Plain::shortened(text.as_deref().unwrap_or_default());
        let mut setups = self
            .setups
            .iter()
            .map(|setup| (setup.name(), setup.details()));
        let (codec, details) = setups.next().unwrap_or_default();
        let details = [Some(details), self.frame_rate.and_then(FrameRate::text)];
        let details: Vec<_> = details
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .collect();
        let mut rows = vec![[
            self.index.to_string(),
            self.kind.to_string(),
            codec,
            details.join(", "),
            self.when(),
            plain(&self.language),
            plain(&self.name),
        ]];
        rows.extend(setups.map(|(codec, details)| {
            let empty = String::new;
            [empty(), empty(), codec, details, empty(), empty(), empty()]
        }));
        rows
    }
}

impl Track {
    /// How long it plays, and from when if that is not zero.
    fn when(&self) -> String {
        let Some(length) = self.length else {
            return String::new();
        };
        let length = Time(length.span().to_duration());
        let start = self.start.map_or(0, Moment::nanoseconds);
        let sign = if start < 0 { "-" } else { "" };
        let after = u64::try_from(start.unsigned_abs()).map_or(Duration::MAX, Duration::from_nanos);
        if after < Duration::from_micros(500) {
            length.to_string()
        } else {
            format!("{length} from {sign}{}", Time(after))
        }
    }
}

impl FrameRate {
    fn text(self) -> Option<String> {
        let rate = format!("{:.3}", self.per_second()?);
        let rate = rate.trim_end_matches('0').trim_end_matches('.');
        let average = match self {
            Self::Declared(_) | Self::Constant(_) => "",
            Self::Varying { .. } => " on average",
        };
        Some(format!("{rate} fps{average}"))
    }
}

impl Setup {
    /// The codec and whatever keeps its frames from being used as they are.
    fn name(&self) -> String {
        let codec = match self.codec {
            Codec::Other => Plain::shortened(&self.stored_name),
            codec => codec.to_string(),
        };
        let packing = match self.packing {
            Packing::Whole | Packing::Stripped(_) => "",
            Packing::Zlib => ", in zlib",
            Packing::Encrypted => ", encrypted",
            Packing::Unknown => ", packed in an unknown way",
        };
        let place = if self.external {
            ", in another file"
        } else {
            ""
        };
        format!("{codec}{packing}{place}")
    }

    /// Picture size, or sample rate and channels.
    fn details(&self) -> String {
        if let Some(Picture {
            width,
            height,
            alpha_mode,
        }) = self.picture
        {
            return match alpha_mode {
                None | Some(0) => format!("{width}x{height}"),
                Some(1) => format!("{width}x{height}, alpha"),
                Some(mode) => format!("{width}x{height}, unknown alpha mode {mode}"),
            };
        }
        let Some(Sound {
            rate,
            channels,
            bits,
        }) = self.sound
        else {
            return String::new();
        };
        let plural = if channels == 1 { "" } else { "s" };
        let rate = rate.map_or_else(String::new, |rate| format!("{rate} Hz, "));
        let bits = bits.map_or_else(String::new, |bits| format!(", {bits} bits"));
        format!("{rate}{channels} channel{plural}{bits}")
    }
}

/// Hours, minutes, seconds and thousandths. Hours are left out if there are none.
pub(crate) struct Time(pub(crate) Duration);

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rounded = self.0.saturating_add(Duration::from_micros(500));
        let (seconds, thousandths) = (rounded.as_secs(), rounded.subsec_millis());
        let (minutes, seconds) = (seconds / 60, seconds % 60);
        let (hours, minutes) = (minutes / 60, minutes % 60);
        if hours > 0 {
            write!(f, "{hours}:{minutes:02}:{seconds:02}.{thousandths:03}")
        } else {
            write!(f, "{minutes}:{seconds:02}.{thousandths:03}")
        }
    }
}

/// A size in the largest unit that fits, in steps of 1000.
pub(crate) struct Bytes(pub(crate) u64);

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 < 1000 {
            return write!(f, "{} bytes", self.0);
        }
        #[expect(clippy::cast_precision_loss, reason = "one digit is kept")]
        let mut size = self.0 as f64 / 1000.0;
        let mut unit = "kB";
        for larger in ["MB", "GB", "TB"] {
            // 999.95 would be shown as 1000.0.
            if size < 999.95 {
                break;
            }
            size /= 1000.0;
            unit = larger;
        }
        write!(f, "{size:.1} {unit}")
    }
}

/// Characters to show of a text from a file. Some files hold thousands.
const SHOWN: usize = 80;

/// Text that someone else chose, such as the name of a track, for showing to people. Whatever could
/// control a terminal, end the line or turn the order of the text around is shown as its number:
///
/// ```
/// assert_eq!(media::Plain("a\u{1B}[2J").to_string(), r"a\u{1b}[2J");
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Plain<'a>(pub &'a str);

impl Plain<'_> {
    /// Whether `character` is shown as its number.
    #[must_use]
    pub const fn escapes(character: char) -> bool {
        character.is_control()
            || matches!(
                character,
                '\u{61C}' | '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )
    }

    /// `text` in one line of a table.
    fn shortened(text: &str) -> String {
        let (shown, more) = match text.char_indices().nth(SHOWN) {
            Some((end, _)) => (&text[..end], "…"),
            None => (text, ""),
        };
        format!("{}{more}", Plain(shown))
    }
}

impl fmt::Display for Plain<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for character in self.0.chars() {
            if Self::escapes(character) {
                write!(f, "{}", character.escape_unicode())?;
            } else {
                f.write_char(character)?;
            }
        }
        Ok(())
    }
}
