//! Picture order, reference marking and output (8.3.1, 8.3.2 and C.5.2).

use alloc::{collections::VecDeque, sync::Arc, vec::Vec};
use media_picture::{Frame, Picture, Sample};

use super::Shown;
use super::access::Access;
use super::history::History;
use super::map::Motion;
use super::segments::Pending;
use crate::{Error, Ordering, Prediction, References, Segment, SequenceSet, Unit};

/// Picture identity in the set used to predict one picture. The same
/// picture may become long-term in a later set.
#[derive(Clone, Copy, Default)]
pub(super) struct Identity {
    /// Full signed picture order count.
    pub(super) poc: i32,

    /// Long-term references do not undergo temporal scaling.
    pub(super) long: bool,
}

/// Restrictions on later references to a decoded picture (8.3.2).
#[derive(Clone, Copy, Default)]
struct Source {
    /// Slice NAL unit type including leading and sublayer distinctions.
    number: u8,

    /// Temporal sublayer of the reference.
    temporal: u8,

    /// Picture order count of this picture's random access point.
    anchor: i32,

    /// Lowest temporal sublayer that may still use this picture.
    minimum: u8,
}

impl Source {
    fn check(self, prior: Self) -> Result<(), Error> {
        // Leading RADL pictures cannot depend on skipped RASL
        // pictures or on anything before the random access point.
        if matches!(self.number, 6 | 7)
            && (matches!(prior.number, 8 | 9) || prior.anchor != self.anchor)
        {
            return Err(Error::Value("RADL reference"));
        }
        if (matches!(self.number, 4 | 5) && prior.temporal == self.temporal)
            || self.temporal < prior.minimum
        {
            return Err(Error::Value("reference temporal sublayer"));
        }
        Ok(())
    }
}

/// A picture kept for prediction, display, or both.
pub(super) struct Stored {
    /// Picture order count and current reference class.
    pub(super) id: Identity,

    /// Samples after in-loop filtering and the original time.
    pub(super) shown: Shown,

    /// References available to the slices that decoded this picture.
    pub(super) origins: [Identity; 16],

    /// Motion of the top-left 4×4 block in each 16×16 region.
    pub(super) field: Vec<Motion>,

    /// A temporal-zero picture with prediction disabled forbids
    /// selecting these vectors in subsequent pictures (7.4.7.1).
    pub(super) motion_allowed: bool,

    /// Reference restrictions for this picture.
    source: Source,

    /// The picture is still marked for reference.
    reference: bool,

    /// Latency count while waiting for display.
    latency: Option<u64>,

    /// The same allocation is charged to the output queue.
    queued: bool,
}

/// A BLA or initial CRA generates unavailable pictures (8.3.3.1).
/// Retain their identities through reference marking. No displayed
/// picture can use their samples, but their counts can make a later
/// long-term reference ambiguous (7.4.7.1).
#[derive(Default)]
struct Unavailable {
    /// At most fifteen RPS entries plus a skipped RASL. Generated counts
    /// can lie outside the signed range of coded picture order counts.
    values: [i64; 16],

    /// Short-term prefix, followed by pictures marked long term.
    short: usize,

    /// Number of populated entries.
    len: usize,
}

impl Unavailable {
    fn push(&mut self, value: i64) {
        self.values[self.len] = value;
        self.len += 1;
    }

    fn counts(&self) -> impl Iterator<Item = i64> + '_ {
        self.values[..self.len].iter().copied()
    }
}

/// Once a picture is bumped, its samples belong to the queue until the
/// caller takes them. Only entries still used for prediction stay here.
#[derive(Default)]
pub(super) struct Buffer {
    /// At most sixteen pictures, in decoding order.
    pictures: Vec<Stored>,

    /// Generated and skipped pictures still marked for reference.
    unavailable: Unavailable,

    /// Output in display order, including any undrained prior sequences.
    ready: VecDeque<Shown>,

    /// Sample storage charged to the queue.
    queued: u64,

    /// Order count of the last eligible temporal-zero picture.
    previous: Option<i32>,

    /// Associated random access point in this sequence.
    anchor: i32,

    /// Order count most recently released from this sequence.
    last_output: Option<i32>,

    /// Sequence constraints independent of the stored pictures.
    pub(super) history: History,

    /// Leading pictures allowed at the current random access point.
    pub(super) access: Access,
}

