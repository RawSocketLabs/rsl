//! What a slice says before its macroblocks.

use alloc::sync::Arc;
use alloc::vec::Vec;

use media_picture::Layout;

use crate::bits::Bits;
use crate::{
    Entropy, Error, Feature, Interlacing, Kind, Mix, Order, PictureSet, SequenceSet, Unit,
};

/// What a slice says before its macroblocks (its header, section 7.3.3). A slice is a part of a picture that can be
/// decoded without the others of it. Many pictures have only one.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Slice {
    /// What holds for the sequence.
    pub sequence: Arc<SequenceSet>,

    /// What holds for this picture and others.
    pub picture: Arc<PictureSet>,

    /// How much others depend on it, from 0 to 3, as in [`Unit::importance`](crate::Unit::importance).
    pub importance: u8,

    /// Where in the picture it starts: so many macroblocks come before it.
    pub first: u32,

    /// What its macroblocks can refer to.
    pub kind: SliceKind,

    /// Which plane it has, from 0 on, if the planes are stored one after the other.
    pub plane: u8,

    /// The number of the frame among those that others need (`frame_num`), of which only the lowest bits are there.
    pub frame_num: u16,

    /// Whether it is for a frame or for a field.
    pub structure: Structure,

    /// For an IDR picture, a number that the next one doesn't have if that follows directly (`idr_pic_id`).
    pub idr: Option<u16>,

    /// When the picture is shown.
    pub place: Place,

    /// 0 if it is for everyone, and more if only for a decoder that has missed other slices.
    pub redundant: u8,

    /// Whether motion that is not stored follows from the blocks around (`direct_spatial_mv_pred_flag`), and not from
    /// that of another picture. Only for B slices.
    pub is_direct_spatial: bool,

    /// The pictures it can refer to: no list for I slices, one for P slices and two for B slices.
    pub lists: Vec<List>,

    /// By how many bits a sum of weighted samples is shifted down, for brightness and for color. It means nothing if
    /// the lists have no weights.
    pub weight_shifts: [u8; 2],

    /// What to do with the pictures kept so far.
    pub marking: Marking,

    /// Which of three tables arithmetic decoding starts from (`cabac_init_idc`). Not for I slices, which have their own.
    pub cabac_table: Option<u8>,

    /// The quantizer that it starts from, from -36 to 51.
    pub quantizer: i8,

    /// How the edges of blocks are smoothed.
    pub deblocking: Deblocking,
}

/// What the macroblocks of a slice can refer to (`slice_type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SliceKind {
    /// Only to others of the same picture.
    I,

    /// Also to one other picture each.
    P,

    /// Also to two other pictures each.
    B,
}

/// Whether something is for a frame or a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Structure {
    /// For all rows.
    Frame,

    /// For every second row, from the first on.
    TopField,

    /// For every second row, from the second on.
    BottomField,
}

/// When a picture is shown, in the way that [`Order`] says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// For [`Order::Stored`].
    Stored {
        /// The lowest bits of its place.
        low: u16,

        /// For a frame, how much later its bottom field is shown than the top one.
        bottom: i32,
    },

    /// For [`Order::Expected`].
    Expected {
        /// How much later than expected it is shown, and how much more of that the bottom field of a frame has.
        changes: [i32; 2],
    },

    /// For [`Order::AsStored`].
    AsStored,
}

/// Pictures that a slice can refer to. A decoder makes such a list by itself, and this says how it differs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct List {
    /// How many there are, from 1 to 32.
    pub len: u8,

    /// Which ones to move to the front, the first one first.
    pub moves: Vec<Move>,

    /// How much each counts, if slices say it.
    pub weights: Vec<Weight>,
}

/// A picture to move forward in a list (`modification_of_pic_nums_idc`, section 8.2.4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    /// 0: the one whose number is so much lower than that of the last one moved, or of the picture itself.
    Lower(u32),

    /// 1: the one whose number is so much higher.
    Higher(u32),

    /// 2: the long-term one with this number (`long_term_pic_num`).
    LongTerm(u8),
}

/// How much a picture counts in a prediction (section 7.4.3.2). The numbers are for Y, Cb and Cr.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Weight {
    /// Each sample is multiplied by this, from -128 to 128.
    pub factors: [i16; 3],

    /// This is added in the end.
    pub offsets: [i8; 3],
}

