//! Decodes pictures.

pub(crate) mod codes;

mod arithmetic;
mod canvas;
mod compensate;
mod contexts;
mod kept;
mod levels;
mod macroblock;
mod motion;
mod order;
mod picture;
mod predict;
mod quantizer;
mod smooth;
mod starts;
mod transform;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::fmt;
use core::mem;

use media_picture::Picture;

use crate::bits::Bits;
use crate::decoder::kept::{Kept, Reference};
use crate::decoder::macroblock::Tools;
use crate::decoder::picture::Building;
use crate::{Error, Feature, Interlacing, Kind, Sets, Slice, SliceKind, Structure, Unit};

/// Decodes pictures from the units of a stream.
///
/// So far, it can't decode B pictures, which depend on two others at once, or interlaced ones. Their slices are refused,
/// each with the [`Feature`] that is missing. A picture that depends on one of those comes with [`Shown::is_damaged`].
///
/// ```no_run
/// use media_h264::{Decoder, Sets, Units};
///
/// # fn main() -> Result<(), media_h264::Error> {
/// # let stream = &[];
/// // Up to 100 MB for all pictures that it has.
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

    /// How many bytes the samples of all pictures may take.
    most: u64,

    tools: Tools,

    /// The picture that the last slice belongs to.
    current: Option<Current>,

    /// Those before it that others need, or that nobody has taken yet.
    kept: Kept,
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

    /// Whether a part of it is missing or broken, or it depends on a picture of which that is true. Whatever could not
    /// be decoded is gray, and in place of a picture that is missing it depends on another one.
    ///
    /// If a picture is lost before it gets here, the decoder only knows if the numbers of those after it show that.
    pub is_damaged: bool,
}

/// A picture that is not finished, or that was the last one to be.
struct Current {
    /// Its last slice.
    slice: Slice,

    time: Option<i64>,

    /// Whether one of its slices was broken or refused.
    is_damaged: bool,

    state: State,
}

/// How far a picture is.
enum State {
    /// None of its slices could be decoded so far.
    Missing,

    Started(Samples),

    /// It is kept, or known to be missing.
    Finished,
}

/// The samples of a picture while it is decoded.
enum Samples {
    /// With 8 bits each.
    Eight(Box<Building<u8>>),

    /// With more.
    Sixteen(Box<Building<u16>>),
}

/// The pictures that a slice can refer to, with samples of the same kind as its own.
enum References {
    /// With 8 bits each.
    Eight(Vec<Reference<u8>>),

    /// With more.
    Sixteen(Vec<Reference<u16>>),
}

