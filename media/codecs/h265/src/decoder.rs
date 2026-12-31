//! HEVC decoding, starting with the entropy-coded data of each subset.

mod access;
mod arithmetic;
mod buffer;
mod contexts;
mod deblock;
mod history;
mod inter;
mod interpolation;
mod intra;
mod inverse;
mod map;
mod motion;
mod quantizer;
mod residual;
mod sao;
mod segments;
mod tree;

use arithmetic::Arithmetic;
use buffer::Buffer;
use contexts::Contexts;

use media_picture::Picture;
use segments::Pending;

use crate::{Error, Kind, Sets, Unit, Usability};

/// Decodes base-layer H.265 pictures, one NAL unit at a time.
///
/// Supply parameter sets from the track configuration or let the stream
/// supply them. Take all available pictures after each unit, and again
/// after calling [`Self::finish`] to release delayed output.
pub struct Decoder {
    /// Active parameter sets, including replacements in the byte stream.
    sets: Sets,

    /// Limit on picture storage and input-sized slice allocations.
    most: u64,

    /// Completed pictures retained for reference or output.
    buffer: Buffer,

    /// The picture that the next segment can continue.
    current: Option<Current>,
}

/// A reconstructed picture marked for output.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Shown {
    /// Planes in coded order, with the conformance window applied.
    pub picture: Picture,

    /// The time supplied with the first slice.
    pub time: Option<i64>,

    /// Presentation hints from the active sequence, including the sample
    /// aspect ratio and the additional display window. A later parameter
    /// set replacement has no effect on a picture waiting for output.
    pub usability: Option<Usability>,
}

/// One sample representation covers every plane of a picture.
enum Current {
    /// All coded samples fit in one byte.
    Eight(Pending<u8>),

    /// One or more components need two bytes.
    Sixteen(Pending<u16>),
}

impl Decoder {
    /// `most` limits stored samples (including reference and queued pictures),
    /// block and motion data, sparse picture order history, the unescaped slice and the entry point table,
    /// in bytes. Fixed scratch space and parameter sets are additional.
    #[must_use]
    pub fn new(sets: Sets, most: u64) -> Self {
        Self {
            sets,
            most,
            buffer: Buffer::default(),
            current: None,
        }
    }

    /// Decode one unit. The time can be in any units, or absent.
    ///
    /// # Errors
    ///
    /// Invalid syntax, unsupported tools and insufficient storage return
    /// an error. A failed base-layer slice discards the partial picture.
    /// Resume at a random access picture to establish a new sequence.
    /// Slices and parameter sets for other layers return [`Error::Layer`]
    /// without disturbing decoding. Other units for those layers are ignored.
    pub fn push(&mut self, unit: &Unit<'_>, time: Option<i64>) -> Result<(), Error> {
        if unit.layer != 0 {
            return match unit.kind {
                Kind::Slice(_) | Kind::VideoSet | Kind::SequenceSet | Kind::PictureSet => {
                    Err(Error::Layer(unit.layer))
                }
                _ => Ok(()),
            };
        }
        match unit.kind {
            Kind::Slice(number) => {
                let result = self.slice(number, unit, time);
                if result.is_err() {
                    self.buffer.end();
                }
                result
            }
            Kind::VideoSet | Kind::SequenceSet | Kind::PictureSet => {
                let boundary = self.boundary();
                if let Some(id) = self.sets.update(unit)? {
                    self.buffer.history.changed(unit.kind, id);
                }
                boundary
            }
            Kind::Delimiter | Kind::PrefixSei => self.boundary(),
            Kind::EndOfSequence => {
                self.buffer.end();
                self.boundary()
            }
            Kind::EndOfStream => self.finish(),
            _ => Ok(()),
        }
    }

    /// End a sequence. Release delayed pictures in display order and
    /// discard the reference state. Parameter sets remain available.
    ///
    /// # Errors
    ///
    /// Reports and discards an incomplete picture.
    pub fn finish(&mut self) -> Result<(), Error> {
        self.buffer.flush()?;
        self.boundary()
    }

    fn boundary(&mut self) -> Result<(), Error> {
        if self.current.take().is_some() {
            self.buffer.end();
            Err(Error::Short)
        } else {
            Ok(())
        }
    }