/// What to do with the pictures kept so far (section 7.4.3.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Marking {
    /// Nothing, and this picture isn't kept.
    None,

    /// For an IDR picture: forget all.
    Idr {
        /// Whether those that were not shown yet never will be (`no_output_of_prior_pics_flag`).
        hides_earlier: bool,

        /// Whether to keep this one as a long-term picture, with the index 0.
        is_long_term: bool,
    },

    /// Forget the oldest short-term one if there are too many.
    Oldest,

    /// Do each of these in turn.
    Steps(Vec<Mark>),
}

/// A thing to do with a picture that was kept (`memory_management_control_operation`, table 7-9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// 1: forget the short-term one whose number is lower by this.
    Forget(u32),

    /// 2: forget the long-term one with this number.
    ForgetLongTerm(u8),

    /// 3: make a short-term one a long-term one.
    MakeLongTerm {
        /// How much lower its number is.
        lower: u32,

        /// The index that it gets.
        index: u8,
    },

    /// 4: keep only the long-term ones whose index is lower than this.
    LimitLongTerm(u8),

    /// 5: forget all.
    ForgetAll,

    /// 6: keep this picture as a long-term one with this index.
    KeepLongTerm(u8),
}

/// How the edges of blocks are smoothed (section 7.4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Deblocking {
    /// Which edges are.
    pub edges: Smoothed,

    /// How much sooner a step counts as an edge, from -12 to 12 (`FilterOffsetA`).
    pub alpha: i8,

    /// How much more the samples next to it may differ, from -12 to 12 (`FilterOffsetB`).
    pub beta: i8,
}

/// Which edges of blocks are smoothed (`disable_deblocking_filter_idc`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Smoothed {
    /// 0: all.
    All,

    /// 1: none.
    None,

    /// 2: all but those between two slices.
    Inside,
}

impl Slice {
    /// `payload` is what the unit has after its first byte. The parameter sets are the ones that it names. Also gives
    /// the bits that follow, with the macroblocks.
    pub(crate) fn read<'a>(
        unit: &Unit<'_>,
        payload: &'a [u8],
        sequence: &Arc<SequenceSet>,
        picture: &Arc<PictureSet>,
    ) -> Result<(Self, Bits<'a>), Error> {
        let is_idr = unit.kind == Kind::IdrSlice;
        if is_idr && unit.importance == 0 {
            return Err(Error::Value("nal_ref_idc of an IDR picture"));
        }
        let mut bits = Bits::new(payload)?;
        let first = bits.number("first_mb_in_slice")?;
        let kind = SliceKind::read(&mut bits)?;
        if kind != SliceKind::I && (is_idr || sequence.references == 0) {
            return Err(Error::Value("slice_type"));
        }
        // The number of the picture parameter set, which has been read already.
        bits.number("pic_parameter_set_id")?;
        let color_plane = if sequence.has_separate_planes {
            read_plane(&mut bits)?
        } else {
            0
        };
        let [low, high, ..] = bits.take(sequence.frame_num_bits.into())?.to_le_bytes();
        let frame_num = u16::from_le_bytes([low, high]);
        if is_idr && frame_num != 0 {
            return Err(Error::Value("frame_num"));
        }
        let structure = Structure::read(&mut bits, sequence.interlacing)?;
        let first = structure.address(first, sequence)?;
        let idr = if is_idr {
            let number = bits.number("idr_pic_id")?;
            Some(u16::try_from(number).map_err(|_| Error::Value("idr_pic_id"))?)
        } else {
            None
        };
        let has_bottom = picture.has_bottom_order && structure == Structure::Frame;
        let place = Place::read(&mut bits, &sequence.order, has_bottom)?;
        let redundant = if picture.has_redundant {
            bits.small(127, "redundant_pic_cnt")?
        } else {
            0
        };
        let is_direct_spatial = kind == SliceKind::B && bits.flag()?;
        let numbers = Numbers::of(sequence, structure);
        let mut lists = numbers.read_lists(&mut bits, kind, picture.references)?;
        let has_weights = match kind {
            SliceKind::I => false,
            SliceKind::P => picture.is_weighted,
            SliceKind::B => picture.mix == Mix::Stored,
        };
        let weight_shifts = if has_weights {
            let has_color = sequence.layout != Layout::Gray && !sequence.has_separate_planes;
            read_weights(&mut bits, has_color, &mut lists)?
        } else {
            [0; 2]
        };
        let marking = if unit.importance == 0 {
            Marking::None
        } else if is_idr {
            Marking::Idr {
                hides_earlier: bits.flag()?,
                is_long_term: numbers.read_is_long_term(&mut bits)?,
            }
        } else if bits.flag()? {
            Marking::Steps(numbers.read_marks(&mut bits)?)
        } else {
            Marking::Oldest
        };
        let has_table = picture.entropy == Entropy::Cabac && kind != SliceKind::I;
        let cabac_table = if has_table {
            Some(bits.small(2, "cabac_init_idc")?)
        } else {
            None
        };
        let quantizer = i32::from(picture.quantizer).checked_add(bits.signed("slice_qp_delta")?);
        let quantizer = quantizer.and_then(|quantizer| i8::try_from(quantizer).ok());
        let range = -sequence.quantizer_offset()..=51;
        let quantizer = quantizer.filter(|quantizer| range.contains(quantizer));
        let deblocking = if picture.has_deblocking {
            Deblocking::read(&mut bits)?
        } else {
            Deblocking::USUAL
        };
        let slice = Self {
            sequence: Arc::clone(sequence),
            picture: Arc::clone(picture),
            importance: unit.importance,
            first,
            kind,
            plane: color_plane,
            frame_num,
            structure,
            idr,
            place,
            redundant,
            is_direct_spatial,
            lists,
            weight_shifts,
            marking,
            cabac_table,
            quantizer: quantizer.ok_or(Error::Value("slice_qp_delta"))?,
            deblocking,
        };
        Ok((slice, bits))
    }

    /// The number of the picture parameter set that a slice names.
    pub(crate) fn picture_id(payload: &[u8]) -> Result<u8, Error> {
        let mut bits = Bits::new(payload)?;
        bits.number("first_mb_in_slice")?;
        bits.number("slice_type")?;
        bits.small(255, "pic_parameter_set_id")
    }

    /// Whether this is of another picture than the slice `before` it (section 7.4.1.2.4). The two fields of a frame
    /// are two pictures. Slices that are [`redundant`](Self::redundant) tell nothing about that.
    #[must_use]
    pub fn starts_picture(&self, before: &Self) -> bool {
        self.frame_num != before.frame_num
            || self.picture.id != before.picture.id
            // Another set with the same number may only come with another picture.
            || self.sequence != before.sequence
            || self.structure != before.structure
            || (self.importance == 0) != (before.importance == 0)
            || self.idr != before.idr
            || self.place != before.place
    }
}

