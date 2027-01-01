//! Decodes pictures.

mod camera;

pub use camera::Camera;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use core::fmt;
use core::ops::Shr;

use media_picture::{Edges, Frame as Canvas, Picture, Sample};

use crate::frame::Group;
use crate::tile::{Kept, State, Tile};
use crate::{Error, Frame, Header, Headers, Kind, Layer, Size, Unit};

/// Includes a picture that waits for a better layer and one whose tiles are still coming.
const OUTPUTS: usize = 8;

/// Decodes pictures from the units of a stream.
///
/// Give it all units from a keyframe on, including frames that are hidden or shown only later. It keeps up to
/// eight pictures for prediction. Missing references give [`Error::NoReference`]. Film grain is added only to
/// displayed pictures, leaving all reference samples unchanged.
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

    /// Budget for pictures, saved tables and decoding buffers.
    most: u64,

    /// The frame of which some tiles are still missing.
    current: Option<Current>,

    /// The frames that others can depend on. Each is in the same slot as its header is in `headers`, except while the frame
    /// after it is decoded: that is only stored once it is done, while its header is there from the start.
    slots: [Option<Arc<Kept>>; 8],

    /// Whether to give every shown picture in the first operating point.
    all_layers: bool,

    /// The best picture so far of those that show the same moment in several layers.
    waiting: Option<Shown>,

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

    /// Its sizes, including the width and height the encoder intended for display. When a frame is shown again,
    /// these are still the sizes from its original header.
    pub size: Size,

    /// The layer that shows it. For an earlier frame shown again this comes from the new header.
    pub layer: Layer,

    /// What came with the header of its frame, or with the unit that says that an earlier frame is shown.
    pub time: Option<i64>,

    /// Whether a part of it or a reference it uses is missing or broken. Undecoded areas are gray.
    /// If an area could not be decoded, the picture is shown without film grain.
    pub is_damaged: bool,
}

/// A frame that is not finished.
struct Current {
    frame: Arc<Frame>,

    time: Option<i64>,

    samples: Samples,