/// State derived once from the first slice and shared across segments.
pub(super) struct Order {
    /// Full picture order count.
    poc: i32,

    /// Highest decoded temporal sublayer.
    limits: Ordering,

    /// Candidates common to both reference lists.
    candidates: Candidates,

    /// Reference restrictions once the picture is complete.
    source: Source,

    /// New previous temporal-zero count on successful reconstruction.
    previous: Option<i32>,

    /// Leading-picture rule of the associated random access picture.
    access: Access,
}

/// Order of used references before repetition and slice-local selection.
#[derive(Default)]
struct Candidates {
    /// Negative deltas, positive deltas, then long-term entries.
    pocs: [i32; 15],

    /// Number of negative deltas.
    before: usize,

    /// Number of short-term pictures.
    short: usize,

    /// Total number of used references.
    count: usize,
}

/// The active lists for one slice (8.3.4). The slot indices remain
/// stable until every segment of the picture has been decoded.
pub(super) struct Lists<'a> {
    /// Whole decoded picture buffer.
    pub(super) pictures: &'a [Stored],

    /// Current picture order count.
    pub(super) poc: i32,

    /// Buffer slots indexed by list and reference index.
    pub(super) slots: [[u8; 15]; 2],

    /// No active reference follows the current picture in output order.
    pub(super) low_delay: bool,
}

impl Lists<'_> {
    /// Signed POC difference in L0, L1 order for a pair of vectors.
    pub(super) fn distance(&self, left: u8, right: u8) -> Result<i32, Error> {
        difference(
            self.pictures[usize::from(left)].id.poc,
            self.pictures[usize::from(right)].id.poc,
        )
    }
}

impl Order {
    pub(super) fn lists<'a>(
        &self,
        buffer: &'a Buffer,
        prediction: Option<&Prediction>,
    ) -> Result<Lists<'a>, Error> {
        let mut lists = Lists {
            pictures: &buffer.pictures,
            poc: self.poc,
            slots: [[0; 15]; 2],
            low_delay: true,
        };
        let Some(prediction) = prediction else {
            return Ok(lists);
        };
        let set = &self.candidates;
        if set.count == 0 {
            return Err(Error::Value("empty reference list"));
        }
        for (list, slots) in lists.slots.iter_mut().enumerate() {
            for (i, slot) in slots
                .iter_mut()
                .enumerate()
                .take(usize::from(prediction.active[list]))
            {
                let position = prediction.modification[list]
                    .get(i)
                    .map_or(i % set.count, |&v| usize::from(v));
                let index = if list == 1 && position < set.short {
                    (position + set.before) % set.short
                } else {
                    position
                };
                let poc = set.pocs[index];
                lists.low_delay &= difference(poc, self.poc)? <= 0;
                let found = buffer
                    .pictures
                    .iter()
                    .position(|p| p.id.poc == poc && p.reference)
                    .ok_or(Error::Value("missing reference picture"))?;
                *slot = found.to_le_bytes()[0];
            }
        }
        Ok(lists)
    }
}

/// `DiffPicOrderCnt` is directional. Check 8.3.1 before testing its sign
/// or clipping it to the smaller range used for motion scaling.
pub(super) fn difference(a: i32, b: i32) -> Result<i32, Error> {
    i16::try_from(i64::from(a) - i64::from(b))
        .map(i32::from)
        .map_err(|_| Error::Value("DiffPicOrderCnt"))
}

fn picture_order(previous: i32, lsb: u16, width: u8) -> Result<i32, Error> {
    let cycle = 1i64 << width;
    let last = i64::from(previous);
    let difference = i64::from(lsb) - (last & (cycle - 1));
    let value = if difference <= -(cycle / 2) {
        last + difference + cycle
    } else if difference > cycle / 2 {
        last + difference - cycle
    } else {
        last + difference
    };
    i32::try_from(value).map_err(|_| Error::Value("PicOrderCntVal"))
}

impl Buffer {
    pub(super) fn bytes(&self) -> u64 {
        let mut bytes = self.queued + self.history.bytes();
        for p in &self.pictures {
            if !p.queued {
                bytes += p.shown.picture.sample_bytes();
            }
            bytes += size_of_val(p.field.as_slice()) as u64;
        }
        bytes
    }

    pub(super) fn is_delayed(&self, time: i64) -> bool {
        self.pictures
            .iter()
            .any(|p| p.latency.is_some() && p.shown.time == Some(time))
    }

