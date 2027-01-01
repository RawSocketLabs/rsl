//! What a new file says before its frames, apart from what follows from the frames themselves.

use alloc::vec::Vec;
use core::num::NonZeroU32;

use media_types::{Clock, Edit, Packing};

use crate::encode::Atoms;
use crate::entry::Pack;
use crate::field::{Field, Notes};
use crate::tables::SampleSize;
use crate::{Atom, Code, Entry, Error, ErrorKind, FileType, Movie, Samples, Track, WriteError};

/// What a new file says about itself as a whole.
#[derive(Clone, Debug)]
pub struct Preface {
    pub(crate) file_type: Option<FileType>,

    pub(crate) clock: Clock,

    pub(crate) header: Header,

    /// Everything else in `moov` but tracks.
    pub(crate) kept: Vec<Kept>,
}

/// A track of a new file.
#[derive(Clone, Debug)]
pub struct TrackPreface {
    pub(crate) id: u32,

    pub(crate) handler: Code,

    pub(crate) clock: Clock,

    pub(crate) edits: Vec<Edit>,

    /// How packets of each of its entries become samples.
    pub(crate) setups: Vec<Unit>,

    /// Whether any of its entries is for uncompressed sound.
    pub(crate) uncompressed: bool,

    /// `tkhd`.
    pub(crate) header: Header,

    /// `mdhd`.
    pub(crate) media: Header,

    /// Contents of `stsd`.
    pub(crate) entries: Vec<u8>,

    /// Everything else in `trak`.
    pub(crate) in_trak: Vec<Kept>,

    /// Everything else in `mdia`.
    pub(crate) in_mdia: Vec<Kept>,

    /// Everything else in `minf`.
    pub(crate) in_minf: Vec<Kept>,

    /// What `stbl` holds besides the tables that are made anew. It is taken to be about samples by
    /// their number.
    pub(crate) in_stbl: Vec<Kept>,

    /// The samples that `moov` described, which `in_stbl` is about.
    pub(crate) source: Option<Samples>,

    /// Whether there were more samples in fragments.
    pub(crate) goes_on: bool,

    /// How much of it counts towards the limit of [`Notes`], without its edits.
    pub(crate) listed: usize,

    /// Whether it was not in an MP4 file before.
    pub(crate) is_new: bool,

    /// How many samples before any other one have to be decoded for that one to come out right. It is 0 if the
    /// track does not say, or if it is copied: then that is in `in_stbl`.
    pub(crate) preroll: u16,
}

/// An atom that is passed on as it is.
#[derive(Clone, Debug)]
pub(crate) struct Kept {
    /// Where it was.
    pub(crate) atom: Atom,

    /// Its contents.
    pub(crate) body: Vec<u8>,
}

impl Kept {
    /// How many bytes it takes.
    pub(crate) const fn len(&self) -> usize {
        8 + self.body.len()
    }

    pub(crate) fn write_all(list: &[Self], out: &mut Atoms) {
        for kept in list {
            out.atom(kept.atom.code, &kept.body);
        }
    }
}

/// How the packets of an entry become samples.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Unit {
    /// One for one.
    Packet,

    /// Uncompressed sound.
    Frames {
        /// Size of a sample.
        size: NonZeroU32,

        /// How long one lasts, if packets do not say that. In a fragment a whole packet can be a sample,
        /// which then may last longer than its sound.
        ticks: Option<NonZeroU32>,
    },

    /// In groups of several samples, which a file has to count in a way of their own.
    Group,

    /// Not at all, because they are in another file.
    External,
}

impl Unit {
    /// `source` is how the file that `entry` comes from described its samples in `moov`. Times are in
    /// ticks of `clock`.
    fn new(entry: &Entry, source: Option<&Samples>, clock: Clock) -> Self {
        // Fragments give no size that holds for the whole track, but the entry may.
        let size = source.map_or(SampleSize::Unstated, Samples::size);
        let stated = !matches!(size, SampleSize::Unstated);
        let pack = match size {
            SampleSize::Fixed(size) => entry.shape.pack(size),
            SampleSize::Unstated if entry.shape.is_unclear(1) => None,
            SampleSize::Unstated => entry.shape.pack(1),
            SampleSize::Each => None,
        };
        match pack {
            _ if entry.external => Self::External,
            Some(Pack {
                samples: 1, bytes, ..
            }) => NonZeroU32::new(bytes).map_or(Self::Packet, |size| Self::Frames {
                size,
                ticks: Self::ticks(entry, clock).filter(|_| !stated),
            }),
            // In fragments, a group of samples can also be one that has a size of its own.
            Some(_) if stated => Self::Group,
            _ => Self::Packet,
        }
    }

