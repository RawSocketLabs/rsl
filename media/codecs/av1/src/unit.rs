//! Units, which a stream is made of.

use core::iter::FusedIterator;
use core::ops::{BitAnd, BitOr, Shl, Shr};

use crate::Error;

/// A part of a stream (an OBU, section 5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Unit<'a> {
    /// What it has.
    pub kind: Kind,

    /// To which layer it belongs, if the unit says so.
    pub layer: Option<Layer>,

    /// What it has, without its kind and size.
    pub body: &'a [u8],
}

/// What a unit has (`obu_type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// 1: a [`Sequence`](crate::Sequence).
    Sequence,

    /// 2: comes before all others that belong to one moment. MP4 and Matroska files leave it out.
    Delimiter,

    /// 3: a [`Frame`](crate::Frame) without its samples, or that an earlier one is shown now.
    FrameHeader,

    /// 4: samples of the last frame.
    Tiles,

    /// 5: what a decoder can do without, such as how bright HDR gets.
    Metadata,

    /// 6: a [`Frame`](crate::Frame) with all of its samples.
    Frame,

    /// 7: the header of the last frame once more. It is there in case the first one gets lost, but
    /// [`Headers`](crate::Headers) doesn't make up for that with it.
    RepeatedHeader,

    /// 8: samples of some parts of several frames.
    TileList,

    /// 15: bytes that mean nothing.
    Padding,

    /// Anything else, with its number. Decoders skip it.
    Other(u8),
}

/// A part of a stream that some viewers can do without. A layer depends only on the ones with lower numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Layer {
    /// More of these make the video smoother (`temporal_id`): 0 to 7.
    pub temporal: u8,

    /// More of these make it larger or sharper (`spatial_id`): 0 to 3.
    pub spatial: u8,
}

/// Takes a packet or a stream apart into its units. It is for streams in which each unit says its size, as packets in
/// MP4 and Matroska files and files that end in `.obu` nearly always have it (section 5.2). Only the last one may do
/// without.
///
/// After an error there is nothing more, as it is not known where the next unit starts.
#[derive(Clone, Debug)]
pub struct Units<'a> {
    /// What has not been taken yet.
    rest: &'a [u8],
}

/// Units of a length-delimited stream. See [`Units::annex_b`].
#[derive(Clone, Debug)]
pub struct AnnexB<'a> {
    /// Temporal units still to come.
    rest: &'a [u8],

    /// Frame units left in the current temporal unit.
    temporal: &'a [u8],

    /// OBUs left in the current frame unit.
    frame: &'a [u8],

    /// The kind and layer of the header in this frame unit, if any.
    header: Option<(Kind, Option<Layer>)>,
}

impl Unit<'static> {
    /// The boundary between two moments (a temporal delimiter). Give this to [`Decoder::push`](crate::Decoder::push)
    /// after a complete temporal unit when the container leaves it out, as MP4 and Matroska do. This makes the
    /// best available layer ready without discarding the references for the next packet.
    pub const DELIMITER: Self = Self {
        kind: Kind::Delimiter,
        layer: None,
        body: &[],
    };
}

impl<'a> Unit<'a> {
    /// The metadata type and the bytes after it, including any trailing bits (section 5.8.1).
    /// Other kinds of units return `None`. This does not interpret the payload.
    ///
    /// # Errors
    ///
    /// If the type is incomplete or larger than a 32-bit number.
    pub fn metadata(&self) -> Result<Option<(u32, &'a [u8])>, Error> {
        if self.kind != Kind::Metadata {
            return Ok(None);
        }
        Units::number(self.body, "metadata_type").map(Some)
    }
}

impl Kind {
    const fn of(number: u8) -> Self {
        match number {
            1 => Self::Sequence,
            2 => Self::Delimiter,
            3 => Self::FrameHeader,
            4 => Self::Tiles,
            5 => Self::Metadata,
            6 => Self::Frame,
            7 => Self::RepeatedHeader,
            8 => Self::TileList,
            15 => Self::Padding,
            other => Self::Other(other),
        }
    }
}

impl Layer {
    /// Whether it belongs to these, as a sequence header names them (`operating_point_idc`). Nothing is named if there
    /// are none.
    pub(crate) fn is_in(self, layers: u16) -> bool {
        let named = |bit: u8| layers.shr(bit).bitand(1) == 1;
        self.temporal < 8
            && self.spatial < 4
            && (layers == 0 || (named(self.temporal) && named(self.spatial + 8)))
    }
}