impl SliceKind {
    fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        // From 5 on, all slices of the picture are of the same kind.
        match bits.number_to(9, "slice_type")? % 5 {
            0 => Ok(Self::P),
            1 => Ok(Self::B),
            2 => Ok(Self::I),
            _ => Err(Error::Unsupported(Feature::Switching)),
        }
    }

    /// How many lists of pictures there are to refer to.
    const fn lists(self) -> usize {
        match self {
            Self::I => 0,
            Self::P => 1,
            Self::B => 2,
        }
    }
}

impl Structure {
    fn read(bits: &mut Bits<'_>, interlacing: Interlacing) -> Result<Self, Error> {
        Ok(if interlacing == Interlacing::None || !bits.flag()? {
            Self::Frame
        } else if bits.flag()? {
            Self::BottomField
        } else {
            Self::TopField
        })
    }

    /// The number of the field among the two of a frame: 0 for the top one and 1 for the bottom one.
    pub(crate) const fn field(self) -> Option<usize> {
        match self {
            Self::Frame => None,
            Self::TopField => Some(0),
            Self::BottomField => Some(1),
        }
    }

    /// Where the macroblock is that `first_mb_in_slice` means. It counts pairs if they can be stored as fields.
    fn address(self, first: u32, sequence: &SequenceSet) -> Result<u32, Error> {
        let is_frame = self == Self::Frame;
        let is_paired = is_frame && sequence.interlacing == Interlacing::Macroblocks;
        let rows = if is_frame {
            sequence.height
        } else {
            sequence.height / 2
        };
        let address = first.checked_mul(if is_paired { 2 } else { 1 });
        let address = address.filter(|&address| address < sequence.width * rows);
        address.ok_or(Error::Value("first_mb_in_slice"))
    }
}

