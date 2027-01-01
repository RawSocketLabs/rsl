//! EBML elements (RFC 8794): an ID, a size and contents.

use alloc::borrow::ToOwned;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::mem;
use core::ops::{BitOr, Range, Shl, Shr, Sub};

use crate::{Error, ErrorKind, WriteError};

/// Defines the element IDs this crate knows, with the names RFC 9559 and RFC 8794 give them.
macro_rules! ids {
    ($($konst:ident = $raw:literal, $name:literal;)*) => {
        impl Id {
            $(#[doc = concat!("`", $name, "`")] pub const $konst: Self = Self($raw);)*

            /// The element's name in its specification, if this crate knows it.
            #[must_use]
            pub const fn name(self) -> Option<&'static str> {
                match self {
                    $(Self::$konst => Some($name),)*
                    _ => None,
                }
            }
        }
    };
}

/// An element's ID as the specifications write it, length marker included.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id(u32);

ids! {
    EBML = 0x1A45_DFA3, "EBML";
    EBML_VERSION = 0x4286, "EBMLVersion";
    EBML_READ_VERSION = 0x42F7, "EBMLReadVersion";
    EBML_MAX_ID_LENGTH = 0x42F2, "EBMLMaxIDLength";
    EBML_MAX_SIZE_LENGTH = 0x42F3, "EBMLMaxSizeLength";
    DOC_TYPE = 0x4282, "DocType";
    DOC_TYPE_VERSION = 0x4287, "DocTypeVersion";
    DOC_TYPE_READ_VERSION = 0x4285, "DocTypeReadVersion";
    CRC_32 = 0xBF, "CRC-32";
    VOID = 0xEC, "Void";
    SEGMENT = 0x1853_8067, "Segment";
    SEEK_HEAD = 0x114D_9B74, "SeekHead";
    SEEK = 0x4DBB, "Seek";
    SEEK_ID = 0x53AB, "SeekID";
    SEEK_POSITION = 0x53AC, "SeekPosition";
    INFO = 0x1549_A966, "Info";
    TIMESTAMP_SCALE = 0x2A_D7B1, "TimestampScale";
    DURATION = 0x4489, "Duration";
    SEGMENT_UUID = 0x73A4, "SegmentUUID";
    SEGMENT_FILENAME = 0x7384, "SegmentFilename";
    PREV_UUID = 0x3C_B923, "PrevUUID";
    PREV_FILENAME = 0x3C_83AB, "PrevFilename";
    NEXT_UUID = 0x3E_B923, "NextUUID";
    NEXT_FILENAME = 0x3E_83BB, "NextFilename";
    SEGMENT_FAMILY = 0x4444, "SegmentFamily";
    CHAPTER_TRANSLATE = 0x6924, "ChapterTranslate";
    TITLE = 0x7BA9, "Title";
    MUXING_APP = 0x4D80, "MuxingApp";
    WRITING_APP = 0x5741, "WritingApp";
    TRACKS = 0x1654_AE6B, "Tracks";
    TRACK_ENTRY = 0xAE, "TrackEntry";
    TRACK_NUMBER = 0xD7, "TrackNumber";
    TRACK_UID = 0x73C5, "TrackUID";
    TRACK_TYPE = 0x83, "TrackType";
    FLAG_ENABLED = 0xB9, "FlagEnabled";
    FLAG_DEFAULT = 0x88, "FlagDefault";
    FLAG_FORCED = 0x55AA, "FlagForced";
    DEFAULT_DURATION = 0x23_E383, "DefaultDuration";
    TRACK_TIMESTAMP_SCALE = 0x23_314F, "TrackTimestampScale";
    NAME = 0x536E, "Name";
    LANGUAGE = 0x22_B59C, "Language";
    LANGUAGE_BCP_47 = 0x22_B59D, "LanguageBCP47";
    CODEC_ID = 0x86, "CodecID";
    CODEC_PRIVATE = 0x63A2, "CodecPrivate";
    CODEC_DELAY = 0x56AA, "CodecDelay";
    SEEK_PRE_ROLL = 0x56BB, "SeekPreRoll";
    BLOCK_ADDITION_MAPPING = 0x41E4, "BlockAdditionMapping";
    BLOCK_ADD_ID_VALUE = 0x41F0, "BlockAddIDValue";
    BLOCK_ADD_ID_NAME = 0x41A4, "BlockAddIDName";
    BLOCK_ADD_ID_TYPE = 0x41E7, "BlockAddIDType";
    BLOCK_ADD_ID_EXTRA_DATA = 0x41ED, "BlockAddIDExtraData";
    TRACK_OPERATION = 0xE2, "TrackOperation";
    TRACK_COMBINE_PLANES = 0xE3, "TrackCombinePlanes";
    TRACK_PLANE = 0xE4, "TrackPlane";
    TRACK_PLANE_UID = 0xE5, "TrackPlaneUID";
    TRACK_JOIN_BLOCKS = 0xE9, "TrackJoinBlocks";
    TRACK_JOIN_UID = 0xED, "TrackJoinUID";
    VIDEO = 0xE0, "Video";
    ALPHA_MODE = 0x53C0, "AlphaMode";
    PIXEL_WIDTH = 0xB0, "PixelWidth";
    PIXEL_HEIGHT = 0xBA, "PixelHeight";
    PIXEL_CROP_BOTTOM = 0x54AA, "PixelCropBottom";
    PIXEL_CROP_TOP = 0x54BB, "PixelCropTop";
    PIXEL_CROP_LEFT = 0x54CC, "PixelCropLeft";
    PIXEL_CROP_RIGHT = 0x54DD, "PixelCropRight";
    DISPLAY_WIDTH = 0x54B0, "DisplayWidth";
    DISPLAY_HEIGHT = 0x54BA, "DisplayHeight";
    DISPLAY_UNIT = 0x54B2, "DisplayUnit";
    COLOUR = 0x55B0, "Colour";
    MATRIX_COEFFICIENTS = 0x55B1, "MatrixCoefficients";
    CHROMA_SITING_HORZ = 0x55B7, "ChromaSitingHorz";
    CHROMA_SITING_VERT = 0x55B8, "ChromaSitingVert";
    RANGE = 0x55B9, "Range";
    TRANSFER_CHARACTERISTICS = 0x55BA, "TransferCharacteristics";
    PRIMARIES = 0x55BB, "Primaries";
    MAX_CLL = 0x55BC, "MaxCLL";
    MAX_FALL = 0x55BD, "MaxFALL";
    MASTERING_METADATA = 0x55D0, "MasteringMetadata";
    PRIMARY_R_CHROMATICITY_X = 0x55D1, "PrimaryRChromaticityX";
    PRIMARY_R_CHROMATICITY_Y = 0x55D2, "PrimaryRChromaticityY";
    PRIMARY_G_CHROMATICITY_X = 0x55D3, "PrimaryGChromaticityX";
    PRIMARY_G_CHROMATICITY_Y = 0x55D4, "PrimaryGChromaticityY";
    PRIMARY_B_CHROMATICITY_X = 0x55D5, "PrimaryBChromaticityX";
    PRIMARY_B_CHROMATICITY_Y = 0x55D6, "PrimaryBChromaticityY";
    WHITE_POINT_CHROMATICITY_X = 0x55D7, "WhitePointChromaticityX";
    WHITE_POINT_CHROMATICITY_Y = 0x55D8, "WhitePointChromaticityY";
    LUMINANCE_MAX = 0x55D9, "LuminanceMax";
    LUMINANCE_MIN = 0x55DA, "LuminanceMin";
    PROJECTION = 0x7670, "Projection";
    PROJECTION_TYPE = 0x7671, "ProjectionType";
    PROJECTION_PRIVATE = 0x7672, "ProjectionPrivate";
    PROJECTION_POSE_YAW = 0x7673, "ProjectionPoseYaw";
    PROJECTION_POSE_PITCH = 0x7674, "ProjectionPosePitch";
    PROJECTION_POSE_ROLL = 0x7675, "ProjectionPoseRoll";
    AUDIO = 0xE1, "Audio";
    SAMPLING_FREQUENCY = 0xB5, "SamplingFrequency";
    OUTPUT_SAMPLING_FREQUENCY = 0x78B5, "OutputSamplingFrequency";
    CHANNELS = 0x9F, "Channels";
    BIT_DEPTH = 0x6264, "BitDepth";
    CONTENT_ENCODINGS = 0x6D80, "ContentEncodings";
    CONTENT_ENCODING = 0x6240, "ContentEncoding";
    CONTENT_ENCODING_SCOPE = 0x5032, "ContentEncodingScope";
    CONTENT_ENCODING_TYPE = 0x5033, "ContentEncodingType";
    CONTENT_COMPRESSION = 0x5034, "ContentCompression";
    CONTENT_COMP_ALGO = 0x4254, "ContentCompAlgo";
    CONTENT_COMP_SETTINGS = 0x4255, "ContentCompSettings";
    CLUSTER = 0x1F43_B675, "Cluster";
    TIMESTAMP = 0xE7, "Timestamp";
    POSITION = 0xA7, "Position";
    PREV_SIZE = 0xAB, "PrevSize";
    SIMPLE_BLOCK = 0xA3, "SimpleBlock";
    BLOCK_GROUP = 0xA0, "BlockGroup";
    BLOCK = 0xA1, "Block";
    BLOCK_ADDITIONS = 0x75A1, "BlockAdditions";
    BLOCK_MORE = 0xA6, "BlockMore";
    BLOCK_ADD_ID = 0xEE, "BlockAddID";
    BLOCK_ADDITIONAL = 0xA5, "BlockAdditional";
    BLOCK_DURATION = 0x9B, "BlockDuration";
    REFERENCE_PRIORITY = 0xFA, "ReferencePriority";
    REFERENCE_BLOCK = 0xFB, "ReferenceBlock";
    CODEC_STATE = 0xA4, "CodecState";
    DISCARD_PADDING = 0x75A2, "DiscardPadding";
    CUES = 0x1C53_BB6B, "Cues";
    CUE_POINT = 0xBB, "CuePoint";
    CUE_TIME = 0xB3, "CueTime";
    CUE_TRACK_POSITIONS = 0xB7, "CueTrackPositions";
    CUE_TRACK = 0xF7, "CueTrack";
    CUE_CLUSTER_POSITION = 0xF1, "CueClusterPosition";
    CUE_RELATIVE_POSITION = 0xF0, "CueRelativePosition";
    CUE_DURATION = 0xB2, "CueDuration";
    CHAPTERS = 0x1043_A770, "Chapters";
    ATTACHMENTS = 0x1941_A469, "Attachments";
    TAGS = 0x1254_C367, "Tags";
    TAG = 0x7373, "Tag";
    TARGETS = 0x63C0, "Targets";
    TAG_TRACK_UID = 0x63C5, "TagTrackUID";
    TAG_EDITION_UID = 0x63C9, "TagEditionUID";
    TAG_CHAPTER_UID = 0x63C4, "TagChapterUID";
    SIMPLE_TAG = 0x67C8, "SimpleTag";
    TAG_NAME = 0x45A3, "TagName";
}

