//! Atoms: a size, a four-character code and contents.

use core::fmt;
use core::ops::Range;

use crate::{Error, ErrorKind};

/// Defines the codes this crate knows.
macro_rules! codes {
    ($($konst:ident = $raw:literal, $what:literal;)*) => {
        impl Code {
            $(#[doc = concat!("`", $raw, "`: ", $what, ".")] pub const $konst: Self = Self::of($raw);)*
        }
    };
}

/// A four-character code. It names an atom, a codec, a kind of track or a brand.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Code(pub [u8; 4]);

codes! {
    FTYP = "ftyp", "what kind of file this is";
    STYP = "styp", "what kind of segment this is";
    MOOV = "moov", "everything about the movie but its data";
    MVHD = "mvhd", "facts about the whole movie";
    MVEX = "mvex", "says that the movie goes on in fragments";
    MEHD = "mehd", "how long the movie is, with its fragments";
    TREX = "trex", "values a track's fragments may leave out";
    TRAK = "trak", "a track";
    TKHD = "tkhd", "a track's ID, size and place";
    EDTS = "edts", "holds the edit list";
    ELST = "elst", "which parts of a track are presented, and when";
    MDIA = "mdia", "what a track is made of";
    MDHD = "mdhd", "a track's clock and language";
    ELNG = "elng", "a track's language as a BCP 47 tag";
    HDLR = "hdlr", "what kind of track it is";
    MINF = "minf", "holds what depends on the kind of track";
    DINF = "dinf", "holds the data references";
    DREF = "dref", "the files that samples may be in";
    STBL = "stbl", "the tables that describe samples";
    STSD = "stsd", "the codecs and their setup";
    STTS = "stts", "how long samples last";
    CTTS = "ctts", "how far presentation is from decoding";
    STSC = "stsc", "how many samples each chunk holds";
    STSZ = "stsz", "how large samples are";
    STZ2 = "stz2", "how large samples are, in fewer bits";
    STCO = "stco", "where chunks start";
    CO64 = "co64", "where chunks start, in 64 bits";
    STSS = "stss", "which samples decoding can start at";
    MOOF = "moof", "a fragment: more samples";
    MFHD = "mfhd", "which fragment that is, counted from 1";
    TRAF = "traf", "one track's part of a fragment";
    TFHD = "tfhd", "which track that is, and values its runs may leave out";
    TFDT = "tfdt", "when its first sample decodes";
    TRUN = "trun", "a run of samples";
    MDAT = "mdat", "the frames themselves";
    FREE = "free", "unused space";
    SKIP = "skip", "unused space";
    WIDE = "wide", "space for a 64-bit size";
    JUNK = "junk", "unused space";
    PNOT = "pnot", "a preview picture";
    SIDX = "sidx", "where segments are";
    UDTA = "udta", "titles, authors and the like";
    META = "meta", "metadata";
    UUID = "uuid", "an atom named by the 16 bytes its contents start with";

    TREF = "tref", "other tracks that a track goes with";
    SENC = "senc", "sample encryption information";
    SAIZ = "saiz", "how large the extra data of samples is, such as what decryption needs";
    SAIO = "saio", "where that data is";
    SGPD = "sgpd", "descriptions that groups of samples share";
    SBGP = "sbgp", "which samples are in which group";

    ISOM = "isom", "the brand of files that follow the first edition of the MP4 base format";
    ISO5 = "iso5", "the brand of files whose fragments say where their data is from their own start on";
    ISO6 = "iso6", "the brand of files whose fragments may also say when they decode";
    QT = "qt  ", "the brand of `QuickTime` files";

    VIDE = "vide", "a video track";
    SOUN = "soun", "an audio track";
    SUBT = "subt", "a subtitle track";
    SBTL = "sbtl", "a subtitle track, in QuickTime";
    TEXT = "text", "a text track, often subtitles or chapter names";
    PICT = "pict", "a track of still pictures";
    AUXV = "auxv", "a video track that goes with another, such as its alpha channel";

    AVCC = "avcC", "H.264 setup";
    HVCC = "hvcC", "HEVC setup";
    AV1C = "av1C", "AV1 setup";
    VPCC = "vpcC", "VP9 setup";
    ESDS = "esds", "MPEG-4 setup, as for AAC";
    DOPS = "dOps", "Opus setup";
    DFLA = "dfLa", "FLAC setup";
    WAVE = "wave", "holds a sound codec's setup, in QuickTime";

    ENCV = "encv", "encrypted video";
    ENCA = "enca", "encrypted audio";
    ENCT = "enct", "encrypted text";
    ENCS = "encs", "encrypted data of another kind";
    RESV = "resv", "video that needs more than decoding, such as unpacking two views";
    SINF = "sinf", "how samples are protected";
    RINF = "rinf", "what `resv` needs besides decoding";
    FRMA = "frma", "the codec that protected samples hold";
}

impl Code {
    const fn of(text: &str) -> Self {
        let &[a, b, c, d] = text.as_bytes() else {
            panic!("a code has four characters")
        };
        Self([a, b, c, d])
    }

    /// Whether it names an atom that a file can start with.
    pub(crate) const fn starts_file(self) -> bool {
        matches!(
            self,
            Self::FTYP
                | Self::STYP
                | Self::MOOV
                | Self::MOOF
                | Self::MDAT
                | Self::FREE
                | Self::SKIP
                | Self::WIDE
                | Self::PNOT
                | Self::JUNK
                | Self::UUID
                | Self::SIDX
        )
    }

    /// Whether it names sound stored as plain values, so that one sample is one audio frame.
    pub(crate) const fn is_uncompressed(self) -> bool {
        self.value_bits().is_some()
            || matches!(
                &self.0,
                b"raw " | b"twos" | b"sowt" | b"NONE" | [0, 0, 0, 0] | b"lpcm" | b"ipcm" | b"fpcm"
            )
    }

    /// Bits that one value takes in a sound format whose name tells, whatever the entry says.
    pub(crate) const fn value_bits(self) -> Option<u32> {
        match &self.0 {
            b"ulaw" | b"alaw" => Some(8),
            b"in24" => Some(24),
            b"in32" | b"fl32" => Some(32),
            b"fl64" => Some(64),
            _ => None,
        }
    }

    /// What an entry of this codec says of sound with this `rate`, for which it has 16 bits. 0 leaves it to the
    /// codec's setup.
    pub(crate) fn stored_rate(self, mut rate: u32) -> u16 {
        let is_flac = self.0 == *b"fLaC";
        // Its mapping has a regular division of a rate that does not fit.
        while is_flac && rate > u16::MAX.into() && rate.is_multiple_of(2) {
            rate /= 2;
        }
        u16::try_from(rate).unwrap_or(if is_flac { u16::MAX } else { 0 })
    }

    /// Whether it names one of `QuickTime`'s first compressed sound formats, whose samples the
    /// tables may count as if they were not compressed.
    pub(crate) const fn is_counted_plain(self) -> bool {
        matches!(&self.0, b"ima4" | b"MAC3" | b"MAC6")
    }
}

impl fmt::Display for Code {
    /// Bytes that are not printable ASCII come out as `\xNN`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.escape_ascii())
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Code({self})")
    }
}