    pub(super) fn take(&mut self) -> Option<Shown> {
        let shown = self.ready.pop_front()?;
        self.queued -= shown.picture.sample_bytes();

        // Timestamps and picture order counts can repeat across sequences.
        for p in &mut self.pictures {
            if p.queued
                && match (&p.shown.picture, &shown.picture) {
                    (Picture::Eight(a), Picture::Eight(b)) => Arc::ptr_eq(a, b),
                    (Picture::Sixteen(a), Picture::Sixteen(b)) => Arc::ptr_eq(a, b),
                    _ => false,
                }
            {
                p.queued = false;
                break;
            }
        }
        Some(shown)
    }

    /// Apply picture order and marking for every first slice. A skipped
    /// RASL can still retire references and disable temporal prediction,
    /// even though it has no sample allocation or output.
    pub(super) fn begin(
        &mut self,
        number: u8,
        unit: &Unit<'_>,
        segment: &Segment<'_, '_>,
        budget: u64,
    ) -> Result<Order, Error> {
        let slice = segment.slice.as_ref().ok_or(Error::Value("first slice"))?;
        let s = segment.sets.sequence;
        let limits = *s.ordering.last().ok_or(Error::Value("picture buffering"))?;
        let irap = number >= 16;
        let access = self.access.after(number)?;
        let reset = irap && (number <= 20 || self.access == Access::Start);
        let poc = if reset {
            i32::from(slice.poc_lsb)
        } else {
            picture_order(self.previous.unwrap_or(0), slice.poc_lsb, s.poc_bits)?
        };
        if reset {
            if number == 21 || segment.no_output_of_prior_pics {
                self.pictures.clear();
            } else {
                self.flush()?;
            }
            self.last_output = None;
        } else if !irap && (poc == self.anchor || (poc < self.anchor) != matches!(number, 6..=9)) {
            return Err(Error::Value("picture order count"));
        }
        self.history.activate(&segment.sets, reset)?;
        let output = slice.output && !access.suppresses(number);
        self.history
            .record(number, poc, output, budget - self.bytes())?;
        let sublayer_non_reference = !irap && number & 1 == 0;
        let source = Source {
            number,
            temporal: unit.temporal,
            anchor: if irap { poc } else { self.anchor },
            minimum: unit.temporal + u8::from(sublayer_non_reference),
        };
        let candidates = self.mark(s, poc, source, &slice.references, reset)?;
        self.bump(limits, true)?;
        if output && self.last_output.is_some_and(|last| poc <= last) {
            return Err(Error::Value("picture output order"));
        }
        if !slice.temporal_mvp && unit.temporal == 0 {
            for picture in &mut self.pictures {
                // Keep the field for mandatory candidate derivation.
                // Only selection of its vectors is forbidden.
                picture.motion_allowed = false;
            }
        }
        let eligible = unit.temporal == 0 && !sublayer_non_reference && !(6..=9).contains(&number);
        let references = self
            .pictures
            .iter()
            .filter(|p| p.reference)
            .map(|p| i64::from(p.id.poc))
            .chain(self.unavailable.counts());
        self.history.remember(poc, s.poc_bits, eligible, references);
        Ok(Order {
            poc,
            limits,
            candidates,
            source,
            previous: if eligible { Some(poc) } else { self.previous },
            access,
        })
    }