impl Place {
    /// `has_bottom` says whether the two fields of a frame have a place each.
    fn read(bits: &mut Bits<'_>, order: &Order, has_bottom: bool) -> Result<Self, Error> {
        const NAME: &str = "delta_pic_order_cnt";
        Ok(match *order {
            Order::Stored { bits: count } => {
                let [low, high, ..] = bits.take(count.into())?.to_le_bytes();
                Self::Stored {
                    low: u16::from_le_bytes([low, high]),
                    bottom: if has_bottom { bits.signed(NAME)? } else { 0 },
                }
            }
            Order::Expected { is_exact: true, .. } => Self::Expected { changes: [0; 2] },
            Order::Expected { .. } => Self::Expected {
                changes: [
                    bits.signed(NAME)?,
                    if has_bottom { bits.signed(NAME)? } else { 0 },
                ],
            },
            Order::AsStored => Self::AsStored,
        })
    }
}

/// The largest numbers that other pictures can have.
#[derive(Clone, Copy)]
struct Numbers {
    /// How far apart those of two short-term ones can be (`MaxPicNum`).
    apart: u32,

    /// The largest one of a long-term one, if there can be any.
    long_term: Option<u8>,

    /// The largest index of a long-term frame, if there can be any.
    index: Option<u8>,

    /// How many frames can be kept.
    kept: u8,

    /// How many pictures a list can have.
    list: u8,
}

impl Numbers {
    fn of(sequence: &SequenceSet, structure: Structure) -> Self {
        let kept = sequence.references;
        let index = kept.checked_sub(1);
        let frames = 1 << sequence.frame_num_bits;
        // Each field has a number of its own.
        if structure == Structure::Frame {
            Self {
                apart: frames,
                long_term: index,
                index,
                kept,
                list: 16,
            }
        } else {
            Self {
                apart: 2 * frames,
                long_term: index.map(|index| 2 * index + 1),
                index,
                kept,
                list: 32,
            }
        }
    }

    /// Reads how long the lists are and what to move in them. `usual` are the lengths that the parameter set has.
    fn read_lists(
        self,
        bits: &mut Bits<'_>,
        kind: SliceKind,
        usual: [u8; 2],
    ) -> Result<Vec<List>, Error> {
        const NAME: &str = "num_ref_idx_active_minus1";
        let mut lists = Vec::new();
        let is_other = kind != SliceKind::I && bits.flag()?;
        for usual in usual.into_iter().take(kind.lists()) {
            let len = if is_other {
                1 + bits.small(self.list - 1, NAME)?
            } else if usual <= self.list {
                usual
            } else {
                return Err(Error::Value(NAME));
            };
            lists.push(List {
                len,
                ..List::default()
            });
        }
        for list in &mut lists {
            if bits.flag()? {
                self.read_moves(bits, list)?;
            }
        }
        Ok(lists)
    }

    /// Section 7.3.3.1, after the flag.
    fn read_moves(self, bits: &mut Bits<'_>, list: &mut List) -> Result<(), Error> {
        const NAME: &str = "modification_of_pic_nums_idc";
        const APART: &str = "abs_diff_pic_num_minus1";
        loop {
            let next = match bits.number(NAME)? {
                0 => Move::Lower(self.read_apart(bits, APART)?),
                1 => Move::Higher(self.read_apart(bits, APART)?),
                2 => Move::LongTerm(self.read_long_term(bits)?),
                3 if !list.moves.is_empty() => return Ok(()),
                _ => return Err(Error::Value(NAME)),
            };
            if list.moves.len() == usize::from(list.len) {
                return Err(Error::Value(NAME));
            }
            list.moves.push(next);
        }
    }

    /// How far apart the numbers of two pictures are, one less of which is stored under this name.
    fn read_apart(self, bits: &mut Bits<'_>, name: &'static str) -> Result<u32, Error> {
        Ok(1 + bits.number_to(self.apart - 1, name)?)
    }

    /// The number of a long-term picture.
    fn read_long_term(self, bits: &mut Bits<'_>) -> Result<u8, Error> {
        const NAME: &str = "long_term_pic_num";
        bits.small(self.long_term.ok_or(Error::Value(NAME))?, NAME)
    }

    /// The index of a long-term frame.
    fn read_index(self, bits: &mut Bits<'_>) -> Result<u8, Error> {
        const NAME: &str = "long_term_frame_idx";
        bits.small(self.index.ok_or(Error::Value(NAME))?, NAME)
    }