impl Decoder {
    /// `sets` has the parameter sets that the stream doesn't have itself, as in MP4 files
    /// ([`Setup::sets`](crate::Setup::sets)).
    ///
    /// `most` is how many bytes the samples may take of all pictures that it has at the same time. That is the one that it
    /// works on, up to 16 others that later ones can depend on, and those that [`next_picture`](Self::next_picture) has
    /// not given yet. So take all that are ready after each unit. A few hundred bytes for each macroblock of 16x16
    /// samples of the first one come on top.
    #[must_use]
    pub fn new(sets: Sets, most: u64) -> Self {
        Self {
            sets,
            most,
            tools: Tools::new(),
            current: None,
            kept: Kept::new(),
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
                self.end_picture();
                self.sets.add(unit)
            }
            // The first two only come before a picture, like the parameter sets (section 7.4.1.2.3). After the others
            // comes one that doesn't depend on those before it, and says so itself.
            Kind::Delimiter | Kind::Information | Kind::EndOfSequence | Kind::EndOfStream => {
                self.end_picture();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Says that no more units come, so that all pictures are ready, even if a part of the last one is missing.
    ///
    /// Another stream can follow, or another part of this one. It has to start with a picture that doesn't depend on
    /// others.
    pub fn finish(&mut self) {
        self.end_picture();
        self.kept.clear();
    }

    /// The next picture that is ready, in the order in which they are to be shown. A picture is ready once no other can
    /// come before it any more, as far as the stream says, which can be up to 16 pictures later.
    ///
    /// None is left out, even if the stream says that those before a new start need not be shown
    /// (`no_output_of_prior_pics_flag`).
    pub fn next_picture(&mut self) -> Option<Shown> {
        self.kept.take()
    }

    /// Makes the current picture whole. No slice can belong to it any more.
    fn end_picture(&mut self) {
        self.finish_picture();
        self.current = None;
    }

    fn push_slice(&mut self, unit: &Unit<'_>, time: Option<i64>) -> Result<(), Error> {
        let payload = unit.payload();
        let opened = self.sets.open(unit, &payload);
        if opened.is_err() {
            self.lose(unit);
        }
        let (slice, bits) = opened?;
        // It has the same as others, for the case that they are lost.
        if slice.redundant > 0 {
            return check(&slice);
        }
        let is_next =
            (self.current.as_ref()).is_none_or(|current| slice.starts_picture(&current.slice));
        if is_next {
            // Even if this one is refused, those after it don't belong to the last picture any more, and what it says
            // about others counts.
            self.end_picture();
            let started = self.kept.start(&slice);
            if started.is_err() {
                self.kept.lose();
            }
            started?;
            self.current = Some(Current {
                slice,
                time,
                is_damaged: false,
                state: State::Missing,
            });
        } else if let Some(current) = &mut self.current {
            current.slice = slice;
        }
        let Some(current) = &mut self.current else {
            return Ok(());
        };
        let result = current.decode(bits, &self.kept, self.most, &mut self.tools);
        current.is_damaged |= result.is_err();
        if matches!(&current.state, State::Started(samples) if samples.left() == 0) {
            self.finish_picture();
        }
        result
    }

    /// Notes that nobody knows what the slice in this unit says. If it may be the only one of a picture that others
    /// need, that is lost.
    fn lose(&mut self, unit: &Unit<'_>) {
        let is_part = self.current.as_ref().is_some_and(|current| {
            let is_open = !matches!(current.state, State::Finished);
            is_open && current.slice.idr.is_some() == (unit.kind == Kind::IdrSlice)
        });
        if unit.importance > 0 && !is_part {
            self.kept.lose();
        }
    }

    /// Keeps the current picture, unless it already is, so that it is ready when its turn comes.
    fn finish_picture(&mut self) {
        let Some(current) = &mut self.current else {
            return;
        };
        let shown = match mem::replace(&mut current.state, State::Finished) {
            State::Finished => return,
            State::Missing => None,
            State::Started(samples) => Some(Shown {
                time: current.time,
                is_damaged: current.is_damaged || samples.left() > 0 || samples.is_damaged(),
                picture: samples.finish(),
            }),
        };
        self.kept.store(&current.slice, shown);
    }
}

impl Current {
    /// Decodes its last slice, whose macroblocks these bits have. All pictures together can take `most` bytes.
    fn decode(
        &mut self,
        bits: Bits<'_>,
        kept: &Kept,
        most: u64,
        tools: &mut Tools,
    ) -> Result<(), Error> {
        let slice = &self.slice;
        check(slice)?;
        let places = slice.lists.first().map(|list| kept.list(slice, list));
        let references = References::new(slice, kept, &places.unwrap_or_default())?;
        if let State::Missing = self.state {
            let left = most.saturating_sub(kept.bytes());
            let samples = Samples::new(slice, left).map_err(|error| match error {
                Error::OverLimit(_) => Error::OverLimit(most),
                other => other,
            })?;
            self.state = State::Started(samples);
        }
        let State::Started(samples) = &mut self.state else {
            // All macroblocks were there already.
            return Err(Error::Value("first_mb_in_slice"));
        };
        samples.decode(slice, &references, bits, tools)
    }
}

/// Shows how many pictures wait, not what is in them.
impl fmt::Debug for Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("most", &self.most)
            .field("ready", &self.kept.ready())
            .finish_non_exhaustive()
    }
}

/// Refuses slices that can't be decoded yet.
fn check(slice: &Slice) -> Result<(), Error> {
    let is_frame = slice.structure == Structure::Frame
        && slice.sequence.interlacing != Interlacing::Macroblocks;
    let missing = if slice.kind == SliceKind::B {
        Feature::Bidirectional
    } else if !is_frame {
        Feature::Fields
    } else {
        return Ok(());
    };
    Err(Error::Unsupported(missing))
}

/// Whether all samples of its picture have 8 bits.
fn has_eight_bits(slice: &Slice) -> bool {
    slice.sequence.luma_bits.max(slice.sequence.chroma_bits) == 8
}

impl References {
    /// The pictures at these places among those that are kept.
    fn new(slice: &Slice, kept: &Kept, places: &[Option<usize>]) -> Result<Self, Error> {
        Ok(if has_eight_bits(slice) {
            Self::Eight(kept.references(places)?)
        } else {
            Self::Sixteen(kept.references(places)?)
        })
    }
}

impl Samples {
    /// For the picture that this slice belongs to.
    fn new(slice: &Slice, most: u64) -> Result<Self, Error> {
        let set = &slice.sequence;
        if has_eight_bits(slice) {
            Ok(Self::Eight(Box::new(Building::new(set, most)?)))
        } else {
            Ok(Self::Sixteen(Box::new(Building::new(set, most)?)))
        }
    }

    /// Decodes a slice of the picture. It can refer to these others.
    fn decode(
        &mut self,
        slice: &Slice,
        references: &References,
        bits: Bits<'_>,
        tools: &mut Tools,
    ) -> Result<(), Error> {
        match (self, references) {
            (Self::Eight(picture), References::Eight(references)) => {
                picture.decode(slice, references, bits, tools)
            }
            (Self::Sixteen(picture), References::Sixteen(references)) => {
                picture.decode(slice, references, bits, tools)
            }
            // All slices of a picture have the same set, so this doesn't happen.
            _ => Err(Error::NoReference),
        }
    }

    /// Whether a part of it comes from a damaged picture.
    fn is_damaged(&self) -> bool {
        match self {
            Self::Eight(picture) => picture.is_damaged,
            Self::Sixteen(picture) => picture.is_damaged,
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