    /// Match the complete reference set before retiring any pictures.
    /// A missing future-only entry needs no synthesized sample storage.
    fn mark(
        &mut self,
        s: &SequenceSet,
        poc: i32,
        source: Source,
        refs: &References,
        generate: bool,
    ) -> Result<Candidates, Error> {
        let mut unavailable = Unavailable::default();
        let skipped = self.access.suppresses(source.number);
        if skipped {
            // A later RASL can keep this picture in its RPS. A RADL or
            // trailing picture cannot use its samples (8.3.2).
            unavailable.push(i64::from(poc));
        }
        let mut candidates = Candidates::default();
        let mut keep = [None; 16];
        for entry in &refs.short_term {
            // A future-only entry may point beyond the signed POC domain.
            // It is then absent, just like any other missing StFoll picture.
            let wanted = i64::from(poc) + i64::from(entry.delta);
            let found = self
                .pictures
                .iter()
                .position(|p| p.reference && !p.id.long && i64::from(p.id.poc) == wanted);
            if let Some(slot) = found {
                keep[slot] = Some(false);
            } else if generate
                || self.unavailable.values[..self.unavailable.short].contains(&wanted)
            {
                unavailable.push(wanted);
            }
            if entry.used && !skipped {
                let slot = found.ok_or(Error::Value("missing short-term reference"))?;
                candidates.push(&self.pictures[slot], source)?;
                candidates.before += usize::from(entry.delta < 0);
            }
        }
        unavailable.short = unavailable.len;
        candidates.short = candidates.count;
        let mask = (1i32 << s.poc_bits) - 1;
        let too_old = |reference: i64| i64::from(poc) - reference >= 1 << 24;
        for entry in &refs.long_term {
            // Seeking to a CRA can create an unavailable picture that
            // was absent in the full stream. Its low bits can collide
            // with a real reference of a skipped RASL. Retain the real
            // picture below without resolving a predictor we omit
            // (7.4.2.2 note 7 and 8.3.3.1).
            if !skipped && entry.cycles.is_none() && self.history.ambiguous(entry.poc_lsb) {
                return Err(Error::Value("ambiguous long-term reference"));
            }
            let low = i32::from(entry.poc_lsb);
            let full = entry.cycles.map(|_| entry.order(poc, s.poc_bits));

            // 8.3.2 compares the syntax values before matching pictures.
            // This last case needs the current MSBs, which the slice
            // reader does not know. The following picture may be absent.
            if !entry.used
                && full == Some(i64::from(low))
                && refs.long_term.iter().any(|other| {
                    other.used && other.cycles.is_none() && other.poc_lsb == entry.poc_lsb
                })
            {
                return Err(Error::Value("duplicate reference picture"));
            }
            let mut matches = self.pictures.iter().enumerate().filter(|(_, p)| {
                p.reference && full.map_or(p.id.poc & mask == low, |v| i64::from(p.id.poc) == v)
            });
            if let Some((slot, p)) = matches.next() {
                if matches.next().is_some() || keep[slot].is_some() {
                    return Err(Error::Value("ambiguous long-term reference"));
                }
                keep[slot] = Some(true);
                if entry.used && !skipped {
                    candidates.push(p, source)?;
                }
            } else if entry.used && !skipped {
                return Err(Error::Value("missing long-term reference"));
            } else if generate {
                unavailable.push(entry.order(poc, s.poc_bits));
            } else if let Some(value) = self.unavailable.counts().find(|&value| {
                full.map_or(value & i64::from(mask) == i64::from(low), |v| value == v)
            }) {
                if too_old(value) {
                    return Err(Error::Value("incompatible reference picture"));
                }
                unavailable.push(value);
            }
        }
        for (p, mark) in self.pictures.iter().zip(keep) {
            if mark.is_none() {
                continue;
            }
            let invalid = match source.number {
                2 | 3 if p.source.temporal >= source.temporal => true,
                0..=5 | 21 => p.source.anchor != self.anchor || p.id.poc < self.anchor,
                _ => false,
            };
            if invalid || (mark == Some(true) && too_old(i64::from(p.id.poc))) || !p.compatible(s) {
                return Err(Error::Value("incompatible reference picture"));
            }
        }
        for (p, mark) in self.pictures.iter_mut().zip(keep) {
            if s.temporal_nesting && source.temporal < p.source.temporal {
                p.source.minimum = 7;
            } else if matches!(source.number, 4 | 5) && source.temporal == p.source.temporal {
                p.source.minimum = p.source.minimum.max(source.temporal + 1);
            }
            p.reference = mark.is_some();
            p.id.long = mark.unwrap_or(false);
            if !p.reference {
                p.field = Vec::new();
            }
        }
        self.unavailable = unavailable;
        self.release();
        Ok(candidates)
    }

    pub(super) fn complete<S: Sample>(
        &mut self,
        picture: Pending<S>,
        usability: Option<crate::Usability>,
    ) -> Result<(), Error> {
        let order = picture.order;
        let output = picture.slice.output;
        let mut origins = [Identity::default(); 16];
        for (p, id) in self.pictures.iter_mut().zip(&mut origins) {
            *id = p.id;
            if output
                && p.id.poc > order.poc
                && let Some(count) = &mut p.latency
            {
                *count += 1;
            }
        }
        self.pictures
            .try_reserve(1)
            .map_err(|_| Error::Allocation)?;
        self.pictures.push(Stored {
            id: Identity {
                poc: order.poc,
                long: false,
            },
            shown: Shown {
                picture: picture.frame.into(),
                time: picture.time,
                usability,
            },
            origins,
            field: picture.map.field,
            motion_allowed: true,
            source: order.source,
            reference: true,
            latency: output.then_some(0),
            queued: false,
        });
        self.anchor = order.source.anchor;
        self.previous = order.previous;
        self.access = order.access;
        self.bump(order.limits, false)
    }