    /// How long one sample of uncompressed sound lasts, if that is a whole number of ticks.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "rates are positive, and what does not fit saturates"
    )]
    fn ticks(entry: &Entry, clock: Clock) -> Option<NonZeroU32> {
        let clock = f64::from(clock.ticks_per_second());
        let rate = entry.audio.as_ref()?.rate;
        let whole = clock % rate == 0.0;
        NonZeroU32::new((clock / rate) as u32).filter(|_| whole)
    }
}

impl Preface {
    /// Where `mvhd` has six times that `QuickTime` programs use, counted from after its duration. MP4
    /// has zeros there.
    const TIMES: usize = 52;

    /// For an MP4 file of tracks that come from some other kind of file. `major` is the specification that fits
    /// it best, and `compatible` are all that a reader can go by, which should have `major` among them.
    #[must_use]
    pub fn new(major: Code, compatible: &[Code]) -> Self {
        // Normal speed and full volume, bytes for later use, the matrix, more of these, and the next track ID.
        let mut rest = [&[0, 1, 0, 0, 1, 0][..], &[0; 10]].concat();
        rest.extend(
            Track::UPRIGHT
                .iter()
                .flat_map(|number| number.to_be_bytes()),
        );
        rest.extend([0; 28]);
        Self {
            file_type: Some(FileType {
                major,
                minor: 0,
                compatible: compatible.to_vec(),
                atom: Atom {
                    code: Code::FTYP,
                    parent: None,
                    at: 0,
                    body: 0..0,
                },
            }),
            clock: Clock::per_second(1000),
            header: Header {
                flags: [0; 3],
                created: 0,
                modified: 0,
                middle: Vec::new(),
                rest,
            },
            kept: Vec::new(),
        }
    }

    /// The same as another file's. `moov` is the bytes of [`Movie::atom`], all of its
    /// [`range`](Atom::range), and `file_type` is `None` if the file had none.
    ///
    /// Everything in `moov` is kept as it is, titles and other metadata included, except for its tracks
    /// and what follows from them. Some of it may be about times, such as chapters in `udta`:
    /// whether that still holds after a cut is for the caller to judge.
    ///
    /// Of a file with fragments, only well-known brands are kept that promise nothing about them. If the
    /// major one is not among these, the first that is takes its place, or else `isom`. Without
    /// `file_type` the new file has none either, and is written as `QuickTime`.
    ///
    /// # Errors
    /// If the bytes are not `moov` or not as long as that of `movie`, or if they are damaged.
    pub fn copied(
        file_type: Option<&FileType>,
        movie: &Movie,
        moov: &[u8],
    ) -> Result<Self, WriteError> {
        let moov = Field::given(&movie.atom, moov)?;
        let made_anew = [Code::MVHD, Code::MVEX, Code::TRAK];
        let ([mvhd, ..], kept) = moov.split(made_anew)?;
        let mvhd = mvhd.ok_or(moov.atom.error(ErrorKind::Missing(Code::MVHD)))?;
        let header = Header::read(&mvhd, 4)?;
        if header.rest.len() < Self::TIMES + 28 {
            return Err(mvhd.bad().into());
        }
        Ok(Self {
            file_type: file_type.map(|file_type| {
                if movie.fragmented {
                    Self::without_fragments(file_type)
                } else {
                    file_type.clone()
                }
            }),
            clock: movie.clock,
            header,
            kept,
        })
    }

