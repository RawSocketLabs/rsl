//! A new MP4 file made of a Matroska or `WebM` one.
//!
//! The source is looked at as the MP4 file that it would become: every frame has the exact time that Matroska
//! rounded, and edits say when each track is on. From there on, a cut is the same as in a file that was one from
//! the start.

mod coding;
mod look;
mod sets;
mod times;

use std::mem;
use std::num::NonZeroU32;
use std::time::Duration;

use media_isobmff::{Code, NewTrack, WriteError as Mp4Error};
use media_matroska::{
    Block, Element, Event, Id, Info, Language, Track as MatroskaTrack, WriteError,
};
use media_types::{Clock, Packing};

use self::coding::{Coded, Seen, Sounding};
use self::look::Look;
use self::sets::{Avc, Search};
use self::times::{Frame, Rhythm, Timeline};
use super::packets::{Made, Packets};
use super::{Finish, Header, Splice, Spliced, Strand};
use crate::hevc::{Facts, Headers};
use crate::input::Input;
use crate::language;
use crate::note::{Note, Notes};
use crate::remux::Remuxed;
use crate::scan::Scan;
use crate::{Caveat, Codec, ErrorKind, Kind, Matroska, Refusal, Source};

/// Most frames that are kept in memory, at about a gigabyte.
const MOST: usize = (1 << 30) / (size_of::<Frame>() + size_of::<Made>());

/// A Matroska or `WebM` file as the source of an MP4 one.
pub(crate) struct FromMatroska<'a> {
    pub(crate) source: &'a Source,
    pub(crate) stored: &'a Matroska,
}

/// What was found of a track.
struct Strip<'a> {
    track: &'a MatroskaTrack,

    /// Whether it is to be in the new file. The others still say when the file starts and where it is cut.
    is_wanted: bool,

    /// How long its frames are, if it is sound and that can be told.
    sounding: Option<Sounding>,

    frames: Vec<Frame>,

    seen: Seen,

    /// Looks for parameter sets in the frames, until some are found.
    search: Option<Search>,

    /// HEVC access points and in-band parameter sets, even on omitted tracks.
    hevc: Option<Headers>,

    /// Packet numbers that may carry HEVC parameter set replacements.
    sets_at: Vec<usize>,

    /// How much of the first frame is not to be heard, in nanoseconds.
    cut_before: u64,

    /// How much of the last one, and the offset of its block, if that is any.
    cut_after: Option<(u64, u64)>,

    /// A trim or an extension that a copied audio track would lose.
    loses_sound: bool,
}

/// All that was found.
struct Found<'a> {
    strips: Vec<Strip<'a>>,

    /// How many frames they have together.
    count: usize,

    notes: Notes,

    /// Where the source goes on after its proper end.
    trailing: Option<u64>,
}

/// A Matroska or `WebM` file with the exact times that an MP4 one has.
pub(crate) struct LaidOut<'a> {
    strips: Vec<Strip<'a>>,

    /// When the frames of each are on.
    timelines: Vec<Timeline>,

    pub(crate) notes: Notes,

    /// Where the source goes on after its proper end.
    pub(crate) trailing: Option<u64>,
}

impl LaidOut<'_> {
    /// Where to recover in-band HEVC parameter sets when seeking.
    pub(crate) fn sets_at(&self, index: usize) -> &[usize] {
        &self.strips[index].sets_at
    }

    /// The same as the source of a new file. `source` is what it was made of.
    pub(crate) fn splice<'a>(&'a self, source: &'a Source) -> Splice<'a> {
        let strands = self.timelines.iter().zip(&self.strips);
        let strands = strands.map(|(timeline, strip)| Strand {
            timing: &timeline.timing,
            enabled: strip.track.enabled,
            packets: Packets::Made(strip.track.index, &timeline.made),
            unheard: 0,
        });
        Splice::of_made(strands.collect(), source.tracks(), source.size())
    }
}