    fn release(&mut self) {
        self.pictures.retain(|p| p.reference || p.latency.is_some());
    }

    fn bump(&mut self, limits: Ordering, before: bool) -> Result<(), Error> {
        loop {
            let waiting = self.pictures.iter().filter_map(|p| p.latency);
            let due = waiting.clone().count() > usize::from(limits.reorder)
                || limits
                    .max_latency()
                    .is_some_and(|max| waiting.clone().any(|count| count >= max))
                || (before && self.pictures.len() >= usize::from(limits.buffering));
            if !due {
                return Ok(());
            }
            if !self.output_one()? {
                return Err(Error::Value("picture buffering"));
            }
        }
    }

    fn output_one(&mut self) -> Result<bool, Error> {
        let Some(next) = self
            .pictures
            .iter_mut()
            .filter(|p| p.latency.is_some())
            .min_by_key(|p| p.id.poc)
        else {
            return Ok(false);
        };
        self.ready.try_reserve(1).map_err(|_| Error::Allocation)?;
        self.last_output = Some(next.id.poc);
        self.queued += next.shown.picture.sample_bytes();
        self.ready.push_back(next.shown.clone());
        next.latency = None;
        next.queued = true;
        self.release();
        Ok(true)
    }

    /// An EOS ends prediction. The next IRAP can still discard delayed
    /// output, so wait for that header or the caller's final flush.
    pub(super) fn end(&mut self) {
        self.access = Access::Start;
        self.previous = None;
        self.history = History::default();
        self.unavailable = Unavailable::default();
        for p in &mut self.pictures {
            p.reference = false;
            p.field = Vec::new();
        }
        self.release();
    }

    pub(super) fn flush(&mut self) -> Result<(), Error> {
        while self.output_one()? {}
        self.pictures.clear();
        self.end();
        Ok(())
    }
}

impl Candidates {
    fn push(&mut self, picture: &Stored, source: Source) -> Result<(), Error> {
        source.check(picture.source)?;
        self.pocs[self.count] = picture.id.poc;
        self.count += 1;
        Ok(())
    }
}