impl Id {
    /// The ID as a number, length marker included.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The ID stored as `raw`, which may be one that no element can have.
    pub(crate) const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    /// Whether it can only sit above a Cluster's contents, so that meeting it ends a Cluster of
    /// open size (RFC 8794 section 6.2).
    pub(crate) const fn ends_cluster(self) -> bool {
        matches!(
            self,
            Self::EBML
                | Self::SEGMENT
                | Self::SEEK_HEAD
                | Self::INFO
                | Self::TRACKS
                | Self::CLUSTER
                | Self::CUES
                | Self::CHAPTERS
                | Self::ATTACHMENTS
                | Self::TAGS
        )
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name() {
            Some(name) => f.write_str(name),
            None => write!(f, "element 0x{:X}", self.0),
        }
    }
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Id(0x{:X} {})", self.0, self.name().unwrap_or("?"))
    }
}

/// Where an element sits in the source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    /// What it is.
    pub id: Id,

    /// Offset of its first byte, where the ID starts.
    pub at: u64,

    /// Its contents, after the ID and size.
    pub body: Range<u64>,
}

impl Element {
    /// The element's bytes, ID and size included.
    #[must_use]
    pub const fn range(&self) -> Range<u64> {
        self.at..self.body.end
    }

    /// Length of its contents.
    pub(crate) const fn len(&self) -> u64 {
        self.body.end - self.body.start
    }