impl<'a> FromMatroska<'a> {
    /// Works out a file with the tracks that have these indices. If a `range` is given, only what plays in
    /// that.
    pub(crate) fn run<T>(
        &self,
        indices: &[u32],
        range: Option<(Duration, Option<Duration>)>,
        fragments: Option<Duration>,
        file: Input<'_>,
        finish: Finish<T>,
    ) -> Result<(Remuxed, T), ErrorKind> {
        let track = |index: u32| &self.stored.tracks[index as usize];
        let is_movable = |&index: &u32| matches!(self.kind(index), Kind::Video | Kind::Audio);
        let (indices, others): (Vec<_>, Vec<_>) = indices.iter().copied().partition(is_movable);
        if let (true, Some(&other)) = (indices.is_empty(), others.first()) {
            let codec = Refusal::Codec(Coded::name(track(other)));
            return Err(ErrorKind::refused(Some(other), codec));
        }
        self.check_tracks(&indices)?;

        let mut found = self.find(&indices, file, |_| Ok(()))?;

        // A seek can replay earlier sets. A copied file must include
        // the packets that carried them, even before the visible edit.
        if range.is_some() || fragments.is_some() {
            for strip in &mut found.strips {
                for frame in &mut strip.frames {
                    frame.key &= !frame.hevc.needs_earlier;
                }
            }
        }
        let mut laid_out = found.lay_out()?;
        let mut caveats = Vec::new();
        let has_frames = |&index: &u32| !laid_out.timelines[index as usize].made.is_empty();
        let (kept, empty): (Vec<_>, Vec<_>) = indices.iter().copied().partition(has_frames);
        if kept.is_empty() {
            return Err(ErrorKind::NoFrames);
        }
        let header = self.header(&mut laid_out, &kept, &mut caveats)?;
        let splice = laid_out.splice(self.source);
        let cut = splice.asked(range)?;
        let (
            Spliced {
                written,
                tracks,
                cut,
                hidden,
                caveats: of_splice,
                ..
            },
            segments,
        ) = splice.run(&kept, cut, &header, fragments, finish)?;
        let range = cut.map(|cut| splice.range(cut, &tracks)).transpose()?;
        let (range, to_end) = range.unzip();

        let trailing = laid_out.trailing;
        let notes = laid_out.notes.finish();
        let is_damaged = notes.iter().any(|note| matches!(note, Note::Damaged(_)));
        let mut all = Vec::new();
        if is_damaged || self.source.is_damaged() {
            all.push(Caveat::Damaged);
        }
        all.extend(of_splice);
        all.extend(empty.iter().map(|&track| Caveat::LeftOut { track }));
        all.extend(others.iter().map(|&index| Caveat::Unsupported {
            track: index,
            codec: Coded::name(track(index)),
        }));
        all.extend(caveats);
        all.extend(trailing.map(|at| Caveat::Trailing { at }));
        all.extend(notes.into_iter().filter_map(Note::lost));
        Ok((
            Remuxed {
                output: written.into(),
                tracks,
                range,
                to_end: to_end.unwrap_or(false),
                hidden,
                caveats: all,
            },
            segments,
        ))
    }

