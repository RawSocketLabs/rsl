//! The information that passes from one frame to another (sections 6.8.2, 7.4, 7.7 and 7.20).

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;

use media_picture::Picture;

use super::block::Block;
use super::cdfs::Cdfs;
use super::temporal::Field;
use super::{Pixel, State, buffer};
use crate::{Error, Frame};

/// A decoded frame in one or more slots. No reference to a still older frame is needed.
#[derive(Debug)]
pub(crate) struct Kept {
    /// Header attached to the final samples, shared with the header reader.
    pub(crate) frame: Arc<Frame>,

    /// Filtered, widened samples before film grain, used for every prediction.
    pub(crate) picture: Picture,

    /// Whether any samples or state used in prediction were damaged.
    pub(crate) is_damaged: bool,

    /// Skip grain on incomplete frames so that lost regions stay gray, including on redisplay.
    pub(crate) has_gaps: bool,

    /// The probabilities for the next frame, unless the tile they were to come from was lost.
    probabilities: Option<Probabilities>,

    /// One segment per unit of 4x4 samples. No map means all zeros.
    segments: Option<Arc<Vec<u8>>>,

    /// The previous displacements needed for temporal prediction.
    pub(super) motion: Field,
}

/// The same starting point for every tile in a frame.
#[derive(Clone, Debug)]
enum Probabilities {
    /// The defaults for a quantizer. A frame can pass these on without adapting them.
    Initial(u8),

    /// Adapted by the context tile of an earlier frame. All symbol counts start at zero.
    Learned(Arc<Cdfs>),
}

impl Kept {
    /// Section 7.3.1 makes `LAST_FRAME` use the camera dimensions and the supplied samples.
    /// Its saved tables are never consulted. The camera has already loaded its primary state.
    pub(super) fn anchor(frame: &Arc<Frame>, picture: &Picture) -> Arc<Self> {
        Arc::new(Self {
            frame: Arc::clone(frame),
            picture: picture.clone(),
            is_damaged: false,
            has_gaps: false,
            probabilities: None,
            segments: None,
            motion: Field::default(),
        })
    }

    /// Counts tables shared by several slots or passed on unchanged only once.
    pub(crate) fn bytes_before(&self, earlier: &[Option<Arc<Self>>]) -> u64 {
        let mut bytes = 0;
        if !earlier
            .iter()
            .flatten()
            .any(|other| core::ptr::eq(self, other.as_ref()))
        {
            bytes += self.motion.bytes();
        }
        if let Some(Probabilities::Learned(tables)) = &self.probabilities {
            let same = |other: &Arc<Self>| matches!(&other.probabilities, Some(Probabilities::Learned(old)) if Arc::ptr_eq(tables, old));
            if !earlier.iter().flatten().any(same) {
                bytes += size_of::<Cdfs>() as u64;
            }
        }
        if let Some(map) = &self.segments {
            let same = |other: &Arc<Self>| {
                other
                    .segments
                    .as_ref()
                    .is_some_and(|old| Arc::ptr_eq(map, old))
            };
            if !earlier.iter().flatten().any(same) {
                bytes += map.len() as u64;
            }
        }
        bytes
    }
}

/// The inputs of the current frame and the tables it is building for later ones.
#[derive(Debug)]
pub(super) struct References {
    /// In the order in which blocks name them, before this frame replaces any of the slots.
    pub(super) frames: [Option<Arc<Kept>>; 7],

    /// Initial tables or those of the primary reference.
    start: Probabilities,

    /// Tile that updates the probabilities, if any.
    update: Option<u32>,

    /// Saved separately so even later tiles start from `start`.
    learned: Option<Arc<Cdfs>>,

    /// The map in the primary reference, if the dimensions match (`PrevSegmentIds`).
    previous: Option<Arc<Vec<u8>>>,

    /// The new map, only when the frame changes and saves it.
    segments: Vec<u8>,

    /// Previous motion projected to the current frame.
    pub(super) projected: Field,

    /// Space to save this frame's motion for later ones.
    motion: Field,

    /// Whether a damaged reference contributed to this frame.
    pub(super) is_damaged: bool,
}