    pub(crate) const fn error(&self, kind: ErrorKind) -> Error {
        Error::new(self.at, kind)
    }
}

/// A variable-size integer (RFC 8794 section 4).
#[derive(Clone, Copy)]
pub(crate) struct Vint {
    /// Its value without the length marker.
    pub(crate) value: u64,

    /// How many bytes it takes, 1 to 8.
    pub(crate) width: usize,
}

/// Why bytes could not be read as what they should be.
pub(crate) enum Unread {
    /// This many bytes are needed from the same start.
    Short(usize),

    /// More bytes will not help.
    Bad,
}

impl Unread {
    /// The same, for bytes that come after `used` others.
    pub(crate) const fn after(self, used: usize) -> Self {
        match self {
            Self::Short(needed) => Self::Short(used + needed),
            Self::Bad => Self::Bad,
        }
    }
}

impl Vint {
    /// Most bytes one can take.
    pub(crate) const MAX: usize = 8;

    /// Reads one of at most `widest` bytes from the start of `bytes`.
    pub(crate) fn read(bytes: &[u8], widest: usize) -> Result<Self, Unread> {
        let first = *bytes.first().ok_or(Unread::Short(1))?;
        let width = 1 + first.leading_zeros() as usize;
        if width > widest {
            return Err(Unread::Bad);
        }
        let encoded = bytes.get(..width).ok_or(Unread::Short(width))?;
        let raw = encoded
            .iter()
            .fold(0_u64, |raw, &byte| raw.shl(8_u32).bitor(u64::from(byte)));
        let value = raw.sub(Self::marker(width));
        Ok(Self { value, width })
    }