    /// The unpadded output for film grain, reserved before decoding so finishing cannot fail.
    display: Option<Picture>,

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

impl Decoder {
    /// `most` limits the bytes held for pictures, block tables, saved probabilities, motion, segments and buffers
    /// for prediction and filtering. It includes separate copies for film grain. It counts shared tables and
    /// samples once and allows for the largest tables the frame can need. It excludes headers, fixed scratch
    /// space and allocator overhead, including temporary copies when a table grows.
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
            all_layers: false,
            waiting: None,
            ready: VecDeque::with_capacity(OUTPUTS),
        }
    }

    /// Gives every shown picture of the first operating point, in stream order, even if another
    /// spatial layer shows the same moment at a higher quality. Hidden frames stay hidden.
    /// By default [`next_picture`](Self::next_picture) gives only the best layer for each moment.
    #[must_use]
    pub fn all_layers(mut self) -> Self {
        self.release();
        self.all_layers = true;
        self
    }

    /// What the decoder has read so far, including the header of any frame still waiting for tiles.
    /// Clone it to inspect a packet without decoding it or changing the decoder.
    #[must_use]
    pub const fn headers(&self) -> &Headers {
        &self.headers
    }

    /// Decodes a unit, after which pictures may be ready. `time` is that of the packet that it is in, in any unit. All
    /// units have to come here, in the order of the stream.
    ///
    /// # Errors
    ///
    /// If the unit is broken, or needs something that this crate can't do. The decoder can go on with the next one. If
    /// it had tiles of a frame, the picture comes all the same, with [`Shown::is_damaged`]. If its header can't be read or
    /// asks for what is not supported, there is no picture, and the tiles that follow are skipped.
    /// If showing an earlier frame with film grain exceeds the limit, the unit is consumed and its reference
    /// changes still take effect, but it produces no picture.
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

                    // Restoring a keyframe changes all slots even when there is no room to display it.
                    self.store(Some(&kept));
                    let display = if kept.has_gaps || kept.frame.grain.is_none() {
                        None
                    } else {
                        self.display(&kept.frame, self.most.saturating_sub(self.bytes()))?
                    };
                    self.show(&kept, display, time, unit.layer.unwrap_or_default());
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
    /// Unless [`all_layers`](Self::all_layers) was asked for, only the best layer is given.
    /// It may be known only once the next packet comes, or with [`Unit::DELIMITER`].
    pub fn next_picture(&mut self) -> Option<Shown> {
        self.ready.pop_front()
    }

    /// Only a frame with grain needs its own display samples. The reference keeps the original ones.
    fn display(&self, frame: &Frame, left: u64) -> Result<Option<Picture>, Error> {
        let Some(grain) = &frame.grain else {
            return Ok(None);
        };
        if grain.luma.is_empty()
            && !grain.is_from_luma
            && grain.cb.points.is_empty()
            && grain.cr.points.is_empty()
        {
            return Ok(None);
        }
        let format = frame.format();
        let result = if frame.sequence.bits == 8 {
            Canvas::<u8>::new(format, Edges::default(), left).map(Picture::from)
        } else {
            Canvas::<u16>::new(format, Edges::default(), left).map(Picture::from)
        };
        result.map(Some).map_err(|error| match error {
            media_picture::Error::TooLarge(_) => Error::OverLimit(self.most),
            _ => Error::Memory,
        })
    }

    /// Starts a frame, whose tiles come next.
    fn start(&mut self, frame: Arc<Frame>, time: Option<i64>) -> Result<(), Error> {
        frame.check_width()?;
        let mut left = self.most.saturating_sub(self.bytes());
        let display = if frame.is_shown && frame.grain.is_some() {
            // Even without padding, the clean reference needs at least as much as the display.
            let each = left.saturating_sub(frame.block_bytes()) / 2;
            self.display(&frame, each)?
        } else {
            None
        };
        if let Some(picture) = &display {
            left -= bytes(picture);
        }
        let samples = self.samples(&frame, left, false)?;
        self.current = Some(Current {
            frame,
            time,
            samples,
            display,
            next: 0,
            is_damaged: false,
        });
        Ok(())
    }

    /// Allocates the workspace for a frame or a camera, after setting aside its output.
    fn samples(&self, frame: &Frame, left: u64, is_camera: bool) -> Result<Samples, Error> {
        let samples = if frame.sequence.bits == 8 {
            State::start(frame, &self.slots, left, is_camera)
                .map(|state| Samples::Eight(Box::new(state)))
        } else {
            State::start(frame, &self.slots, left, is_camera)
                .map(|state| Samples::Sixteen(Box::new(state)))
        };
        samples.map_err(|error| match error {
            Error::OverLimit(_) => Error::OverLimit(self.most),
            other => other,
        })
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
        let kept = Arc::new(current.samples.keep(current.frame, current.is_damaged));
        self.store(Some(&kept));
        if kept.frame.is_shown {
            self.show(&kept, current.display, current.time, kept.frame.layer);
        }
    }

    /// Puts a frame into the slots where its header is, and drops those whose header is not there any more.
    fn store(&mut self, new: Option<&Arc<Kept>>) {
        for (number, slot) in (0..).zip(&mut self.slots) {
            let header = self.headers.slot(number);
            let is_there =
                |kept: &&Arc<Kept>| header.is_some_and(|it| Arc::ptr_eq(it, &kept.frame));
            let kept = new.filter(is_there).or(slot.as_ref().filter(is_there));
            *slot = kept.cloned();
        }
    }

    /// Gives a frame out, once it is clear that no better one shows the same.
    fn show(&mut self, kept: &Kept, display: Option<Picture>, time: Option<i64>, layer: Layer) {
        let picture = if let (Some(grain), Some(mut output)) = (&kept.frame.grain, display)
            && !kept.has_gaps
        {
            grain.render(&kept.picture, &mut output);
            output
        } else {
            kept.picture.clone()
        };
        let shown = Shown {
            picture,
            size: kept.frame.size,
            layer,
            time,
            is_damaged: kept.is_damaged,
        };
        if self.all_layers {
            self.ready.push_back(shown);
            return;
        }
        let is_better =
            |before: &Shown| before.layer.spatial < layer.spatial && before.time == time;
        if self.waiting.as_ref().is_some_and(is_better) {
            self.waiting = None;
        }
        self.release();
        // The upper bits stand for layers that differ in size or quality.
        let layers =
            (kept.frame.sequence.points.first()).map_or(0, |point| point.layers.shr(8_u32));
        if layers
            .checked_ilog2()
            .is_some_and(|best| u32::from(layer.spatial) < best)
        {
            self.waiting = Some(shown);
        } else {
            self.ready.push_back(shown);
        }
    }

    /// Notes that nothing better comes than the picture that waits for that.
    fn release(&mut self) {
        self.ready.extend(self.waiting.take());
    }

    /// How many bytes the samples and saved tables of its finished pictures take.
    fn bytes(&self) -> u64 {
        let kept = self.slots.iter().flatten().map(|kept| &kept.picture);
        let waiting = self.waiting.iter().map(|shown| &shown.picture);
        let ready = self.ready.iter().map(|shown| &shown.picture);

        // One picture can be in several slots and shown several times. There are only eight slots and eight outputs.
        let mut all = [None; 8 + OUTPUTS];
        let mut count = 0;
        let mut total = 0;
        for (index, slot) in self.slots.iter().enumerate() {
            if let Some(kept) = slot {
                total += kept.bytes_before(&self.slots[..index]);
            }
        }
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

    /// The picture after filtering and widening, and the state for later frames.
    fn keep(self, frame: Arc<Frame>, damaged: bool) -> Kept {
        match self {
            Self::Eight(state) => state.keep(frame, damaged),
            Self::Sixteen(state) => state.keep(frame, damaged),
        }
    }
}

impl Frame {
    /// The upscaler needs room to widen all planes.
    fn check_width(&self) -> Result<(), Error> {
        // Upscaling must increase even the width of the narrowest plane (section 7.16).
        let step = self.sequence.layout.step(1).0;
        if self.size.superres_denominator != 8
            && self.size.width.div_ceil(step) <= self.size.coded_width.div_ceil(step)
        {
            return Err(Error::Value("use_superres"));
        }
        Ok(())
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