impl<'a> Units<'a> {
    /// All bytes of a packet, or of a stream.
    #[must_use]
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }

    /// Takes apart a length-delimited stream (AV1 Annex B), where lengths enclose each temporal unit,
    /// each frame unit inside it, and each OBU. An OBU can also say its own size, which has to agree.
    /// The units borrow their payloads just as with [`new`](Self::new). The first error ends the stream.
    /// Like the Argon verification streams, a later frame unit may start with another delimiter immediately
    /// before a sequence header. Both units are returned even though B.3 puts delimiters only at the start
    /// of a temporal unit.
    ///
    /// ```
    /// use media_av1::{Unit, Units};
    ///
    /// // A temporal unit of 3 bytes with a frame unit of 2 bytes and a delimiter of 1 byte.
    /// let mut units = Units::annex_b(&[3, 2, 1, 0x10]);
    /// assert_eq!(units.next(), Some(Ok(Unit::DELIMITER)));
    /// assert_eq!(units.next(), None);
    /// ```
    #[must_use]
    pub const fn annex_b(bytes: &'a [u8]) -> AnnexB<'a> {
        AnnexB {
            rest: bytes,
            temporal: &[],
            frame: &[],
            header: None,
        }
    }

    /// Takes the first unit of some bytes. The second part is what follows it.
    fn split(bytes: &'a [u8]) -> Result<(Unit<'a>, &'a [u8]), Error> {
        let (&first, mut rest) = bytes.split_first().ok_or(Error::Short)?;
        if first >= 0x80 {
            return Err(Error::Value("obu_forbidden_bit"));
        }
        let mut layer = None;
        if first.bitand(0b100) != 0 {
            let (&extension, after) = rest.split_first().ok_or(Error::Short)?;
            layer = Some(Layer {
                temporal: extension.shr(5_u32),
                spatial: extension.shr(3_u32).bitand(0b11),
            });
            rest = after;
        }
        let mut size = rest.len();
        if first.bitand(0b10) != 0 {
            (size, rest) = Self::size(rest, "obu_size")?;
        }
        let (body, rest) = rest.split_at_checked(size).ok_or(Error::Short)?;
        let kind = Kind::of(first.shr(3_u32).bitand(0b1111));
        Ok((Unit { kind, layer, body }, rest))
    }

    fn size(bytes: &'a [u8], field: &'static str) -> Result<(usize, &'a [u8]), Error> {
        let (size, rest) = Self::number(bytes, field)?;
        Ok((usize::try_from(size).map_err(|_| Error::Short)?, rest))
    }

    /// Reads a number with seven bits in each byte, the lowest first (`leb128`). The second part is what follows it.
    fn number(bytes: &'a [u8], field: &'static str) -> Result<(u32, &'a [u8]), Error> {
        let mut size = 0_u64;
        for (at, &byte) in bytes.iter().take(8).enumerate() {
            size = size.bitor(u64::from(byte.bitand(0x7F)).shl(7 * at));
            if byte < 0x80 {
                let size = u32::try_from(size).map_err(|_| Error::Value(field))?;
                return Ok((size, &bytes[at + 1..]));
            }
        }
        if bytes.len() < 8 {
            Err(Error::Short)
        } else {
            Err(Error::Value(field))
        }
    }
}

impl<'a> Iterator for Units<'a> {
    type Item = Result<Unit<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let split = Self::split(self.rest);
        self.rest = split.map_or(&[], |(_, rest)| rest);
        Some(split.map(|(unit, _)| unit))
    }
}

impl FusedIterator for Units<'_> {}

impl<'a> AnnexB<'a> {
    /// Limits the next read to its parent even if more bytes follow in the stream.
    fn take(parent: &mut &'a [u8], field: &'static str) -> Result<&'a [u8], Error> {
        let (size, bytes) = Units::size(parent, field)?;
        let (part, rest) = bytes.split_at_checked(size).ok_or(Error::Short)?;
        *parent = rest;
        Ok(part)
    }

    /// Both lengths, when given, must end at the same byte.
    fn obu(frame: &mut &'a [u8]) -> Result<Unit<'a>, Error> {
        let bytes = Self::take(frame, "obu_length")?;
        let (unit, rest) = Units::split(bytes)?;
        if !rest.is_empty() {
            return Err(Error::Value("obu_length"));
        }
        Ok(unit)
    }

    fn read(&mut self) -> Result<Option<Unit<'a>>, Error> {
        let starts_frame = self.frame.is_empty();
        let mut first = false;
        while self.frame.is_empty() {
            if self.temporal.is_empty() {
                if self.rest.is_empty() {
                    return Ok(None);
                }
                self.temporal = Self::take(&mut self.rest, "temporal_unit_size")?;
                first = true;
            }
            self.header = None;
            self.frame = Self::take(&mut self.temporal, "frame_unit_size")?;
            if first && self.frame.is_empty() {
                return Err(Error::Short);
            }
        }
        let unit = Self::obu(&mut self.frame)?;

        // B.3 puts the delimiter first and keeps each frame with all of its tiles.
        if first && unit.kind != Kind::Delimiter {
            return Err(Error::Value("temporal_delimiter"));
        }
        match unit.kind {
            Kind::Delimiter if !first => {
                // Argon has additional delimiters immediately before a new sequence in a later frame unit.
                let mut rest = self.frame;
                if !starts_frame || Self::obu(&mut rest)?.kind != Kind::Sequence {
                    return Err(Error::Value("temporal_delimiter"));
                }
            }
            Kind::Frame | Kind::FrameHeader => {
                if self.header.replace((unit.kind, unit.layer)).is_some() {
                    return Err(Error::Value("frame_unit"));
                }
            }
            Kind::Tiles | Kind::RepeatedHeader
                if self.header != Some((Kind::FrameHeader, unit.layer)) =>
            {
                return Err(Error::NoFrame);
            }
            _ => {}
        }
        Ok(Some(unit))
    }
}

impl<'a> Iterator for AnnexB<'a> {
    type Item = Result<Unit<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        let result = self.read();
        if result.is_err() {
            *self = Units::annex_b(&[]);
        }
        result.transpose()
    }
}

impl FusedIterator for AnnexB<'_> {}