    /// Build only the headers that are to be copied. The new video track
    /// supplies its own header when encoding.
    fn header(
        &self,
        layout: &mut LaidOut<'_>,
        kept: &[u32],
        caveats: &mut Vec<Caveat>,
    ) -> Result<Header<'static>, ErrorKind> {
        let mut tracks = vec![None; layout.timelines.len()];
        for &index in kept {
            let strip = &layout.strips[index as usize];
            let clock = layout.timelines[index as usize].timing.clock;
            let new = strip.describe(clock, &mut layout.notes, caveats);
            let mut new = new.map_err(|reason| ErrorKind::refused(Some(index), reason))?;
            new.enabled = strip.track.enabled && self.is_chosen(index, kept);
            tracks[index as usize] = Some(new);
        }
        Ok(Header::Made(tracks))
    }

    /// Check the codec and packing before interpreting any block as a known frame.
    pub(crate) fn check_tracks(&self, indices: &[u32]) -> Result<(), ErrorKind> {
        for &index in indices {
            Strip::check(&self.stored.tracks[index as usize])
                .map_err(|reason| ErrorKind::refused(Some(index), reason))?;
        }
        Ok(())
    }

    /// With new video the audible part of every requested track must survive.
    pub(crate) fn audio_header(
        &self,
        layout: &mut LaidOut<'_>,
        kept: &[u32],
        caveats: &mut Vec<Caveat>,
    ) -> Result<Header<'static>, ErrorKind> {
        for &index in kept {
            let strip = &layout.strips[index as usize];
            if strip.loses_sound {
                return Err(ErrorKind::refused(Some(index), Refusal::AudioTiming));
            }
        }
        let header = self.header(layout, kept, caveats)?;
        caveats.extend(layout.trailing.map(|at| Caveat::Trailing { at }));
        caveats.extend(
            mem::take(&mut layout.notes)
                .finish()
                .into_iter()
                .filter_map(Note::lost),
        );
        Ok(header)
    }

    /// Goes through all of the source, and works out when each frame is on. The tracks with these indices are to be
    /// in the new file, so nothing may be left open about them.
    pub(crate) fn lay_out(
        &self,
        wanted: &[u32],
        file: Input<'_>,
    ) -> Result<LaidOut<'a>, ErrorKind> {
        self.lay_out_with(wanted, file, |_| Ok(()))
    }

    /// Also keep what a particular use needs from blocks in decoding order.
    pub(crate) fn lay_out_with(
        &self,
        wanted: &[u32],
        file: Input<'_>,
        visit: impl FnMut(&Block) -> Result<(), ErrorKind>,
    ) -> Result<LaidOut<'a>, ErrorKind> {
        self.find(wanted, file, visit)?.lay_out()
    }

    fn kind(&self, index: u32) -> Kind {
        self.source.tracks()[index as usize].kind
    }

    /// Whether a player should choose this track of those that are `kept`, unless it is told otherwise. MP4 has
    /// only one way to say that it should not.
    fn is_chosen(&self, index: u32, kept: &[u32]) -> bool {
        let is_default = |index: u32| {
            let track = &self.stored.tracks[index as usize];
            track.enabled && track.default
        };
        let mut like = kept.iter().copied();
        is_default(index)
            || !like.any(|other| self.kind(other) == self.kind(index) && is_default(other))
    }

    /// Goes through all of the source.
    fn find(
        &self,
        wanted: &[u32],
        file: Input<'_>,
        mut visit: impl FnMut(&Block) -> Result<(), ErrorKind>,
    ) -> Result<Found<'a>, ErrorKind> {
        let strips = self.stored.tracks.iter();
        let strips = strips.map(|track| Strip::new(track, wanted.contains(&track.index)));
        let mut found = Found {
            strips: strips.collect(),
            count: 0,
            notes: Notes::default(),
            trailing: None,
        };
        found.info(&self.stored.info);
        for &index in wanted {
            found.track(&self.stored.tracks[index as usize]);
        }
        let mut scan = Scan::new(file);
        while let Some(event) = scan.next()? {
            match event {
                Event::Block(block) => {
                    found.block(&block, &mut scan.source)?;
                    visit(&block)?;
                }
                Event::Element(element) => found.notes.element(&element),
                Event::Damaged(fault) => found.notes.damaged(fault.into()),
                Event::Trailing(at) => found.trailing = Some(at),
                // The others were read when the file was opened.
                _ => {}
            }
        }
        Ok(found)
    }
}

