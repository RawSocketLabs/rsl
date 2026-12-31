//! Decodes pictures.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use core::fmt;
use core::ops::Shr;

use media_picture::{Frame as Canvas, Picture, Sample};

use crate::frame::Group;
use crate::tile::{State, Tile};
use crate::{Error, Frame, Header, Headers, Kind, Unit};

/// Includes a picture that waits for a better layer and one whose tiles are still coming.
const OUTPUTS: usize = 8;

/// Decodes pictures from the units of a stream.
///
/// Decodes keyframes and independent intra-only frames, including deblocking, directional filtering, upscaling and
/// restoration. Frames that need other frames or film grain, and blocks copied within a frame, give [`Error::Unsupported`].
///
/// ```no_run
/// use media_av1::{Decoder, Units};
///
/// # fn main() -> Result<(), media_av1::Error> {
/// # let packet = &[];
/// // Up to 100 MB for all pictures that it has.
/// let mut decoder = Decoder::new(100_000_000);
/// for unit in Units::new(packet) {
///     decoder.push(&unit?, None)?;
///     while let Some(shown) = decoder.next_picture() {
///         println!("{:?}", shown.picture.format());
///     }
/// }
/// decoder.finish();
/// while let Some(shown) = decoder.next_picture() {
///     println!("{:?}", shown.picture.format());
/// }
/// # Ok(())
/// # }
/// ```
///
/// Units that come before the packets of a file, as in its [`Setup`](crate::Setup), go to [`push`](Self::push) like all
/// others.
pub struct Decoder {
    headers: Headers,

    /// How many bytes the pictures and the blocks of the current frame may take.
    most: u64,

    /// The frame of which some tiles are still missing.
    current: Option<Current>,

    /// The frames that others can depend on. Each is in the same slot as its header is in `headers`, except while the frame
    /// after it is decoded: that is only stored once it is done, while its header is there from the start.
    slots: [Option<Kept>; 8],

    /// The best picture so far of those that show the same moment in several layers, and which layer it is.
    waiting: Option<(u8, Shown)>,

    /// Those that nobody has taken yet.
    ready: VecDeque<Shown>,
}

/// A decoded picture.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Shown {
    /// Its planes are as the stream has them, so those of an RGB picture are green, blue and red
    /// ([`Color::matrix`](media_picture::Color::matrix) is 0 then).
    pub picture: Picture,

    /// What came with the header of its frame, or with the unit that says that an earlier frame is shown.
    pub time: Option<i64>,

    /// Whether a part of it is missing or broken. What could not be decoded is gray.
    pub is_damaged: bool,
}

/// A frame that is not finished.
struct Current {
    frame: Arc<Frame>,

    time: Option<i64>,

    samples: Samples,

    /// The number of the tile that comes next.
    next: u32,

    is_damaged: bool,
}

/// What a frame has decoded so far.
enum Samples {
    /// With 8 bits each.
    Eight(Box<State<u8>>),

    /// With more.
    Sixteen(Box<State<u16>>),
}

/// A frame that others can depend on.
#[derive(Clone)]
struct Kept {
    frame: Arc<Frame>,

    picture: Picture,

    is_damaged: bool,
}

impl Decoder {
    /// `most` limits the bytes held for pictures, block tables and the buffers used by the filters. It counts
    /// shared samples once and allows for the largest tables the frame can need. It excludes headers, fixed scratch space
    /// and allocator overhead, including temporary copies when a table grows.
    ///
    /// Take all pictures that are ready with [`next_picture`](Self::next_picture) after each unit. There is room for
    /// eight, including one waiting for a better layer and one still being decoded.
    #[must_use]
    pub fn new(most: u64) -> Self {
        Self {
            headers: Headers::new(),
            most,
            current: None,
            slots: Default::default(),
            waiting: None,
            ready: VecDeque::with_capacity(OUTPUTS),
        }
    }