/// Where an atom sits in the source.
///
/// Atom is `QuickTime`'s word for what ISO/IEC 14496-12 calls a box, a name Rust has taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Atom {
    /// What it is.
    pub code: Code,

    /// The atom it sits directly in, or `None` at the top of the file.
    pub parent: Option<Code>,

    /// Offset of its first byte, where the size starts.
    pub at: u64,

    /// Its contents, after the size and code. The end is `u64::MAX` for one that lasts until the
    /// input does, if the length was not known by then.
    pub body: Range<u64>,
}

impl Atom {
    /// The atom's bytes, size and code included.
    #[must_use]
    pub const fn range(&self) -> Range<u64> {
        self.at..self.body.end
    }

    pub(crate) const fn error(&self, kind: ErrorKind) -> Error {
        Error::new(self.at, kind)
    }
}

/// An atom's size and code.
pub(crate) struct Head {
    pub(crate) code: Code,

    /// Size of the whole atom, or `None` if it lasts until the file does.
    size: Option<u64>,

    /// Bytes that the size and code take.
    pub(crate) width: u8,
}

/// Why bytes could not be read as an atom's size and code.
pub(crate) enum Unread {
    /// It takes this many bytes to tell.
    Short(u64),

    /// The size is less than the size and code take up.
    Bad,
}

impl Head {
    /// Most bytes one takes.
    pub(crate) const MAX: usize = 16;

    pub(crate) fn read(bytes: &[u8]) -> Result<Self, Unread> {
        let (size, rest) = bytes.split_first_chunk().ok_or(Unread::Short(8))?;
        let (code, rest) = rest.split_first_chunk().ok_or(Unread::Short(8))?;
        let code = Code(*code);
        let (size, width) = match u32::from_be_bytes(*size) {
            0 => (None, 8),
            1 => {
                let size = rest.first_chunk().ok_or(Unread::Short(16))?;
                (Some(u64::from_be_bytes(*size)), 16)
            }
            size => (Some(size.into()), 8),
        };
        if size.is_some_and(|size| size < width.into()) {
            return Err(Unread::Bad);
        }
        Ok(Self { code, size, width })
    }

    /// The atom, given that it is at `at`. `Ok(None)` if it leaves its size open.
    pub(crate) fn place(&self, at: u64, parent: Option<Code>) -> Result<Option<Atom>, Error> {
        let Some(size) = self.size else {
            return Ok(None);
        };
        let end = at
            .checked_add(size)
            .ok_or(Error::new(at, ErrorKind::BadAtom))?;
        Ok(Some(self.until(at, end, parent)))
    }

    /// The atom, given that it is at `at` and ends at `end`.
    pub(crate) fn until(&self, at: u64, end: u64, parent: Option<Code>) -> Atom {
        Atom {
            code: self.code,
            parent,
            at,
            body: at + u64::from(self.width)..end,
        }
    }
}