impl<'a> Found<'a> {
    /// Turn collected frames into track timelines, consuming the frame lists.
    fn lay_out(mut self) -> Result<LaidOut<'a>, ErrorKind> {
        let times = self.strips.iter().filter_map(Strip::earliest);
        let zero = times.min().ok_or(ErrorKind::NoFrames)?;
        let mut timelines = Vec::with_capacity(self.strips.len());
        for strip in &mut self.strips {
            let timeline = strip.timeline(zero);
            timelines.push(if strip.is_wanted {
                timeline.map_err(|kind| kind.of_track(strip.track.index))?
            } else {
                timeline.unwrap_or_else(|_| Timeline::empty())
            });
        }
        Ok(LaidOut {
            strips: self.strips,
            timelines,
            notes: self.notes,
            trailing: self.trailing,
        })
    }

    /// Notes what the new file does not say of all of it.
    fn info(&mut self, info: &Info) {
        /// When the file was made.
        const DATE: u32 = 0x4461;

        if info.title.is_some() {
            self.lost(Id::TITLE, info.element.at);
        }
        for element in &info.other {
            match element.id {
                // They tell files apart, and this is another one.
                Id::SEGMENT_UUID | Id::SEGMENT_FILENAME => {}
                id if id.get() == DATE => {
                    self.notes.not_read("DateUTC".into(), element.at);
                }
                _ => self.notes.element(element),
            }
        }
    }

    /// Notes what it does not say of a track, as far as this crate does not know what it means.
    fn track(&mut self, track: &MatroskaTrack) {
        /// Those that only say how the blocks are stored, or what the frames say too: `FlagLacing`, `MinCache`,
        /// `MaxCache`, `MaxBlockAdditionID`, `CodecDecodeAll`, `FlagInterlaced`, `FieldOrder`, `BitsPerChannel`,
        /// `ChromaSubsamplingHorz` and `Vert`, and `CodecName`.
        const PLAIN: [u32; 11] = [
            0x9C, 0x6DE7, 0x6DF8, 0x55EE, 0xAA, 0x9A, 0x9D, 0x55B2, 0x55B3, 0x55B4, 0x25_8688,
        ];
        let named = |element: &&Element| !PLAIN.contains(&element.id.get());
        for element in track.other.iter().filter(named) {
            self.notes.element(element);
        }
        if track.video.is_some_and(|video| video.alpha_mode != 0) {
            self.lost(Id::ALPHA_MODE, track.element.at);
        }
        if track.forced {
            self.lost(Id::FLAG_FORCED, track.element.at);
        }
    }

    fn lost(&mut self, id: Id, at: u64) {
        self.notes.not_read(id.to_string(), at);
    }

    fn block(&mut self, block: &Block, source: &mut Input<'_>) -> Result<(), ErrorKind> {
        let at = block.element.at;
        // The file had fewer tracks when it was opened.
        let strip = self.strips.get_mut(block.track as usize);
        let strip = strip.ok_or(ErrorKind::Changed)?;
        let refused = |reason: WriteError| ErrorKind::refused(Some(block.track), reason);
        if strip.is_wanted {
            if block.pts.is_none() {
                return Err(refused(WriteError::ScaledTrack));
            }
            for element in &block.other {
                match element.id {
                    Id::CODEC_STATE => return Err(refused(WriteError::CodecState)),
                    // An MP4 file says which frames are keyframes, and no more.
                    Id::REFERENCE_BLOCK | Id::REFERENCE_PRIORITY => {}
                    _ => self.notes.element(element),
                }
            }
            strip.loses_sound |=
                block.invisible || block.other.iter().any(|e| e.id == Id::BLOCK_ADDITIONS);
            if block.invisible {
                self.notes.not_read("marks of invisible frames".into(), at);
            }
        }
        for packet in block.packets() {
            self.count += 1;
            if self.count > MOST {
                return Err(ErrorKind::refused(None, WriteError::TooMany(Id::BLOCK)));
            }
            let is_first = strip.frames.is_empty();
            // Only the first and the last frame can be heard in part.
            let mut odd = strip.cut_after.take().map(|(_, at)| at);
            if strip.is_sound() {
                if packet.discard.start > 0 && !is_first {
                    odd = odd.or(Some(at));
                } else if is_first {
                    strip.cut_before = packet.discard.start;
                }
                let end = packet.discard.end;
                strip.cut_after = (end > 0).then_some((end, at));
            } else if packet.discard.start > 0 || packet.discard.end > 0 {
                odd = Some(at);
            }
            if let Some(at) = odd.filter(|_| strip.is_wanted) {
                strip.loses_sound = true;
                self.notes.not_read(Id::DISCARD_PADDING.to_string(), at);
            }

            let range = packet.payload.ranges().next().unwrap_or_default();
            let Ok(len) = u32::try_from(range.end - range.start) else {
                if strip.is_wanted {
                    let reason = Mp4Error::TooLarge(Code(*b"stsz"));
                    return Err(ErrorKind::refused(Some(block.track), reason));
                }
                continue;
            };
            let mut frame = Frame {
                at: range.start,
                len,
                pts: packet.pts,
                length: packet.duration,
                samples: None,
                before: None,
                key: packet.key,
                invisible: block.invisible,
                hevc: Facts::default(),
            };
            strip.look_into(&mut frame, source)?;
            strip.frames.push(frame);
        }
        Ok(())
    }
}