    /// Decodes a unit, after which pictures may be ready. `time` is that of the packet that it is in, in any unit. All
    /// units have to come here, in the order of the stream.
    ///
    /// # Errors
    ///
    /// If the unit is broken, or needs something that this crate can't do. The decoder can go on with the next one. If
    /// it had tiles of a frame, the picture comes all the same, with [`Shown::is_damaged`]. If its header can't be read or
    /// asks for what is not supported, there is no picture, and the tiles that follow are skipped.
    ///
    /// On [`Error::OutputFull`] the unit hasn't been read. Take the pictures that are ready and give it again.
    pub fn push(&mut self, unit: &Unit<'_>, time: Option<i64>) -> Result<(), Error> {
        let starts_frame = matches!(unit.kind, Kind::FrameHeader | Kind::Frame);
        if starts_frame && self.headers.is_wanted(unit.layer) {
            // Reserve a place before changing anything. Even finish() can then give all pictures without failing.
            let pending = usize::from(self.waiting.is_some()) + usize::from(self.current.is_some());
            if self.ready.len() + pending >= OUTPUTS {
                return Err(Error::OutputFull);
            }
            self.end_frame();
        }
        let result = self.headers.read_all(unit);
        if matches!(unit.kind, Kind::Delimiter | Kind::Sequence) && !self.headers.is_open() {
            self.end_frame();
        }
        if unit.kind == Kind::Delimiter {
            self.release();
        }
        let result = result.and_then(|(header, group)| {
            match header {
                Some(Header::New(frame)) => self.start(frame, time)?,
                Some(Header::Again(again)) => {
                    let kept = self.slots[usize::from(again.slot)].clone();
                    let kept = kept.ok_or(Error::NoReference)?;
                    self.store(Some(&kept));
                    self.show(&kept, time, unit.layer.unwrap_or_default().spatial);
                }
                None => {}
            }
            group.map_or(Ok(()), |group| self.decode(group))
        });
        if self.current.is_none() {
            // Its header may have taken the place of others, or a new sequence that of all.
            self.store(None);
        }
        result
    }

    /// Says that no more units come, so that all pictures are ready, even if a part of the last one is missing.
    ///
    /// Another part of the same stream can follow, or another stream. It has to start with a keyframe.
    pub fn finish(&mut self) {
        self.end_frame();
        self.release();
        self.headers.restart();
        self.store(None);
    }

    /// The next picture that is ready, in the order in which they are to be shown.
    ///
    /// If the stream has several layers that show the same in different sizes or qualities, only the best one is given,
    /// which may be known only once the next packet comes.
    pub fn next_picture(&mut self) -> Option<Shown> {
        self.ready.pop_front()
    }

    /// Starts a frame, whose tiles come next.
    fn start(&mut self, frame: Arc<Frame>, time: Option<i64>) -> Result<(), Error> {
        frame.check_support()?;
        let left = self.most.saturating_sub(self.bytes());
        let samples = if frame.sequence.bits == 8 {
            State::new(&frame, left).map(|state| Samples::Eight(Box::new(state)))
        } else {
            State::new(&frame, left).map(|state| Samples::Sixteen(Box::new(state)))
        };
        let samples = samples.map_err(|error| match error {
            Error::OverLimit(_) => Error::OverLimit(self.most),
            other => other,
        })?;
        self.current = Some(Current {
            frame,
            time,
            samples,
            next: 0,
            is_damaged: false,
        });
        Ok(())
    }

    /// Decodes tiles of the current frame, unless that was refused.
    fn decode(&mut self, group: Group<'_>) -> Result<(), Error> {
        let Some(current) = &mut self.current else {
            return Ok(());
        };
        let result = current.decode(group);
        current.is_damaged |= result.is_err();
        if current.next == current.frame.tiles.count() {
            self.end_frame();
        }
        result
    }

    /// Finishes the current frame, if there is one, even if some of its tiles are missing.
    fn end_frame(&mut self) {
        let Some(mut current) = self.current.take() else {
            return;
        };
        let count = current.frame.tiles.count();
        current.is_damaged |= current.next < count;
        for number in current.next..count {
            current.samples.blank(&current.frame, number);
        }
        let kept = Kept {
            picture: current.samples.finish(&current.frame),
            frame: current.frame,
            is_damaged: current.is_damaged,
        };
        self.store(Some(&kept));
        if kept.frame.is_shown {
            self.show(&kept, current.time, kept.frame.layer.spatial);
        }
    }

    /// Puts a frame into the slots where its header is, and drops those whose header is not there any more.
    fn store(&mut self, new: Option<&Kept>) {
        for (number, slot) in (0..).zip(&mut self.slots) {
            let header = self.headers.slot(number);
            let is_there = |kept: &&Kept| header.is_some_and(|it| Arc::ptr_eq(it, &kept.frame));
            let kept = new.filter(is_there).or(slot.as_ref().filter(is_there));
            *slot = kept.cloned();
        }
    }

    /// Gives a frame out, once it is clear that no better one shows the same.
    fn show(&mut self, kept: &Kept, time: Option<i64>, layer: u8) {
        let shown = Shown {
            picture: kept.picture.clone(),
            time,
            is_damaged: kept.is_damaged,
        };
        let is_better = |(other, before): &(u8, Shown)| *other < layer && before.time == time;
        if self.waiting.as_ref().is_some_and(is_better) {
            self.waiting = None;
        }
        self.release();
        // The upper bits stand for layers that differ in size or quality.
        let layers =
            (kept.frame.sequence.points.first()).map_or(0, |point| point.layers.shr(8_u32));
        if layers
            .checked_ilog2()
            .is_some_and(|best| u32::from(layer) < best)
        {
            self.waiting = Some((layer, shown));
        } else {
            self.ready.push_back(shown);
        }
    }