    /// Whether a complete picture with this input time is still waiting
    /// for output. A later random access picture may discard it.
    ///
    /// Use a distinct time on each first slice to track one picture.
    /// This is false for incomplete and hidden pictures, and once a
    /// picture has been released to [`Self::next_picture`], even if the
    /// caller has not taken it yet. At end of input call [`Self::finish`].
    #[must_use]
    pub fn is_delayed(&self, time: i64) -> bool {
        self.buffer.is_delayed(time)
    }

    /// Take a complete picture in display order. Hidden pictures remain
    /// available for prediction. A random access start omits RASL pictures.
    pub fn next_picture(&mut self) -> Option<Shown> {
        self.buffer.take()
    }

    fn slice(&mut self, number: u8, unit: &Unit<'_>, time: Option<i64>) -> Result<(), Error> {
        let previous = self.current.take();
        let used = match &previous {
            Some(Current::Eight(p)) => p.bytes,
            Some(Current::Sixteen(p)) => p.bytes,
            None => 0,
        };
        let left = self.most - self.buffer.bytes() - used;
        let mut segment = self.sets.slice_limited(unit, left)?;
        if segment.bytes() > left {
            return Err(Error::Limit("slice storage"));
        }
        let budget = self.most - segment.bytes();
        if self.buffer.access.suppresses(number) {
            if previous.is_some() {
                return Err(Error::Short);
            }
            if segment.first {
                self.buffer.begin(number, unit, &segment, budget)?;
            }
            return Ok(());
        }
        let mut current = match (segment.first, previous) {
            (true, None) => {
                let order = self.buffer.begin(number, unit, &segment, budget)?;
                let available = budget - self.buffer.bytes();
                let s = segment.sets.sequence;
                if s.luma_bits <= 8 && (s.layout.planes() == 1 || s.chroma_bits <= 8) {
                    Current::Eight(Pending::new(unit, &mut segment, time, order, available)?)
                } else {
                    Current::Sixteen(Pending::new(unit, &mut segment, time, order, available)?)
                }
            }
            (false, Some(current)) => current,
            (true, Some(_)) => return Err(Error::Short),
            (false, None) => return Err(Error::Value("missing first slice")),
        };
        let available = budget - self.buffer.bytes();
        let complete = match &mut current {
            Current::Eight(p) => p.read(unit, &mut segment, &self.buffer, available)?,
            Current::Sixteen(p) => p.read(unit, &mut segment, &self.buffer, available)?,
        };
        if !complete {
            self.current = Some(current);
            return Ok(());
        }
        let usability = segment.sets.sequence.usability;
        match current {
            Current::Eight(p) => self.buffer.complete(p, usability),
            Current::Sixteen(p) => self.buffer.complete(p, usability),
        }
    }
}

/// One subset of a slice. Probability states survive a register restart.
struct Cabac<'data, 'state> {
    /// Arithmetic decoder for the current subset.
    bins: Arithmetic<'data>,

    /// Adaptive state, including persistent Rice statistics.
    ctx: &'state mut Contexts,
}

/// Square in samples of the plane it belongs to.
#[derive(Clone, Copy, Debug)]
struct Block {
    /// Horizontal coordinate of the left edge.
    x: usize,

    /// Vertical coordinate of the top edge.
    y: usize,

    /// Base-two logarithm of the side.
    log: u8,
}

impl Block {
    fn side(self) -> usize {
        1 << self.log
    }

    /// Children in coding order, top left to bottom right.
    fn quarters(self) -> [Self; 4] {
        let half = self.side() >> 1;
        core::array::from_fn(|i| Self {
            x: self.x + (i & 1) * half,
            y: self.y + (i >> 1) * half,
            log: self.log - 1,
        })
    }
}

/// A component of one transform unit, before decoding its residual.
#[derive(Clone, Copy, Debug)]
struct Transform {
    /// Extent on the component's own grid.
    area: Block,

    /// Plane index, with luma first.
    component: usize,

    /// Intra prediction direction or `None` for inter prediction.
    mode: Option<u8>,

    /// Whether the whole coding unit bypasses transform and quantization.
    bypass: bool,
}

impl Transform {
    fn depth(self, sequence: &crate::SequenceSet) -> u8 {
        if self.component == 0 {
            sequence.luma_bits
        } else {
            sequence.chroma_bits
        }
    }

    /// Magnitude bits of a signed transform coefficient (7.4.3.2.2).
    fn range(self, sequence: &crate::SequenceSet) -> u8 {
        if sequence.range.is_some_and(|r| r.extended_precision) {
            (self.depth(sequence) + 6).max(15)
        } else {
            15
        }
    }
}
