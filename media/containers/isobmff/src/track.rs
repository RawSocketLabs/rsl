//! Tracks, from `trak` atoms.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::{BitAnd, BitOr, Shl, Shr};

use media_types::{Edit, Packing, Span, Track as Timing};

use crate::entry::{Media, References};
use crate::field::{Field, Notes, Table, words};
use crate::layout::{Handler, MediaHeader, TrackHeader};
use crate::movie::matrix;
use crate::tables::Tables;
use crate::{Atom, Code, Entry, Error, ErrorKind, Movie, Samples};

/// One track.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Track {
    /// Its place among the tracks reported, from 0. Samples and packets name it by this.
    pub index: u32,

    /// The number the file knows it by.
    pub id: u32,

    /// What it carries, such as [`Code::VIDE`].
    pub handler: Code,

    /// The file's name for that, for people to read. Some tools put a track title here.
    pub handler_name: String,

    /// Its language.
    pub language: Language,

    /// Whether it is meant to be played.
    pub enabled: bool,

    /// Width to show it at, in pixels before `matrix` is applied. 0 for sound.
    pub width: f64,

    /// Height to show it at, in the same terms.
    pub height: f64,

    /// How to place it in the picture, rotation included. Row by row, the first two columns in
    /// 65,536ths and the third in 2^30ths.
    pub matrix: [i32; 9],

    /// How its samples are coded. A packet's `setup` counts into this.
    pub entries: Vec<Entry>,

    /// Duration before edits, in the track's clock, if the file gives it. Fragments may not be
    /// counted.
    pub duration: Option<u64>,

    /// Duration after edits in ticks of the [movie clock](Movie::clock),
    /// as stored in `tkhd`. Zero is retained. All bits set gives `None`.
    pub presentation_duration: Option<u64>,

    /// Clock, edits and packing. The packing is `Unknown` if entries differ in it.
    pub timing: Timing,

    /// Whether the sample table contains a `senc` box or a `seig` sample
    /// group. This is independent of sample entry packing and does not
    /// establish which samples are encrypted. Fragments can signal their
    /// own [sample encryption](Samples::sample_encryption).
    pub sample_encryption: bool,

    /// The `trak` atom.
    pub atom: Atom,

    /// Atoms inside it, at any depth, that this crate does not interpret.
    pub other: Vec<Atom>,
}

/// A track's language, in whichever form the file gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Language {
    /// A BCP 47 tag, such as `pt-BR`.
    Bcp47(String),

    /// An ISO 639-2 code, such as `por`. `und` means that nobody knows.
    Iso639(String),

    /// A number from the classic Mac OS list, in which 0 is English.
    Macintosh(u16),

    /// The file does not say.
    Unspecified,
}

impl Language {
    /// The language's code, if the file gives one.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Bcp47(code) | Self::Iso639(code) => Some(code),
            Self::Macintosh(_) | Self::Unspecified => None,
        }
    }

    /// What goes into the language field of `mdhd`. Of a tag, that is only the language itself. It says that
    /// nobody knows if there is no code for that, or it is given anything else that is no code.
    pub(crate) fn packed(&self) -> u16 {
        /// `und`.
        const UNKNOWN: u16 = 0x55C4;

        let pack = |code: [u8; 3]| {
            let letters = code.iter().map(|letter| u16::from(letter.bitand(0x1F)));
            letters.fold(0, |packed: u16, letter| packed.shl(5_u32).bitor(letter))
        };
        match self {
            Self::Iso639(code) => code.as_bytes().try_into().map_or(UNKNOWN, pack),
            Self::Bcp47(tag) => Self::code_of(tag).map_or(UNKNOWN, pack),
            Self::Macintosh(number) => *number,
            Self::Unspecified => 0x7FFF,
        }
    }

    /// From `mdhd`, whose language field is `packed`: three letters of five bits each.
    fn read(mdhd: &Field<'_>, packed: u16) -> Result<Self, Error> {
        let packed = packed.bitand(0x7FFF);
        let letters = [10, 5, 0].map(|shift: u32| {
            let letter = packed.shr(shift).bitand(0x1F).to_be_bytes()[1];
            char::from(letter + 0x60)
        });
        match packed {
            0x7FFF => Ok(Self::Unspecified),
            0..0x400 => Ok(Self::Macintosh(packed)),
            _ if letters.iter().all(char::is_ascii_lowercase) => {
                Ok(Self::Iso639(letters.iter().collect()))
            }
            _ => Err(mdhd.bad()),
        }
    }
}

/// The parts of a `trak` that this crate reads, whichever depth they are at.
pub(crate) struct Parts<'a> {
    found: BTreeMap<Code, Field<'a>>,

    /// Whether anything in `stbl` was lost, which may have been any table.
    pub(crate) lost_tables: bool,

    /// A sample encryption box or group in `stbl`.
    sample_encryption: bool,
}