impl<'a> Strip<'a> {
    fn new(track: &'a MatroskaTrack, is_wanted: bool) -> Self {
        let setup = track.setup();
        let setup = setup.as_deref().unwrap_or_default();
        let (search, hevc) = match Codec::of_matroska(&track.codec) {
            Codec::H264 if is_wanted => (Avc::of(setup).map(|avc| avc.search()), None),
            Codec::H265 => (None, Headers::new(setup)),
            _ => (None, None),
        };
        Self {
            track,
            is_wanted,
            sounding: Sounding::of(track),
            frames: Vec::new(),
            seen: Seen::default(),
            search,
            hevc,
            sets_at: Vec::new(),
            cut_before: 0,
            cut_after: None,
            loses_sound: false,
        }
    }

    /// Whether the frames of `track` can be copied at all.
    fn check(track: &MatroskaTrack) -> Result<(), Refusal> {
        match track.timing.packing {
            Packing::Whole => {}
            Packing::Encrypted => return Err(Refusal::Encrypted),
            _ => return Err(Refusal::Packed),
        }
        if Coded::is_known(Codec::of_matroska(&track.codec)) {
            Ok(())
        } else {
            Err(Refusal::Codec(Coded::name(track)))
        }
    }

    const fn is_sound(&self) -> bool {
        self.track.audio.is_some()
    }

    /// Reads what is needed of the start of a frame.
    fn look_into(&mut self, frame: &mut Frame, source: &mut Input<'_>) -> Result<(), ErrorKind> {
        let end = frame.at + u64::from(frame.len);
        let packing = &self.track.timing.packing;
        if let Some(hevc) = &mut self.hevc {
            let facts = hevc.inspect(source, frame.at..end, packing)?;
            frame.hevc = facts;
            frame.hevc.suppressed |= frame.invisible;
            self.seen.has_sets |= facts.sets;
            if self.is_wanted && facts.sets {
                self.sets_at.push(self.frames.len());
            }
        }
        if *packing != Packing::Whole || end > source.len {
            return Ok(());
        }
        if self.seen.first.is_empty() && (frame.key || self.is_sound()) {
            let enough = end.min(frame.at + Coded::ENOUGH);
            self.seen.first = source.get(frame.at..enough)?.to_vec();
        }
        if let Some(sounding) = &self.sounding {
            let enough = end.min(frame.at + Sounding::ENOUGH);
            (frame.samples, frame.before) =
                sounding.count(source.get(frame.at..enough)?, frame.len);
            let known = self.seen.shortest.into_iter().chain(frame.samples);
            self.seen.shortest = known.min();
        }
        if let Some(search) = &self.search
            && search.inspect(frame.at..end, source)?
        {
            self.seen.has_sets = true;
            self.search = None;
        }
        Ok(())
    }