impl References {
    /// Checks references against the previous slots, including hints that the new header may have invalidated.
    pub(super) fn new(
        frame: &Frame,
        slots: &[Option<Arc<Kept>>; 8],
        left: &mut u64,
        is_camera: bool,
    ) -> Result<Self, Error> {
        let mut frames: [Option<Arc<Kept>>; 7] = Default::default();
        let mut start = Probabilities::Initial(frame.quantizer.base);
        let mut previous = None;
        let mut is_damaged = false;
        if let Some(inter) = &frame.inter {
            let sequence = &frame.sequence;
            let pairs = core::iter::zip(&mut frames, inter.references);
            for (index, (to, reference)) in (0..).zip(pairs) {
                if is_camera && frame.primary != Some(index) {
                    continue;
                }
                let from = slots[usize::from(reference.slot)]
                    .as_ref()
                    .ok_or(Error::NoReference)?;
                let other = &from.frame.sequence;
                if from.frame.order_hint != reference.order_hint
                    || sequence.bits != other.bits
                    || sequence.layout != other.layout
                    || sequence.profile != other.profile
                    || sequence.color != other.color
                {
                    return Err(Error::NoReference);
                }
                *to = Some(Arc::clone(from));
            }
            if let Some(index) = frame.primary {
                let from = frames[usize::from(index)]
                    .as_ref()
                    .ok_or(Error::NoReference)?;
                start = from.probabilities.clone().ok_or(Error::NoReference)?;
                is_damaged = from.is_damaged;
                if is_camera && is_damaged {
                    return Err(Error::NoReference);
                }
                let size = &from.frame.size;
                if size.rows() == frame.size.rows() && size.columns() == frame.size.columns() {
                    previous.clone_from(&from.segments);
                }
            }
        }
        let saves = frame.refreshes != 0 && !frame.sequence.is_reduced;
        let motion = Field::new(
            frame,
            saves && frame.inter.is_some() && frame.sequence.has_projected_motion,
            left,
        )?;
        let mut projected = Field::default();
        if let Some(inter) = frame
            .inter
            .as_ref()
            .filter(|inter| inter.has_projected_motion)
        {
            projected = Field::new(frame, true, left)?;
            is_damaged |= projected.estimate(frame, inter, &frames);
        }
        let update = (saves && frame.keeps_probabilities).then_some(u32::from(frame.tiles.context));
        if update.is_some() {
            *left = left
                .checked_sub(size_of::<Cdfs>() as u64)
                .ok_or(Error::OverLimit(*left))?;
        }
        let segments = if saves
            && frame
                .segmentation
                .is_some_and(|settings| settings.updates_map)
        {
            buffer((frame.size.rows() * frame.size.columns()) as usize, 0, left)?
        } else {
            Vec::new()
        };
        Ok(Self {
            frames,
            projected,
            motion,
            start,
            update,
            learned: None,
            previous,
            segments,
            is_damaged,
        })
    }

    /// Every tile starts with a fresh copy, even when the selected one has already finished.
    pub(super) fn probabilities(&self) -> Box<Cdfs> {
        match &self.start {
            Probabilities::Initial(index) => Box::new(Cdfs::new(*index)),
            Probabilities::Learned(cdfs) => Box::new((**cdfs).clone()),
        }
    }

    /// Keeps only the chosen tile, after checking its end mark.
    pub(super) fn save(&mut self, number: u32, mut cdfs: Box<Cdfs>) {
        if self.update == Some(number) {
            cdfs.for_next_frame();
            self.learned = Some(Arc::from(cdfs));
        }
    }

    /// The lowest segment number in the previous map under the current block (`get_segment_id`).
    pub(super) fn segment(&self, block: &Block, columns: u32) -> u8 {
        let Some(map) = &self.previous else {
            return 0;
        };
        let (width, height) = block.size.units();
        let end = (block.column + width).min(columns) as usize;
        let rows = map.chunks_exact(columns as usize).skip(block.row as usize);
        let cells = rows
            .take(height as usize)
            .flat_map(|row| &row[block.column as usize..end]);
        cells.copied().min().unwrap_or(0)
    }
}