    /// What a file with the brands of `file_type` is once its fragments are gone.
    fn without_fragments(file_type: &FileType) -> FileType {
        // DASH and CMAF have many brands, and all promise fragments. So only those are kept that are
        // known not to.
        let plain = |brand: &Code| {
            let known = matches!(
                &brand.0,
                b"mp41" | b"mp42" | b"avc1" | b"av01" | b"M4A " | b"M4B " | b"M4V " | b"qt  "
            );
            known
                || [b"iso", b"3gp", b"3g2"]
                    .iter()
                    .any(|start| brand.0.starts_with(*start))
        };
        let compatible = file_type.compatible.iter().copied().filter(plain);
        let mut compatible: Vec<_> = compatible.collect();
        let major = Some(file_type.major).filter(plain);
        let major = major.or(compatible.first().copied()).unwrap_or(Code::ISOM);
        if compatible.is_empty() {
            compatible.push(major);
        }
        FileType {
            atom: file_type.atom.clone(),
            major,
            minor: file_type.minor,
            compatible,
        }
    }

    /// Names the brands that a reader has to know to follow the fragments this crate writes.
    pub(crate) fn add_fragments(&mut self) -> Result<(), WriteError> {
        let quicktime = self.is_quicktime();
        let file_type = self.file_type.as_mut().filter(|_| !quicktime);
        let file_type = file_type.ok_or(WriteError::Unstorable(Code::MVEX))?;
        for brand in [Code::ISO5, Code::ISO6] {
            if !file_type.compatible.contains(&brand) {
                file_type.compatible.push(brand);
            }
        }
        Ok(())
    }

    /// Writes `ftyp`, if there is to be one.
    pub(crate) fn write_file_type(&self, out: &mut Atoms) {
        let Some(file_type) = &self.file_type else {
            return;
        };
        let open = out.open(Code::FTYP);
        out.raw(&file_type.major.0);
        out.word(file_type.minor);
        for brand in &file_type.compatible {
            out.raw(&brand.0);
        }
        out.close(open);
    }

    /// Whether it is a `QuickTime` file and not an MP4 one.
    pub(crate) fn is_quicktime(&self) -> bool {
        let major = self.file_type.as_ref().map(|file_type| file_type.major);
        major.is_none_or(|major| major == Code::QT)
    }

    /// Writes `mvhd` for a movie of `duration` ticks of `clock`, whose highest track ID is `last_id`.
    pub(crate) fn write_header(&self, out: &mut Atoms, clock: Clock, duration: u64, last_id: u32) {
        let mut rest = self.header.rest.clone();
        for time in rest[Self::TIMES..Self::TIMES + 24].as_chunks_mut().0 {
            let ticks = u32::from_be_bytes(*time);
            let moved = self.clock.convert(ticks.into(), clock);
            let moved = moved.and_then(|moved| u32::try_from(moved).ok());
            *time = moved.unwrap_or(0).to_be_bytes();
        }
        let next = last_id.saturating_add(1);
        rest[Self::TIMES + 24..Self::TIMES + 28].copy_from_slice(&next.to_be_bytes());
        let rate = clock.ticks_per_second().to_be_bytes();
        self.header.write(out, Code::MVHD, &rate, duration, &rest);
    }
}

impl TrackPreface {
    /// The same as a track of another file, given that file's `movie` and the bytes of its
    /// [`atom`](Movie::atom).
    ///
    /// Everything is kept as it is, except for the tables that describe samples and durations. The
    /// edits are those in [`track.timing`](Track::timing), so change them there to present
    /// another part of the track.
    ///
    /// # Errors
    /// If the bytes are not `moov` or not as long as that of `movie`, or `track` is not in them, or they
    /// are damaged. If the track is encrypted, because what decrypts it is not copied yet.
    pub fn copied(track: &Track, movie: &Movie, moov: &[u8]) -> Result<Self, WriteError> {
        let moov = Field::given(&movie.atom, moov)?;
        let field = moov.part(&track.atom)?;
        let mut notes = Notes::new();
        let (read, source) = Track::read(&field, track.index, movie, 0, &mut notes)?;
        let mut preface = Self::of(&field, &read, source, &track.timing.edits)?;
        preface.goes_on = movie.fragmented;
        preface.listed = notes.used().saturating_sub(read.timing.edits.len());
        Ok(preface)
    }