    /// The size of an element whose end is not known, as wide as any size can be.
    pub(crate) const OPEN: Self = Self {
        value: (1 << 56) - 1,
        width: Self::MAX,
    };

    /// `value`, which must be below 2^56 - 1, in as few bytes as hold it.
    pub(crate) fn shortest(value: u64) -> Self {
        // All ones is reserved in every width.
        let holds = |width: &usize| value < Self::marker(*width).sub(1);
        let width = (1..Self::MAX).find(holds).unwrap_or(Self::MAX);
        Self { value, width }
    }

    /// Its bytes as a number, length marker included.
    pub(crate) fn raw(self) -> u64 {
        self.value.bitor(Self::marker(self.width))
    }

    /// The bit that marks a width of `width` bytes.
    fn marker(width: usize) -> u64 {
        1_u64.shl(7 * width)
    }

    /// Whether every value bit is set, which marks an open size and is never an ID.
    const fn is_reserved(self) -> bool {
        self.value.count_ones() as usize == 7 * self.width
    }

    /// The element ID this encodes, if it is a valid one (RFC 8794 section 5).
    fn into_id(self) -> Option<Id> {
        // The shorter form ends one early, because all ones is reserved in every width.
        let shorter_holds = Self::marker(self.width).shr(7_u32).sub(1);
        let shortest = self.width == 1 || self.value >= shorter_holds;
        let valid = self.value != 0 && !self.is_reserved() && shortest;
        let raw = u32::try_from(self.raw()).ok()?;
        valid.then_some(Id(raw))
    }
}

/// The ID and size that start an element.
#[derive(Clone, Copy)]
pub(crate) struct Head {
    pub(crate) id: Id,

    /// How many bytes the ID and size take.
    pub(crate) width: usize,

    /// Length of the contents, or `None` if it was left open.
    pub(crate) size: Option<u64>,
}

impl Head {
    /// The longest ID (RFC 9559 section 4.3).
    const MAX_ID: usize = 4;

    /// The longest ID and size.
    pub(crate) const MAX: usize = Self::MAX_ID + Vint::MAX;

    pub(crate) fn read(bytes: &[u8]) -> Result<Self, Unread> {
        let id = Vint::read(bytes, Self::MAX_ID)?;
        let rest = bytes.get(id.width..).unwrap_or_default();
        let size = Vint::read(rest, Vint::MAX).map_err(|unread| unread.after(id.width))?;
        Ok(Self {
            id: id.into_id().ok_or(Unread::Bad)?,
            width: id.width + size.width,
            size: (!size.is_reserved()).then_some(size.value),
        })
    }