impl<'a> Parts<'a> {
    /// Whether this crate reads `code` inside `parent`, and whether that holds other atoms.
    const fn role(parent: Code, code: Code) -> Option<bool> {
        match (parent, code) {
            (Code::TRAK, Code::EDTS | Code::MDIA)
            | (Code::MDIA, Code::MINF)
            | (Code::MINF, Code::DINF | Code::STBL) => Some(true),
            (Code::TRAK, Code::TKHD)
            | (Code::EDTS, Code::ELST)
            | (Code::MDIA, Code::MDHD | Code::ELNG | Code::HDLR)
            | (Code::DINF, Code::DREF)
            | (
                Code::STBL,
                Code::STSD
                | Code::STTS
                | Code::CTTS
                | Code::STSC
                | Code::STSZ
                | Code::STZ2
                | Code::STCO
                | Code::CO64
                | Code::STSS,
            ) => Some(false),
            _ => None,
        }
    }

    /// Sorts out what is inside `parent`. It goes no deeper than [`Parts::role`] allows.
    fn gather(&mut self, parent: &Field<'a>, notes: &mut Notes) {
        for child in parent.children() {
            let Some(child) = notes.checked(child) else {
                self.lost_tables |= parent.code() == Code::STBL;
                break;
            };
            let code = child.code();
            match Self::role(parent.code(), code) {
                None => {
                    if parent.code() == Code::STBL {
                        self.sample_encryption |= child.signals_encryption();
                    }
                    notes.other(child.atom);
                }
                Some(_) if self.found.contains_key(&code) => {
                    notes.fault(child.atom.error(ErrorKind::Duplicate(code)));
                }
                Some(nested) => {
                    self.found.insert(code, child.clone());
                    if nested {
                        self.gather(&child, notes);
                    }
                }
            }
        }
    }

    pub(crate) fn get(&self, code: Code) -> Option<&Field<'a>> {
        self.found.get(&code)
    }

    /// A part that `parent` must have.
    fn need(&self, parent: Code, code: Code) -> Result<&Field<'a>, Error> {
        self.get(code).ok_or_else(|| {
            let parent = &self.found[&parent].atom;
            parent.error(ErrorKind::Missing(code))
        })
    }
}

impl Track {
    /// The [`matrix`](Self::matrix) that leaves a picture as it is.
    pub const UPRIGHT: [i32; 9] = [0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000];

    /// Reads a `trak`. Also gives the samples that `moov` itself describes, which may be none, or
    /// `None` if its tables are no use.
    pub(crate) fn read(
        trak: &Field<'_>,
        index: u32,
        movie: &Movie,
        origin: u64,
        notes: &mut Notes,
    ) -> Result<(Self, Option<Samples>), Error> {
        let mut parts = Parts {
            found: BTreeMap::from([(Code::TRAK, trak.clone())]),
            lost_tables: false,
            sample_encryption: false,
        };
        parts.gather(trak, notes);
        let tkhd = parts.need(Code::TRAK, Code::TKHD)?;
        let header = tkhd.layout(TrackHeader::decode_prefix)?;
        if header.id == 0 {
            return Err(tkhd.bad());
        }
        parts.need(Code::TRAK, Code::MDIA)?;
        let mdhd = parts.need(Code::MDIA, Code::MDHD)?;
        let media = mdhd.layout(MediaHeader::decode_prefix)?;
        let mut timing = Timing::new(mdhd.clock(media.timescale)?);
        let hdlr = parts.need(Code::MDIA, Code::HDLR)?;
        let handler = hdlr.layout(Handler::decode_prefix)?;
        let handler_name = notes.checked(Self::handler_name(hdlr, &handler));
        parts.need(Code::MDIA, Code::MINF)?;
        let stbl = parts.need(Code::MINF, Code::STBL)?;

        let kind = Code(handler.kind);
        let references = References::read(parts.get(Code::DREF), notes);
        if parts.get(Code::DREF).is_none() {
            notes.fault(trak.atom.error(ErrorKind::Missing(Code::DREF)));
        }
        let stsd = parts.need(Code::STBL, Code::STSD)?;
        let entries = Self::entries(stsd, kind, &references, notes)?;
        let packing = entries.first().map(|entry| &entry.packing);
        let alike = entries.iter().all(|entry| Some(&entry.packing) == packing);
        timing.packing = packing
            .filter(|_| alike)
            .cloned()
            .unwrap_or(Packing::Unknown);
        let edits = parts
            .get(Code::ELST)
            .map(|elst| Self::edits(elst, movie, notes));
        timing.edits = edits
            .and_then(|edits| notes.checked(edits))
            .unwrap_or_default();

        let tag = parts.get(Code::ELNG).map(Self::language_tag);
        let tag = tag.and_then(|tag| notes.checked(tag)).map(Language::Bcp47);
        let packed = notes.checked(Language::read(mdhd, media.language));
        let tables = Tables::read(stbl, &parts, &entries, origin, notes);
        let samples = tables.map(|tables| {
            Samples::tables(index, stbl.atom.clone(), tables, parts.sample_encryption)
        });
        let read = Self {
            index,
            id: header.id,
            handler: kind,
            handler_name: handler_name.unwrap_or_default(),
            language: tag.or(packed).unwrap_or(Language::Unspecified),
            enabled: header.flags.bitand(1) != 0,
            width: f64::from(header.width) / 65_536.0,
            height: f64::from(header.height) / 65_536.0,
            matrix: matrix(&header.matrix),
            entries,
            duration: media.duration.known(),
            presentation_duration: header.duration.known(),
            timing,
            sample_encryption: parts.sample_encryption,
            atom: trak.atom.clone(),
            other: notes.take_other(),
        };
        Ok((read, samples))
    }

