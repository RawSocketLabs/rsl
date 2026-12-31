//! HEVC decoding, starting with the entropy-coded data of each subset.

mod access;
mod arithmetic;
mod contexts;
mod deblock;
mod intra;
mod inverse;
mod map;
mod quantizer;
mod residual;
mod sao;
mod segments;
mod tree;

use access::Access;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use arithmetic::Arithmetic;
use contexts::Contexts;

use media_picture::{Picture, Sample};
use segments::Pending;

use crate::{Error, Kind, Sets, Unit};

/// Decodes base-layer H.265 pictures, one NAL unit at a time.
///
/// Supply parameter sets from the track configuration or let the stream
/// supply them. Take all available pictures after each unit. Only complete
/// intra-coded pictures are supported.
pub struct Decoder {
    /// Active parameter sets, including replacements in the byte stream.
    sets: Sets,

    /// Limit on picture storage and input-sized slice allocations.
    most: u64,

    /// Bytes in pictures that have not been taken yet.
    queued: u64,

    /// Leading-picture rule of the associated random access point.
    access: Access,

    /// The picture that the next segment can continue.
    current: Option<Current>,

    /// Completed pictures for the caller.
    ready: VecDeque<Shown>,
}

/// A reconstructed picture marked for output.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Shown {
    /// Planes in coded order, with the conformance window applied.
    pub picture: Picture,

    /// The time supplied with the first slice.
    pub time: Option<i64>,
}

/// One sample representation covers every plane of a picture.
enum Current {
    /// All coded samples fit in one byte.
    Eight(Pending<u8>),

    /// One or more components need two bytes.
    Sixteen(Pending<u16>),
}

impl Decoder {
    /// `most` limits decoded samples (including queued pictures), per-block
    /// metadata, the unescaped slice copy and the entry point table together,
    /// in bytes. Fixed scratch space and parameter sets are additional.
    #[must_use]
    pub fn new(sets: Sets, most: u64) -> Self {
        Self {
            sets,
            most,
            queued: 0,
            access: Access::Start,
            current: None,
            ready: VecDeque::new(),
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
                    self.access = Access::Start;
                }
                result
            }
            Kind::VideoSet | Kind::SequenceSet | Kind::PictureSet => {
                let boundary = self.boundary();
                self.sets.add(unit)?;
                boundary
            }
            Kind::Delimiter | Kind::PrefixSei => self.boundary(),
            Kind::EndOfSequence | Kind::EndOfStream => self.finish(),
            _ => Ok(()),
        }
    }

    /// End a stream. Completed pictures stay available.
    ///
    /// # Errors
    ///
    /// Reports and discards an incomplete picture.
    pub fn finish(&mut self) -> Result<(), Error> {
        self.access = Access::Start;
        self.boundary()
    }

    fn boundary(&mut self) -> Result<(), Error> {
        if self.current.take().is_some() {
            self.access = Access::Start;
            Err(Error::Short)
        } else {
            Ok(())
        }
    }

    /// Take a complete picture in decoding order. Omit pictures marked
    /// for no output and RASL pictures suppressed at random access.
    pub fn next_picture(&mut self) -> Option<Shown> {
        let shown = self.ready.pop_front()?;
        self.queued -= shown.picture.sample_bytes();
        Some(shown)
    }

    fn slice(&mut self, number: u8, unit: &Unit<'_>, time: Option<i64>) -> Result<(), Error> {
        let previous = self.current.take();
        let used = match &previous {
            Some(Current::Eight(p)) => p.bytes,
            Some(Current::Sixteen(p)) => p.bytes,
            None => 0,
        };
        let left = self.most - self.queued - used;
        let mut segment = self.sets.slice_limited(unit, left)?;
        let available = left
            .checked_sub(segment.bytes())
            .ok_or(Error::Limit("slice storage"))?;
        let mut current = match (segment.first, previous) {
            (true, None) => {
                let s = segment.sets.sequence;
                if s.luma_bits <= 8 && (s.layout.planes() == 1 || s.chroma_bits <= 8) {
                    Current::Eight(Pending::new(unit, &mut segment, time, available)?)
                } else {
                    Current::Sixteen(Pending::new(unit, &mut segment, time, available)?)
                }
            }
            (false, Some(current)) => current,
            (true, Some(_)) => return Err(Error::Short),
            (false, None) => return Err(Error::Value("missing first slice")),
        };
        let complete = match &mut current {
            Current::Eight(p) => p.read(unit, &mut segment)?,
            Current::Sixteen(p) => p.read(unit, &mut segment)?,
        };
        if !complete {
            self.current = Some(current);
            return Ok(());
        }
        self.access = self.access.after(number)?;
        if matches!(number, 8 | 9) && self.access == Access::Suppress {
            return Ok(());
        }
        let shown = match current {
            Current::Eight(p) => Self::output(p),
            Current::Sixteen(p) => Self::output(p),
        };
        if let Some(shown) = shown {
            self.ready.try_reserve(1).map_err(|_| Error::Allocation)?;
            self.queued += shown.picture.sample_bytes();
            self.ready.push_back(shown);
        }
        Ok(())
    }

    fn output<S: Sample>(picture: Pending<S>) -> Option<Shown> {
        picture.slice.output.then(|| Shown {
            picture: S::picture(Arc::new(picture.frame)),
            time: picture.time,
        })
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