impl<S: Pixel> State<S> {
    /// Keeps the filtered picture and only the state needed after this frame.
    pub(crate) fn keep(mut self, frame: Arc<Frame>, damaged: bool) -> Kept {
        let refs = &mut self.references;
        let probabilities = if refs.update.is_some() {
            refs.learned.take().map(Probabilities::Learned)
        } else {
            Some(refs.start.clone())
        };
        let segments = if frame
            .segmentation
            .is_some_and(|settings| !settings.updates_map)
        {
            // A merged block uses the minimum, but a later frame still needs each cell of the original.
            refs.previous.take()
        } else if refs.segments.is_empty() {
            None
        } else {
            let rows = refs.segments.chunks_exact_mut(self.blocks.columns as usize);
            for (row, line) in (0..).zip(rows) {
                for (column, cell) in (0..).zip(line) {
                    if let Some(block) = self.blocks.written(row, column) {
                        *cell = block.segment;
                    }
                }
            }
            Some(Arc::new(core::mem::take(&mut refs.segments)))
        };
        let is_damaged = damaged || refs.is_damaged;
        let mut motion = core::mem::take(&mut refs.motion);
        motion.save(&frame, &self.blocks);
        Kept {
            has_gaps: self.has_gaps,
            picture: self.finish(&frame).into(),
            frame,
            is_damaged,
            probabilities,
            segments,
            motion,
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::sync::Arc;
    use alloc::vec;

    use super::{Cdfs, Kept, Probabilities, References, State};
    use crate::tile::block::{Block, Intra, Prediction};
    use crate::tile::size::BlockSize;
    use crate::{Error, Frame, Header, Headers, Segmentation, Units};

    /// First keyframe and dependent frame of a multi-tile stream.
    fn pair() -> (Arc<Frame>, Arc<Frame>) {
        let mut headers = Headers::new();
        let mut frames =
            Units::new(include_bytes!("../../tests/clips/inter.obu")).filter_map(|unit| {
                match headers.read(&unit.unwrap()).unwrap()? {
                    Header::New(frame) => Some(frame),
                    Header::Again(_) => None,
                }
            });
        let mut first = frames.next().unwrap();
        let mut second = frames.next().unwrap();
        Arc::make_mut(&mut first).keeps_probabilities = true;
        Arc::make_mut(&mut second).primary = Some(0);
        (first, second)
    }

    /// Leave out all samples to exercise the saved tables independently of the entropy decoder.
    fn blank(frame: &Frame, slots: &[Option<Arc<Kept>>; 8]) -> State<u16> {
        let mut state = State::start(frame, slots, 1 << 24, false).unwrap();
        for tile in 0..frame.tiles.count() {
            state.blank_tile(frame, tile);
        }
        state
    }

    #[test]
    fn only_the_selected_tile_can_supply_the_next_frames_probabilities() {
        let (first, mut second) = pair();
        let selected = u32::from(first.tiles.context);
        assert!(first.tiles.count() > 1);
        let mut state = blank(&first, &Default::default());
        let refs = &mut state.references;
        let mut tables = refs.probabilities();
        let before = tables.motion.joint.only(3);
        tables.motion.joint.adapt(3);
        let after = tables.motion.joint.only(3);
        assert_ne!(before, after);

        // A different tile finishes, but the selected one is missing.
        let mut missing = blank(&first, &Default::default());
        missing.references.save(selected ^ 1, tables.clone());
        assert!(missing.references.learned.is_none());
        let lost = Arc::new(missing.keep(Arc::clone(&first), true));
        let slots = core::array::from_fn(|_| Some(Arc::clone(&lost)));
        assert!(matches!(
            References::new(&second, &slots, &mut (1 << 24), false),
            Err(Error::NoReference)
        ));

        refs.save(selected, tables);
        assert_eq!(refs.probabilities().motion.joint.only(3), before);
        let saved = Arc::new(state.keep(first, false));
        let slots = core::array::from_fn(|_| Some(Arc::clone(&saved)));
        let frame = Arc::make_mut(&mut second);
        frame.keeps_probabilities = false;
        frame.refreshes = 1;
        let next = blank(frame, &slots);
        assert_eq!(next.references.probabilities().motion.joint.only(3), after);
        let passed = next.keep(second, false);
        assert!(matches!(
            passed.probabilities,
            Some(Probabilities::Learned(_))
        ));
        assert_eq!(
            passed.bytes_before(&[]) - passed.bytes_before(&slots),
            size_of::<Cdfs>() as u64
        );
    }

    #[test]
    fn combining_segments_does_not_flatten_an_inherited_map() {
        let (first, mut second) = pair();
        let mut saved = blank(&first, &Default::default()).keep(first, false);
        let frame = Arc::make_mut(&mut second);
        frame.refreshes = 1;
        frame.keeps_probabilities = false;
        frame.segmentation = Some(Segmentation {
            updates_map: false,
            is_temporal: false,
            updates_segments: false,
            segments: Default::default(),
        });
        let columns = frame.size.columns();
        let mut map = vec![5; (columns * frame.size.rows()) as usize];
        map[columns as usize + 1] = 1;
        let map = Arc::new(map);
        saved.segments = Some(Arc::clone(&map));
        saved.probabilities = Some(Probabilities::Initial(100));
        let saved = Arc::new(saved);
        let slots = core::array::from_fn(|_| Some(Arc::clone(&saved)));
        let state = blank(frame, &slots);
        let size = BlockSize::B8x8;
        let mut block = Block {
            size,
            row: 0,
            column: 0,
            is_empty: false,
            segment: 0,
            skip_mode: false,
            predicted_segment: false,
            prediction: Prediction::Intra(Intra::default()),
            transform: size.transform(),
            filter_changes: [0; 4],
        };
        assert_eq!(state.references.segment(&block, columns), 1);
        block.size = BlockSize::B4x4;
        assert_eq!(state.references.segment(&block, columns), 5);
        let passed = state.keep(second, false);
        assert!(Arc::ptr_eq(passed.segments.as_ref().unwrap(), &map));
        assert_eq!(
            passed.bytes_before(&[]) - passed.bytes_before(&slots),
            map.len() as u64
        );
    }
}