    /// Whether an IDR picture becomes a long-term one (`long_term_reference_flag`), which needs room for it.
    fn read_is_long_term(self, bits: &mut Bits<'_>) -> Result<bool, Error> {
        if !bits.flag()? {
            Ok(false)
        } else if self.kept > 0 {
            Ok(true)
        } else {
            Err(Error::Value("long_term_reference_flag"))
        }
    }

    /// Section 7.3.3.3, after the flag.
    fn read_marks(self, bits: &mut Bits<'_>) -> Result<Vec<Mark>, Error> {
        const NAME: &str = "memory_management_control_operation";
        const APART: &str = "difference_of_pic_nums_minus1";
        // Each of up to 32 fields can become a long-term one and then be forgotten, and the last three come only once.
        const MOST: usize = 2 * 32 + 3;
        let mut marks = Vec::new();
        // Which of the operations have come already.
        let mut had = [false; 7];
        loop {
            let operation = usize::from(bits.small(6, NAME)?);
            let is_refused = match operation {
                1..=3 => had[5],
                4 | 6 => had[operation],
                5 => had[1] || had[2] || had[3] || had[5] || had[6],
                _ => false,
            };
            if is_refused || marks.len() == MOST && operation > 0 {
                return Err(Error::Value(NAME));
            }
            had[operation] = true;
            let next = match operation {
                0 => return Ok(marks),
                1 => Mark::Forget(self.read_apart(bits, APART)?),
                2 => Mark::ForgetLongTerm(self.read_long_term(bits)?),
                3 => Mark::MakeLongTerm {
                    lower: self.read_apart(bits, APART)?,
                    index: self.read_index(bits)?,
                },
                4 => {
                    let count = bits.small(self.kept, "max_long_term_frame_idx_plus1")?;
                    Mark::LimitLongTerm(count)
                }
                5 => Mark::ForgetAll,
                _ => Mark::KeepLongTerm(self.read_index(bits)?),
            };
            marks.push(next);
        }
    }
}

impl Deblocking {
    /// What holds if nothing is said about it.
    const USUAL: Self = Self {
        edges: Smoothed::All,
        alpha: 0,
        beta: 0,
    };

    fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        const NAME: &str = "disable_deblocking_filter_idc";
        let edges = match bits.number(NAME)? {
            0 => Smoothed::All,
            1 => {
                return Ok(Self {
                    edges: Smoothed::None,
                    ..Self::USUAL
                });
            }
            2 => Smoothed::Inside,
            _ => return Err(Error::Value(NAME)),
        };
        Ok(Self {
            edges,
            alpha: 2 * bits.signed_in(-6, 6, "slice_alpha_c0_offset_div2")?,
            beta: 2 * bits.signed_in(-6, 6, "slice_beta_offset_div2")?,
        })
    }
}

/// Which plane a slice has.
fn read_plane(bits: &mut Bits<'_>) -> Result<u8, Error> {
    let plane = bits.byte(2)?;
    if plane < 3 {
        Ok(plane)
    } else {
        Err(Error::Value("colour_plane_id"))
    }
}

/// Reads the weight of each picture in the lists, and by how much to shift them down: section 7.3.3.2.
fn read_weights(
    bits: &mut Bits<'_>,
    has_color: bool,
    lists: &mut [List],
) -> Result<[u8; 2], Error> {
    let luma = bits.small(7, "luma_log2_weight_denom")?;
    let chroma = if has_color {
        bits.small(7, "chroma_log2_weight_denom")?
    } else {
        0
    };
    // What each picture has if nothing is said of it.
    let usual = Weight {
        factors: [1 << luma, 1 << chroma, 1 << chroma],
        offsets: [0; 3],
    };
    for list in lists {
        for _ in 0..list.len {
            let mut weight = usual;
            if bits.flag()? {
                weight.read(bits, 0)?;
            }
            if has_color && bits.flag()? {
                weight.read(bits, 1)?;
                weight.read(bits, 2)?;
            }
            list.weights.push(weight);
        }
    }
    Ok([luma, chroma])
}

impl Weight {
    /// Reads what it is for a plane.
    fn read(&mut self, bits: &mut Bits<'_>, plane: usize) -> Result<(), Error> {
        self.factors[plane] = bits.signed_in(i8::MIN, i8::MAX, "weight")?.into();
        self.offsets[plane] = bits.signed_in(i8::MIN, i8::MAX, "offset")?;
        Ok(())
    }
}
