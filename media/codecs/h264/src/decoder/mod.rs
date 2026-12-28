//! Decodes pictures.

pub(crate) mod codes;

mod canvas;
mod levels;
mod macroblock;
mod picture;
mod predict;
mod quantizer;
mod smooth;
mod transform;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use core::fmt;

use media_picture::Picture;

use crate::bits::Bits;
use crate::decoder::macroblock::Tools;
use crate::decoder::picture::Building;
use crate::{Entropy, Error, Feature, Interlacing, Kind, Sets, Slice, SliceKind, Structure, Unit};

/// Decodes pictures from the units of a stream.
///
/// So far, it can only decode those that don't depend on others, that are not interlaced, and whose
/// [`entropy`](crate::PictureSet::entropy) is [`Entropy::Cavlc`]. The slices of all others are refused, each with the
/// [`Feature`] that is missing.
///
/// ```no_run
/// use media_h264::{Decoder, Sets, Units};
///
/// # fn main() -> Result<(), media_h264::Error> {
/// # let stream = &[];
/// // Up to 100 MB for the pictures that it works on.
/// let mut decoder = Decoder::new(Sets::new(), 100_000_000);
/// for unit in Units::after_start_codes(stream)? {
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
pub struct Decoder {
    sets: Sets,

    /// How many bytes the samples of a picture may take.
    most: u64,

    tools: Tools,

    /// The picture that the last slice belongs to.
    current: Option<Current>,

    /// Pictures that nobody has taken yet.
    ready: VecDeque<Shown>,
}

/// A decoded picture.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Shown {
    /// Its planes are as the stream has them, so those of an RGB picture are green, blue and red
    /// ([`Color::matrix`](media_picture::Color::matrix) is 0 then).
    pub picture: Picture,

    /// What came with its first slice.
    pub time: Option<i64>,

    /// Whether a part of it is missing or broken. Whatever could not be decoded is gray.
    pub is_damaged: bool,
}

/// A picture that is not finished, or that was the last one to be.
struct Current {
    /// Its last slice.
    slice: Slice,

    time: Option<i64>,

    /// Whether one of its slices was broken.
    is_damaged: bool,

    /// Nothing once it is finished.
    samples: Option<Samples>,
}

/// The samples of a picture while it is decoded.
enum Samples {
    /// With 8 bits each.
    Eight(Box<Building<u8>>),

    /// With more.
    Sixteen(Box<Building<u16>>),
}

impl Decoder {
    /// `sets` has the parameter sets that the stream doesn't have itself, as in MP4 files
    /// ([`Setup::sets`](crate::Setup::sets)). `most` is how many bytes the samples of the pictures may take that it
    /// works on. Those that [`next_picture`](Self::next_picture) has not given yet don't count.
    #[must_use]
    pub fn new(sets: Sets, most: u64) -> Self {
        Self {
            sets,
            most,
            tools: Tools::new(),
            current: None,
            ready: VecDeque::new(),
        }
    }

    /// Decodes a unit, after which pictures may be ready. `time` is that of the picture that the unit belongs to, in
    /// any unit. Kinds of unit that don't matter for decoding change nothing.
    ///
    /// # Errors
    ///
    /// If the unit is broken, or needs something that this crate can't do. The decoder can go on with the next one. If
    /// it was a slice of a picture that has others, the picture comes with [`Shown::is_damaged`]. That is so even for one
    /// that comes twice, but not once the picture is whole.
    pub fn push(&mut self, unit: &Unit<'_>, time: Option<i64>) -> Result<(), Error> {
        match unit.kind {
            Kind::Slice | Kind::IdrSlice | Kind::Partition => self.push_slice(unit, time),
            Kind::SequenceSet | Kind::PictureSet => {
                self.finish();
                self.sets.add(unit)
            }
            // The first two only come before a picture, like the parameter sets (section 7.4.1.2.3).
            Kind::Delimiter | Kind::Information | Kind::EndOfSequence | Kind::EndOfStream => {
                self.finish();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Says that no more units come, so that the last picture is ready even if a part of it is missing.
    ///
    /// Another stream can follow, or another part of this one.
    pub fn finish(&mut self) {
        self.finish_picture();
        self.current = None;
    }

    /// The next picture that is ready, in the order in which they are to be shown.
    pub fn next_picture(&mut self) -> Option<Shown> {
        self.ready.pop_front()
    }

    fn push_slice(&mut self, unit: &Unit<'_>, time: Option<i64>) -> Result<(), Error> {
        let payload = unit.payload();
        let (slice, bits) = self.sets.open(unit, &payload)?;
        // It has the same as others, for the case that they are lost.
        if slice.redundant > 0 {
            return check(&slice);
        }
        let is_next =
            (self.current.as_ref()).is_none_or(|current| slice.starts_picture(&current.slice));
        if is_next {
            // Even if this one is refused, those after it don't belong to the last picture any more.
            self.finish();
        }
        check(&slice)?;
        if is_next {
            let samples = Samples::new(&slice, self.most)?;
            self.current = Some(Current {
                slice,
                time,
                is_damaged: false,
                samples: Some(samples),
            });
        } else if let Some(current) = &mut self.current {
            current.slice = slice;
        }
        let Some(current) = &mut self.current else {
            return Ok(());
        };
        let Some(samples) = &mut current.samples else {
            // All macroblocks were there already.
            return Err(Error::Value("first_mb_in_slice"));
        };
        let result = samples.decode(&current.slice, bits, &mut self.tools);
        current.is_damaged |= result.is_err();
        if samples.left() == 0 {
            self.finish_picture();
        }
        result
    }

    /// Makes the current picture ready, unless it is already.
    fn finish_picture(&mut self) {
        let Some(current) = &mut self.current else {
            return;
        };
        let Some(samples) = current.samples.take() else {
            return;
        };
        let is_damaged = current.is_damaged || samples.left() > 0;
        self.ready.push_back(Shown {
            picture: samples.finish(),
            time: current.time,
            is_damaged,
        });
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

/// Refuses slices that can't be decoded yet.
fn check(slice: &Slice) -> Result<(), Error> {
    let is_frame = slice.structure == Structure::Frame
        && slice.sequence.interlacing != Interlacing::Macroblocks;
    let missing = if slice.kind != SliceKind::I {
        Feature::References
    } else if slice.picture.entropy != Entropy::Cavlc {
        Feature::Cabac
    } else if !is_frame {
        Feature::Fields
    } else {
        return Ok(());
    };
    Err(Error::Unsupported(missing))
}

impl Samples {
    /// For the picture that this slice belongs to.
    fn new(slice: &Slice, most: u64) -> Result<Self, Error> {
        let set = &slice.sequence;
        if set.luma_bits.max(set.chroma_bits) == 8 {
            Ok(Self::Eight(Box::new(Building::new(set, most)?)))
        } else {
            Ok(Self::Sixteen(Box::new(Building::new(set, most)?)))
        }
    }

    fn decode(&mut self, slice: &Slice, bits: Bits<'_>, tools: &mut Tools) -> Result<(), Error> {
        match self {
            Self::Eight(picture) => picture.decode(slice, bits, tools),
            Self::Sixteen(picture) => picture.decode(slice, bits, tools),
        }
    }

    /// How many macroblocks are missing.
    fn left(&self) -> usize {
        match self {
            Self::Eight(picture) => picture.left,
            Self::Sixteen(picture) => picture.left,
        }
    }

    fn finish(self) -> Picture {
        match self {
            Self::Eight(picture) => picture.finish(),
            Self::Sixteen(picture) => picture.finish(),
        }
    }
}