    /// From a `trak` and what was `read` of it. `source` has the samples that it describes.
    pub(crate) fn of(
        field: &Field<'_>,
        read: &Track,
        source: Option<Samples>,
        edits: &[Edit],
    ) -> Result<Self, WriteError> {
        if read.entries.is_empty() {
            return Err(WriteError::Missing(Code::STSD));
        }
        if read.timing.packing != Packing::Whole {
            return Err(WriteError::Packed);
        }
        let missing = |code| field.atom.error(ErrorKind::Missing(code));
        let ([tkhd, _edts, mdia], in_trak) = field.split([Code::TKHD, Code::EDTS, Code::MDIA])?;
        let tkhd = tkhd.ok_or(missing(Code::TKHD))?;
        let mdia = mdia.ok_or(missing(Code::MDIA))?;
        let ([mdhd, minf], in_mdia) = mdia.split([Code::MDHD, Code::MINF])?;
        let mdhd = mdhd.ok_or(missing(Code::MDHD))?;
        let minf = minf.ok_or(missing(Code::MINF))?;
        let ([stbl], in_minf) = minf.split([Code::STBL])?;
        let stbl = stbl.ok_or(missing(Code::STBL))?;
        let made_anew = [
            Code::STSD,
            Code::STTS,
            Code::CTTS,
            Code::STSC,
            Code::STSZ,
            Code::STZ2,
            Code::STCO,
            Code::CO64,
            Code::STSS,
        ];
        let ([stsd, ..], in_stbl) = stbl.split(made_anew)?;
        let entries = read.entries.iter();
        let setups = entries
            .clone()
            .map(|entry| Unit::new(entry, source.as_ref(), read.timing.clock));
        Ok(Self {
            id: read.id,
            handler: read.handler,
            clock: read.timing.clock,
            edits: edits.to_vec(),
            setups: setups.collect(),
            uncompressed: entries.clone().any(|entry| entry.shape.uncompressed),
            header: Header::read(&tkhd, 8)?,
            media: Header::read(&mdhd, 4)?,
            entries: stsd.ok_or(missing(Code::STSD))?.bytes.to_vec(),
            in_trak,
            in_mdia,
            in_minf,
            in_stbl,
            // If some samples could not be read, their numbers can't be relied on either.
            source: source.filter(|samples| samples.end().is_some()),
            goes_on: false,
            listed: 0,
            is_new: false,
            preroll: 0,
        })
    }
}

/// `mvhd`, `tkhd` or `mdhd`: they differ only in what is before the duration and after it.
#[derive(Clone, Debug)]
pub(crate) struct Header {
    flags: [u8; 3],

    created: u64,

    modified: u64,

    /// What is between those times and the duration.
    middle: Vec<u8>,

    /// What comes after the duration.
    rest: Vec<u8>,
}

impl Header {
    /// `middle` is how many bytes come between the times and the duration.
    fn read(field: &Field<'_>, middle: usize) -> Result<Self, Error> {
        let wide = field.version()? == 1;
        let time = |at: usize| {
            let bytes = field.bytes.get(at..)?;
            if wide {
                bytes.first_chunk().copied().map(u64::from_be_bytes)
            } else {
                let short = bytes.first_chunk().copied().map(u32::from_be_bytes);
                short.map(u64::from)
            }
        };
        let width = if wide { 8 } else { 4 };
        let middle_at = 4 + 2 * width;
        let read = || {
            Some(Self {
                flags: field.bytes.get(1..4)?.try_into().ok()?,
                created: time(4)?,
                modified: time(4 + width)?,
                middle: field.bytes.get(middle_at..middle_at + middle)?.to_vec(),
                rest: field.bytes.get(middle_at + middle + width..)?.to_vec(),
            })
        };
        read().ok_or(field.bad())
    }

    /// How many bytes it takes, at most.
    pub(crate) const fn len(&self) -> usize {
        40 + self.middle.len() + self.rest.len()
    }

    /// Writes it again with another duration.
    pub(crate) fn write_lasting(&self, out: &mut Atoms, code: Code, duration: u64) {
        self.write(out, code, &self.middle, duration, &self.rest);
    }

    fn write(&self, out: &mut Atoms, code: Code, middle: &[u8], duration: u64, rest: &[u8]) {
        // All 32 bits set would mean that the duration is not known.
        let wide = duration >= u32::MAX.into()
            || self.created > u32::MAX.into()
            || self.modified > u32::MAX.into();
        let open = out.open(code);
        out.raw(&[u8::from(wide)]);
        out.raw(&self.flags);
        out.time(self.created, wide);
        out.time(self.modified, wide);
        out.raw(middle);
        out.time(duration, wide);
        out.raw(rest);
        out.close(open);
    }
}