    /// Nanoseconds from one frame to the next, on average.
    fn apart(&self) -> Option<u64> {
        let latest = self.frames.iter().filter_map(|frame| frame.pts).max()?;
        let steps = u64::try_from(self.frames.len()).ok()?.checked_sub(1)?;
        latest.abs_diff(self.earliest()?).checked_div(steps)
    }

    fn earliest(&self) -> Option<i64> {
        self.frames
            .iter()
            .filter(|frame| !frame.hevc.suppressed)
            .filter_map(|frame| frame.pts)
            .min()
    }

    /// When it is on, if the file starts at `zero`. The frames are no longer needed after that.
    fn timeline(&mut self, zero: i64) -> Result<Timeline, ErrorKind> {
        self.seen.apart = self.apart();
        let frames = mem::take(&mut self.frames);
        let stored = &self.track.timing;
        if frames.is_empty() {
            return Ok(Timeline::empty());
        }
        let refused = |reason: Refusal| ErrorKind::refused(None, reason);
        if let Some(sounding) = &self.sounding {
            let rate = sounding
                .rate(&self.seen.first)
                .filter(|_| frames.iter().any(|frame| frame.samples.is_some()));
            if let Some(rate) = rate {
                let rhythm = Rhythm {
                    clock: Clock::per_second(rate),
                    longest: sounding.longest(),
                    skip: sounding.skip,
                    cut_before: self.cut_before,
                    cut_after: self.cut_after.map_or(0, |(end, _)| end),
                };
                let timeline = Timeline::of_sound(&frames, rhythm, stored, zero)
                    .ok_or(ErrorKind::TimeRange)?;
                if self.is_wanted {
                    self.loses_sound |= !timeline.preserves_sound(&frames, stored.grain);
                }
                return Ok(timeline);
            }
        }
        if self.is_wanted && self.is_sound() {
            let codec = Codec::of_matroska(&self.track.codec);
            return Err(refused(Refusal::Setup(codec.to_string())));
        }
        if frames.iter().any(|frame| frame.pts.is_none()) {
            return Err(refused(Mp4Error::Untimed.into()));
        }
        let timeline = Timeline::of_pictures(&frames, stored, stored.delay, zero);
        timeline.ok_or(ErrorKind::TimeRange)
    }

    /// Says what an MP4 file is to say of it.
    fn describe(
        &self,
        clock: Clock,
        notes: &mut Notes,
        caveats: &mut Vec<Caveat>,
    ) -> Result<NewTrack, Refusal> {
        let track = self.track;
        let mut coded = Coded::of(track, &self.seen)?;
        if self.seen.has_sets {
            caveats.push(Caveat::SetupInFrames { track: track.index });
        }
        let mut lost = mem::take(&mut coded.lost);
        let mut look = None;
        if let Some(video) = &track.video {
            let found = Look::of(video, coded.is_full, &mut coded.entry);
            let mut found = found.ok_or_else(|| Refusal::Setup("video".into()))?;
            lost.append(&mut found.lost);
            if found.is_range_assumed {
                caveats.push(Caveat::RangeAssumed { track: track.index });
            }
            look = Some(found);
        }
        let id = NonZeroU32::MIN.saturating_add(track.index);
        let mut new = NewTrack::new(id, clock, coded.entry);
        new.preroll = coded.preroll;
        if let Some(look) = look {
            look.place(&mut new);
        }
        let language = language::to_mp4(&track.language);
        // MP4 has no room for the country in `fre-ca`.
        let has_more = matches!(&track.language, Language::Matroska(code) if code.contains('-'));
        if language.is_none() || has_more {
            lost.push(match track.language {
                Language::Bcp47(_) => Id::LANGUAGE_BCP_47,
                _ => Id::LANGUAGE,
            });
        }
        if let Some(language) = language {
            new.language = language;
        }
        if let Some(name) = &track.name {
            let name = name.split('\0').next();
            new.name = name.unwrap_or_default().into();
        }
        for id in lost {
            notes.not_read(id.to_string(), track.element.at);
        }
        Ok(new)
    }
}