    /// Places it at `at` inside a parent that ends at `end`, or has no known end.
    pub(crate) fn place(self, at: u64, parent: Option<u64>) -> Result<Placed, Error> {
        let start = at.checked_add(self.width as u64);
        let end = start.and_then(|start| start.checked_add(self.size.unwrap_or(0)));
        match (start, end) {
            (Some(start), Some(end)) if end <= parent.unwrap_or(u64::MAX) => Ok(Placed {
                id: self.id,
                at,
                start,
                end: self.size.map(|_| end),
            }),
            _ => Err(Error::new(at, ErrorKind::Overrun(self.id))),
        }
    }
}

/// An element whose end may not be known yet.
#[derive(Clone, Copy)]
pub(crate) struct Placed {
    pub(crate) id: Id,
    pub(crate) at: u64,

    /// Where its contents start.
    pub(crate) start: u64,

    /// Where its contents end, or `None` if its size was left open.
    pub(crate) end: Option<u64>,
}

impl Placed {
    /// The element, for the many kinds that may not leave their size open.
    pub(crate) fn closed(self) -> Result<Element, Error> {
        let open = Error::new(self.at, ErrorKind::OpenSize(self.id));
        let body = self.start..self.end.ok_or(open)?;
        Ok(Element {
            id: self.id,
            at: self.at,
            body,
        })
    }
}

/// An element whose contents are in memory. Only [`Field::prefix_children`]
/// can return a field with a partial body, for the final child of a known type.
pub(crate) struct Field<'a> {
    pub(crate) element: Element,
    pub(crate) bytes: &'a [u8],
}

impl<'a> Field<'a> {
    /// The element that `bytes` are, all of them, if it is an `id`. Its offsets count from 0.
    pub(crate) fn only(bytes: &'a [u8], id: Id) -> Result<Self, WriteError> {
        let mut children = Children { bytes, at: 0 };
        match children.next().transpose()? {
            Some(field) if field.id() == id && children.bytes.is_empty() => Ok(field),
            _ => Err(WriteError::NotThis(id)),
        }
    }

    pub(crate) const fn id(&self) -> Id {
        self.element.id
    }

    pub(crate) fn bad(&self) -> Error {
        self.element.error(ErrorKind::BadValue(self.id()))
    }