    /// Notes that nothing better comes than the picture that waits for that.
    fn release(&mut self) {
        self.ready
            .extend(self.waiting.take().map(|(_, shown)| shown));
    }

    /// How many bytes the samples of its finished pictures take.
    fn bytes(&self) -> u64 {
        let kept = self.slots.iter().flatten().map(|kept| &kept.picture);
        let waiting = self.waiting.iter().map(|(_, shown)| &shown.picture);
        let ready = self.ready.iter().map(|shown| &shown.picture);

        // One picture can be in several slots and shown several times. There are only eight slots and eight outputs.
        let mut all = [None; 8 + OUTPUTS];
        let mut count = 0;
        let mut total = 0;
        for picture in kept.chain(waiting).chain(ready) {
            if !all[..count]
                .iter()
                .flatten()
                .any(|&other| is_same(other, picture))
            {
                all[count] = Some(picture);
                count += 1;
                total += bytes(picture);
            }
        }
        total
    }
}

/// Shows how many pictures wait, not what is in them.
impl fmt::Debug for Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("most", &self.most)
            .field("ready", &self.ready.len())
            .finish_non_exhaustive()
    }
}

impl Current {
    /// Decodes some of its tiles. The error is that of the first one that has any.
    fn decode(&mut self, mut group: Group<'_>) -> Result<(), Error> {
        let last = group.last;
        let mut result = Ok(());
        while let Some(tile) = group.next() {
            result = result.and(match tile {
                Ok((number, bytes)) => {
                    self.next = number + 1;
                    self.samples.decode(&self.frame, number, bytes)
                }
                Err(error) => Err(error),
            });
        }
        // Those without a size are lost.
        for number in self.next..=last {
            self.samples.blank(&self.frame, number);
        }
        self.next = last + 1;
        result
    }
}

impl Samples {
    /// Decodes a tile.
    fn decode(&mut self, frame: &Frame, number: u32, bytes: &[u8]) -> Result<(), Error> {
        match self {
            Self::Eight(state) => Tile::new(frame, state, number, bytes).decode(),
            Self::Sixteen(state) => Tile::new(frame, state, number, bytes).decode(),
        }
    }

    /// Makes a tile gray.
    fn blank(&mut self, frame: &Frame, number: u32) {
        match self {
            Self::Eight(state) => state.blank_tile(frame, number),
            Self::Sixteen(state) => state.blank_tile(frame, number),
        }
    }

    /// The picture after filtering and widening.
    fn finish(self, frame: &Frame) -> Picture {
        match self {
            Self::Eight(state) => state.finish(frame).into(),
            Self::Sixteen(state) => state.finish(frame).into(),
        }
    }
}

impl Frame {
    /// Refuses it if it needs something that this crate can't do.
    fn check_support(&self) -> Result<(), Error> {
        // Upscaling must increase even the width of the narrowest plane (section 7.16).
        let step = self.sequence.layout.step(1).0;
        if self.size.superres_denominator != 8
            && self.size.width.div_ceil(step) <= self.size.coded_width.div_ceil(step)
        {
            return Err(Error::Value("use_superres"));
        }
        let missing = [
            (self.inter.is_some(), "frames that depend on others"),
            (self.primary.is_some(), "frames that depend on others"),
            (self.grain.is_some(), "frames with film grain"),
        ];
        let missing = missing.iter().find(|(is_needed, _)| *is_needed);
        missing.map_or(Ok(()), |(_, tool)| Err(Error::Unsupported(tool)))
    }
}

/// Whether both share their samples.
fn is_same(a: &Picture, b: &Picture) -> bool {
    match (a, b) {
        (Picture::Eight(a), Picture::Eight(b)) => Arc::ptr_eq(a, b),
        (Picture::Sixteen(a), Picture::Sixteen(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// How many bytes its samples take.
fn bytes(picture: &Picture) -> u64 {
    fn of<S: Sample>(frame: &Canvas<S>) -> u64 {
        let planes = 0..frame.format().layout.planes();
        let samples = planes.map(|plane| frame.stored(plane).samples().len() as u64);
        samples.sum::<u64>() * u64::from(S::BITS / 8)
    }
    match picture {
        Picture::Eight(frame) => of(frame),
        Picture::Sixteen(frame) => of(frame),
    }
}