impl Stored {
    fn compatible(&self, s: &SequenceSet) -> bool {
        fn matches<S: Sample>(frame: &Frame<S>, s: &SequenceSet) -> bool {
            let format = frame.format();
            let luma = frame.stored(0);
            luma.width() == s.width as usize
                && luma.height() == s.height as usize
                && format.layout == s.layout
                && format.luma_bits == s.luma_bits
                && format.chroma_bits == s.chroma_bits
        }
        match &self.shown.picture {
            Picture::Eight(frame) => matches(frame, s),
            Picture::Sixteen(frame) => matches(frame, s),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_picture::{Edges, Format, Layout};

    fn stored(poc: i32) -> Stored {
        let frame =
            Frame::<u8>::new(Format::new(4, 4, Layout::Gray, 8), Edges::default(), 16).unwrap();
        Stored {
            id: Identity { poc, long: false },
            shown: Shown {
                picture: frame.into(),
                time: Some(i64::from(poc)),
                usability: None,
            },
            origins: [Identity::default(); 16],
            field: Vec::new(),
            motion_allowed: true,
            source: Source::default(),
            reference: true,
            latency: Some(0),
            queued: false,
        }
    }

    #[test]
    fn references_respect_temporal_and_leading_picture_restrictions() {
        let mut prior = Source {
            number: 0,
            temporal: 1,
            anchor: 12,
            minimum: 2,
        };
        let mut current = Source { number: 1, ..prior };

        // An SLNR picture can still predict a picture in a higher sublayer.
        assert!(current.check(prior).is_err());
        current.temporal = 2;
        current.check(prior).unwrap();
        prior.minimum = 1;
        prior.number = 1;
        current.temporal = 1;
        current.number = 5;
        assert!(current.check(prior).is_err());
        current.number = 7;
        current.check(prior).unwrap();
        prior.number = 9;
        assert_eq!(current.check(prior), Err(Error::Value("RADL reference")));
        prior.number = 1;
        prior.anchor = 11;
        assert_eq!(current.check(prior), Err(Error::Value("RADL reference")));
    }

    #[test]
    fn wrap_at_half_the_cycle_always_selects_the_greater_count() {
        assert_eq!(picture_order(15, 0, 4), Ok(16));
        assert_eq!(picture_order(0, 15, 4), Ok(-1));
        assert_eq!(picture_order(-1, 0, 4), Ok(0));
        assert_eq!(picture_order(8, 0, 4), Ok(16));
        assert_eq!(picture_order(0, 8, 4), Ok(8));
        assert!(picture_order(i32::MAX, 0, 16).is_err());
        assert!(picture_order(i32::MIN, u16::MAX, 16).is_err());
    }

    #[test]
    fn an_unused_short_term_candidate_outside_the_poc_domain_is_absent() {
        let stream = include_bytes!("../../tests/clips/pan420.hevc");
        let mut sets = crate::Sets::new();
        for unit in crate::Units::after_start_codes(stream).unwrap() {
            sets.add(&unit.unwrap()).unwrap();
        }
        let s = sets.sequences().next().unwrap();
        let mut buffer = Buffer::default();
        for (poc, delta) in [(i32::MAX, 1), (i32::MIN, -1)] {
            let mut refs = References::default();
            refs.short_term
                .push(crate::ShortTerm { delta, used: false });
            assert_eq!(
                buffer
                    .mark(s, poc, Source::default(), &refs, false)
                    .unwrap()
                    .count,
                0
            );
            refs.short_term[0].used = true;
            assert!(matches!(
                buffer.mark(s, poc, Source::default(), &refs, false),
                Err(Error::Value("missing short-term reference"))
            ));
        }
    }

    #[test]
    fn list_one_rotates_short_term_groups_before_modification_and_repetition() {
        let mut buffer = Buffer::default();
        let mut candidates = Candidates::default();
        for poc in [1, 3, 6, 8, 10, 0] {
            buffer.pictures.push(stored(poc));
        }
        buffer.pictures[5].id.long = true;
        candidates.pocs[..6].copy_from_slice(&[3, 1, 6, 8, 10, 0]);
        candidates.count = 6;
        candidates.before = 2;
        candidates.short = 5;
        let order = Order {
            poc: 4,
            limits: Ordering {
                buffering: 7,
                reorder: 1,
                latency_increase_plus_one: 0,
            },
            candidates,
            source: Source::default(),
            previous: None,
            access: Access::Closed,
        };
        let mut prediction = Prediction {
            active: [7, 7],
            modification: [Vec::new(), Vec::new()],
            zero_mvd_l1: false,
            swap_init: false,
            collocated: None,
            weights: None,
            max_merge: 5,
        };
        let lists = order.lists(&buffer, Some(&prediction)).unwrap();
        assert_eq!(&lists.slots[0][..7], &[1, 0, 2, 3, 4, 5, 1]);
        assert_eq!(&lists.slots[1][..7], &[2, 3, 4, 1, 0, 5, 2]);
        assert!(!lists.low_delay);
        prediction.active = [2, 2];
        prediction.modification = [alloc::vec![1, 1], alloc::vec![5, 3]];
        let lists = order.lists(&buffer, Some(&prediction)).unwrap();
        assert_eq!(&lists.slots[0][..2], &[0, 0]);
        assert_eq!(&lists.slots[1][..2], &[5, 1]);
        assert!(lists.low_delay);
    }

    #[test]
    fn latency_can_force_output_even_below_the_reordering_limit() {
        let mut buffer = Buffer::default();
        let limits = Ordering {
            buffering: 4,
            reorder: 3,
            latency_increase_plus_one: 1,
        };
        buffer.pictures.push(stored(20));
        buffer.pictures.push(stored(10));
        buffer.pictures[0].latency = Some(3);
        buffer.bump(limits, false).unwrap();
        assert_eq!(buffer.bytes(), 32);
        assert_eq!(buffer.take().unwrap().time, Some(10));
        assert_eq!(buffer.bytes(), 32);
        buffer.flush().unwrap();
        assert_eq!(buffer.bytes(), 16);
        assert_eq!(buffer.take().unwrap().time, Some(20));
        assert_eq!(buffer.bytes(), 0);
    }
}