    /// The elements inside it.
    pub(crate) fn children(&self) -> Children<'a> {
        Children {
            bytes: self.bytes,
            at: self.element.body.start,
        }
    }

    /// Children in a prefix of this field. Only the contents of the very last
    /// child may be incomplete, and only when that child has ID `last`.
    pub(crate) fn prefix_children(
        &self,
        last: Id,
    ) -> impl Iterator<Item = Result<Field<'a>, Error>> + use<'a> {
        let mut children = self.children();
        let end = self.element.body.end;
        core::iter::from_fn(move || {
            if children.at == end {
                return None;
            }
            let child = children.advance(end, Some(last));
            if child.is_err() {
                children.at = end;
            }
            Some(child)
        })
    }

    /// All bytes of `child`, one of the elements inside it.
    pub(crate) fn stored(&self, child: &Field<'_>) -> &'a [u8] {
        let place = |at: u64| usize::try_from(at - self.element.body.start).expect("it is inside");
        &self.bytes[place(child.element.at)..place(child.element.body.end)]
    }

    /// Reads it into `slot`, which must still be empty.
    pub(crate) fn fill<T>(
        &self,
        slot: &mut Option<T>,
        read: fn(&Self) -> Result<T, Error>,
    ) -> Result<(), Error> {
        self.set(slot, read(self)?)
    }

    /// Puts what was read from it into `slot`, which must still be empty.
    pub(crate) fn set<T>(&self, slot: &mut Option<T>, value: T) -> Result<(), Error> {
        if slot.is_some() {
            return Err(self.element.error(ErrorKind::Duplicate(self.id())));
        }
        *slot = Some(value);
        Ok(())
    }

    /// [`Field::fill`] for an element with a default, which is what it means when empty
    /// (RFC 8794 section 6.1).
    pub(crate) fn fill_unless_empty<T>(
        &self,
        slot: &mut Option<T>,
        read: fn(&Self) -> Result<T, Error>,
    ) -> Result<(), Error> {
        if self.bytes.is_empty() {
            Ok(())
        } else {
            self.fill(slot, read)
        }
    }

    pub(crate) fn uint(&self) -> Result<u64, Error> {
        if self.bytes.len() > 8 {
            return Err(self.bad());
        }
        Ok(self
            .bytes
            .iter()
            .fold(0, |value, &byte| value.shl(8_u32).bitor(u64::from(byte))))
    }

    /// An unsigned integer that may not be zero.
    pub(crate) fn nonzero(&self) -> Result<u64, Error> {
        self.uint().and_then(|value| {
            if value == 0 {
                Err(self.bad())
            } else {
                Ok(value)
            }
        })
    }

    /// An unsigned integer that is a count or size this crate holds in 32 bits, not zero.
    pub(crate) fn nonzero_u32(&self) -> Result<u32, Error> {
        self.nonzero().and_then(|_| self.fitting())
    }

    pub(crate) fn flag(&self) -> Result<bool, Error> {
        match self.uint()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(self.bad()),
        }
    }

    pub(crate) fn int(&self) -> Result<i64, Error> {
        let raw = self.uint()?;
        let unused = 64 - 8 * self.bytes.len();
        // Moving the sign bit to the top and back copies it into the unused bits.
        let extended = |raw: u64| raw.shl(unused).cast_signed().shr(unused);
        Ok(if self.bytes.is_empty() {
            0
        } else {
            extended(raw)
        })
    }

    /// An unsigned integer that has to fit in fewer bits.
    pub(crate) fn fitting<T: TryFrom<u64>>(&self) -> Result<T, Error> {
        T::try_from(self.uint()?).map_err(|_| self.bad())
    }

    /// A finite number that `is_good`.
    fn float(&self, is_good: impl Fn(f64) -> bool) -> Result<f64, Error> {
        let single = self.bytes.try_into().map(f32::from_be_bytes).map(f64::from);
        let value = single.or_else(|_| self.bytes.try_into().map(f64::from_be_bytes));
        let good = value
            .ok()
            .filter(|value| value.is_finite() && is_good(*value));
        good.ok_or_else(|| self.bad())
    }

    pub(crate) fn positive(&self) -> Result<f64, Error> {
        self.float(|value| value > 0.0)
    }

    pub(crate) fn not_negative(&self) -> Result<f64, Error> {
        self.float(|value| value >= 0.0)
    }

    /// A coordinate in the CIE 1931 color space.
    pub(crate) fn chromaticity(&self) -> Result<f64, Error> {
        self.float(|value| (0.0..=1.0).contains(&value))
    }

    /// Degrees of a turn either way.
    pub(crate) fn half_circle(&self) -> Result<f64, Error> {
        self.float(|degrees| degrees.abs() <= 180.0)
    }

    /// Degrees of a turn up or down.
    pub(crate) fn quarter_circle(&self) -> Result<f64, Error> {
        self.float(|degrees| degrees.abs() <= 90.0)
    }

    /// Text up to the first zero byte. Bytes that are not UTF-8 become U+FFFD.
    #[expect(clippy::unnecessary_wraps, reason = "has the signature `fill` takes")]
    pub(crate) fn text(&self) -> Result<String, Error> {
        let end = self
            .bytes
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(self.bytes.len());
        Ok(String::from_utf8_lossy(&self.bytes[..end]).into_owned())
    }

    #[expect(clippy::unnecessary_wraps, reason = "has the signature `fill` takes")]
    pub(crate) fn binary(&self) -> Result<Vec<u8>, Error> {
        Ok(self.bytes.to_owned())
    }
}

/// The elements of a parent that is in memory, in order. It ends after the first error.
pub(crate) struct Children<'a> {
    bytes: &'a [u8],
    at: u64,
}