    /// The name in `hdlr`. `QuickTime` puts its length first; MP4 ends it with a zero byte.
    fn handler_name(hdlr: &Field<'_>, handler: &Handler) -> Result<String, Error> {
        let name = hdlr.after(Handler::LEN)?.bytes;
        let counted = match name.split_first() {
            Some((&length, rest)) if handler.component == *b"mhlr" => {
                rest.get(..usize::from(length))
            }
            _ => None,
        };
        let name = counted.unwrap_or_else(|| Self::until_zero(name));
        Ok(String::from_utf8_lossy(name).into_owned())
    }

    fn language_tag(elng: &Field<'_>) -> Result<String, Error> {
        let tag = Self::until_zero(elng.after(4)?.bytes);
        Ok(String::from_utf8_lossy(tag).into_owned())
    }

    fn until_zero(text: &[u8]) -> &[u8] {
        text.split(|&byte| byte == 0).next().unwrap_or_default()
    }

    fn entries(
        stsd: &Field<'_>,
        kind: Code,
        references: &References,
        notes: &mut Notes,
    ) -> Result<Vec<Entry>, Error> {
        let media = match kind {
            Code::VIDE | Code::AUXV | Code::PICT => Media::Picture,
            // MP4 marks its own longer layout, which adds nothing here, with version 1.
            Code::SOUN => Media::Sound {
                extended: stsd.version()? == 0,
            },
            _ => Media::Other,
        };
        let count = stsd.after(4)?.bytes.first_chunk().ok_or(stsd.bad())?;
        let count = u32::from_be_bytes(*count) as usize;
        let mut entries = Vec::new();
        for child in stsd.children_after(8)? {
            let Some(child) = notes.checked(child) else {
                return Ok(entries);
            };
            let entry = Entry::read(&child, media, references, notes);
            notes.list(&mut entries, entry);
        }
        if entries.len() != count {
            notes.fault(stsd.bad());
        }
        Ok(entries)
    }

    /// Reads `elst`. A fault in one edit spoils them all, since the rest would be out of place.
    fn edits(elst: &Field<'_>, movie: &Movie, notes: &mut Notes) -> Result<Vec<Edit>, Error> {
        let read = |length, start: i64, rate: u32| {
            Self::edit(movie, length, start, rate.cast_signed()).ok_or(elst.bad())
        };
        if elst.version()? == 0 {
            let table = Self::edit_rows::<12>(elst, notes)?;
            let rows = table.rows.iter().map(|row| {
                let [length, start, rate] = words(row);
                read(length.into(), start.cast_signed().into(), rate)
            });
            rows.collect()
        } else {
            let table = Self::edit_rows::<20>(elst, notes)?;
            let rows = table.rows.iter().map(|row| {
                let [long, short, high, low, rate] = words(row);
                read(
                    Self::join(long, short),
                    Self::join(high, low).cast_signed(),
                    rate,
                )
            });
            rows.collect()
        }
    }

    /// The rows of `elst`, if they are all there and not too many. An edit takes several times the
    /// memory of its row.
    fn edit_rows<'a, const N: usize>(
        elst: &Field<'a>,
        notes: &mut Notes,
    ) -> Result<Table<'a, N>, Error> {
        let table = elst.table::<N>(4)?;
        if table.is_cut() {
            Err(elst.bad())
        } else if notes.reserve(table.rows.len()) {
            Ok(table)
        } else {
            Err(elst.atom.error(ErrorKind::TooLarge(elst.code())))
        }
    }

    /// An edit from its row, or `None` if it starts at a time that means nothing.
    fn edit(movie: &Movie, length: u64, start: i64, rate: i32) -> Option<Edit> {
        let length = Span::new(length, movie.clock);
        // Before fragments arrive nobody may know how long the track is.
        let open = length.ticks == 0 && movie.fragmented;
        let bounded = (!open).then_some(length);
        match (start, rate) {
            (..-1, _) => None,
            (-1, _) => Some(Edit::Empty(length)),
            (at, 0) => Some(Edit::Hold { at, length }),
            (start, 0x1_0000) => Some(Edit::Play {
                start,
                length: bounded,
            }),
            (start, rate) => Some(Edit::Scaled {
                start,
                length: bounded,
                rate,
            }),
        }
    }

    /// A 64-bit number from its two halves.
    fn join(high: u32, low: u32) -> u64 {
        u64::from(high) * (1 << 32) + u64::from(low)
    }
}