impl<'a> Children<'a> {
    fn advance(&mut self, end: u64, last: Option<Id>) -> Result<Field<'a>, Error> {
        let head =
            Head::read(self.bytes).map_err(|_| Error::new(self.at, ErrorKind::BadElement))?;
        let element = head.place(self.at, Some(end))?.closed()?;
        let length = element.body.end - self.at;
        let length = if length <= self.bytes.len() as u64 {
            usize::try_from(length).expect("it is inside `bytes`")
        } else if last == Some(element.id) && element.body.end == end {
            self.bytes.len()
        } else {
            return Err(element.error(ErrorKind::Overrun(element.id)));
        };
        let (whole, rest) = self.bytes.split_at(length);
        self.bytes = rest;
        self.at = element.body.end;
        Ok(Field {
            element,
            bytes: &whole[head.width..],
        })
    }
}

impl<'a> Iterator for Children<'a> {
    type Item = Result<Field<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.bytes.is_empty() {
            return None;
        }
        let child = self.advance(self.at + self.bytes.len() as u64, None);
        if child.is_err() {
            self.bytes = &[];
        }
        Some(child)
    }
}

/// What reading an element turned up besides its values.
pub(crate) struct Notes {
    /// Elements that this crate does not interpret.
    other: Vec<Element>,

    /// Faults that spoil one value and nothing else.
    faults: Vec<Error>,

    /// How many more of either may be kept.
    room: usize,
}

impl Notes {
    /// Most elements and faults kept from one element, since each may take only two bytes of it.
    const MAX: usize = 1 << 16;

    pub(crate) const fn new() -> Self {
        Self {
            other: Vec::new(),
            faults: Vec::new(),
            room: Self::MAX,
        }
    }

    /// Keeps an element that this crate does not interpret.
    pub(crate) fn other(&mut self, element: Element) {
        if self.room > 0 {
            self.room -= 1;
            self.other.push(element);
        }
    }

    /// [`Notes::other`] for several.
    pub(crate) fn others(&mut self, elements: Vec<Element>) {
        for element in elements {
            self.other(element);
        }
    }

    /// Keeps a fault that spoils one value and nothing else.
    pub(crate) fn fault(&mut self, fault: Error) {
        if self.room > 0 {
            self.room -= 1;
            self.faults.push(fault);
        }
    }

    /// Whether some may have been lost. The caller must then give up on `element`.
    pub(crate) fn overflow(&self, element: &Element) -> Result<(), Error> {
        if self.room == 0 {
            return Err(element.error(ErrorKind::TooLarge(element.id)));
        }
        Ok(())
    }

    pub(crate) fn take_other(&mut self) -> Vec<Element> {
        mem::take(&mut self.other)
    }

    pub(crate) fn take_faults(&mut self) -> Vec<Error> {
        mem::take(&mut self.faults)
    }

    /// [`Field::fill`], keeping the fault if there is one.
    pub(crate) fn fill<'a, T>(
        &mut self,
        field: &Field<'a>,
        slot: &mut Option<T>,
        read: fn(&Field<'a>) -> Result<T, Error>,
    ) {
        let filled = read(field).and_then(|value| field.set(slot, value));
        self.check(filled);
    }

    /// [`Notes::fill`] for an element with a default, which is what it means when empty.
    pub(crate) fn fill_or_default<'a, T>(
        &mut self,
        field: &Field<'a>,
        slot: &mut Option<T>,
        read: fn(&Field<'a>) -> Result<T, Error>,
    ) {
        if !field.bytes.is_empty() {
            self.fill(field, slot, read);
        }
    }

    /// [`Notes::fill`] for one of a set of values that means nothing unless it is complete. `parts` gets the
    /// element that gave the value, for the case that it is not.
    pub(crate) fn fill_part<'a, T>(
        &mut self,
        field: &Field<'a>,
        slot: &mut Option<T>,
        read: fn(&Field<'a>) -> Result<T, Error>,
        parts: &mut Vec<Element>,
    ) {
        let was_empty = slot.is_none();
        self.fill(field, slot, read);
        if was_empty && slot.is_some() {
            parts.push(field.element.clone());
        }
    }

    /// Keeps the fault if there was one, so that reading goes on without the value.
    pub(crate) fn check(&mut self, read: Result<(), Error>) {
        self.checked(read);
    }

    /// [`Notes::check`] for a value that is itself an element with values inside.
    pub(crate) fn checked<T>(&mut self, read: Result<T, Error>) -> Option<T> {
        read.map_err(|fault| self.fault(fault)).ok()
    }
}
