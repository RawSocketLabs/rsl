//! Tracks that were not in an MP4 file before.

use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroU32;
use core::ops::{BitAnd, BitOr, Shl, Shr};

use media_types::{Clock, Edit};

use crate::encode::Atoms;
use crate::field::{Field, Notes};
use crate::{Atom, Code, Entry, Language, Movie, Reader, Track, TrackPreface, WriteError};

/// What to say of a track that comes from some other kind of file.
///
/// ```
/// use core::num::NonZeroU32;
///
/// use media_isobmff::{Code, NewEntry, NewTrack, TrackPreface};
/// use media_types::Clock;
///
/// // 48 kHz AAC-LC in stereo.
/// let mut entry = NewEntry::sound(Code(*b"mp4a"), 2, 48_000);
/// entry.push_esds(0x40, Some(&[0x11, 0x90]));
/// let mut track = NewTrack::new(NonZeroU32::MIN, Clock::per_second(48_000), entry);
/// track.name = "Commentary".into();
/// let preface = TrackPreface::new(&track)?;
/// # let _ = preface;
/// # Ok::<(), media_isobmff::WriteError>(())
/// ```
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct NewTrack {
    /// The number the file is to know it by, which no other track has.
    pub id: NonZeroU32,

    /// What it counts time in. Its packets have to have their times in this.
    pub clock: Clock,

    /// Which parts of it to present, and when. If there are none, all of it from time 0 on.
    pub edits: Vec<Edit>,

    /// How its samples are coded.
    pub entry: NewEntry,

    /// Its language. Many programs, ffmpeg among them, only know codes of three letters. Of a tag such as
    /// `pt-BR` they are given the one for its language, `por`, if ISO 639-2 has one.
    pub language: Language,

    /// Whether it is meant to be played.
    pub enabled: bool,

    /// Tracks with the same number here, if it is not 0, are there to choose one of. For instance the same talk
    /// in several languages.
    pub group: u16,

    /// How many samples before any other one have to be decoded for that one to come out right, as is so with
    /// Opus. 0 says nothing about it.
    pub preroll: u16,

    /// Width to show it at, in pixels before `matrix` is applied. 0 for sound.
    pub width: f64,

    /// Height to show it at, in the same terms.
    pub height: f64,

    /// How to place it in the picture, in the terms of [`Track::matrix`].
    pub matrix: [i32; 9],

    /// What the file calls the kind of track, for people to read. Many programs show it as a title.
    pub name: String,
}

/// A codec and its setup, for a [`NewTrack`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewEntry {
    codec: Code,

    media: Media,

    /// The atoms inside it, whole.
    atoms: Vec<u8>,
}

/// What an entry says of the samples themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Media {
    Picture { width: u16, height: u16 },
    Sound { channels: u16, rate: u32, bits: u16 },
}

impl NewEntry {
    /// Pictures of this size in pixels, as coded. `codec` is such as `avc1`.
    #[must_use]
    pub const fn picture(codec: Code, width: u16, height: u16) -> Self {
        Self::new(codec, Media::Picture { width, height })
    }

    /// Sound with this many samples a second. `codec` is such as `mp4a`. There is no room for a rate of 65,536 or
    /// more. Of `fLaC` the file then says a half of it, or a quarter and so on, as its specification asks, and of
    /// other coded sound 0. Both leave the true rate to the codec's setup. Uncompressed sound has none, so it
    /// can't be stored.
    ///
    /// It has 16 bits a value, as the file says of most coded sound whatever it really has. See
    /// [`with_bits`](Self::with_bits).
    #[must_use]
    pub const fn sound(codec: Code, channels: u16, rate: u32) -> Self {
        let bits = 16;
        let media = Media::Sound {
            channels,
            rate,
            bits,
        };
        Self::new(codec, media)
    }

    /// Sound with this many bits a value, for the codecs that have a say in it: uncompressed sound such as
    /// `ipcm`, and `fLaC`. Pictures stay as they are.
    #[must_use]
    pub const fn with_bits(mut self, count: u16) -> Self {
        if let Media::Sound { bits, .. } = &mut self.media {
            *bits = count;
        }
        self
    }

    const fn new(codec: Code, media: Media) -> Self {
        Self {
            codec,
            media,
            atoms: Vec::new(),
        }
    }

    /// Puts an atom inside it, after those that are there, such as the codec's setup in [`Code::AVCC`].
    pub fn push(&mut self, code: Code, body: &[u8]) {
        // A size that is too large for it is found by `TrackPreface::new`, by the sum.
        let size = u32::try_from(body.len() + 8).unwrap_or(u32::MAX);
        self.atoms.extend_from_slice(&size.to_be_bytes());
        self.atoms.extend_from_slice(&code.0);
        self.atoms.extend_from_slice(body);
    }

    /// Puts in the setup of an MPEG-4 codec, or of one that MPEG-4 has a number for. `object_type` is that
    /// number, and `setup` what [`Entry::decoder_setup`] gives.
    pub fn push_esds(&mut self, object_type: u8, setup: Option<&[u8]>) {
        // Tags and values are those of ISO/IEC 14496-1, as ffmpeg writes them.
        let stream = match self.media {
            Media::Picture { .. } => 0x11,
            Media::Sound { .. } => 0x15,
        };
        // After those: a buffer size and two bit rates, which 0 leaves open.
        let mut decoder = [&[object_type, stream][..], &[0; 11]].concat();
        if let Some(setup) = setup {
            decoder.extend(Self::descriptor(5, setup));
        }
        // An ID and flags, which a file has no use for.
        let mut stream = [0; 3].to_vec();
        stream.extend(Self::descriptor(4, &decoder));
        // How packets are made up, for which 2 means MP4.
        stream.extend(Self::descriptor(6, &[2]));
        let mut esds = [0; 4].to_vec();
        esds.extend(Self::descriptor(3, &stream));
        self.push(Code::ESDS, &esds);
    }

    /// An MPEG-4 descriptor. Its length always takes four bytes, of 7 bits each.
    fn descriptor(tag: u8, body: &[u8]) -> Vec<u8> {
        let length = [21, 14, 7, 0].map(|shift: u32| {
            let bits = body.len().shr(shift).bitand(0x7F).to_le_bytes()[0];
            bits.bitor(if shift == 0 { 0 } else { 0x80 })
        });
        [&[tag][..], &length, body].concat()
    }

    /// Writes it as it goes into `stsd`.
    fn write(&self, out: &mut Atoms) {
        let open = out.open(self.codec);
        // The samples are in the file itself, which is the first data reference.
        out.raw(&[0, 0, 0, 0, 0, 0, 0, 1]);
        match self.media {
            Media::Picture { width, height } => {
                out.raw(&[0; 16]);
                out.raw(&width.to_be_bytes());
                out.raw(&height.to_be_bytes());
                // 72 dots per inch both ways, and one picture per sample.
                out.word(72 << 16);
                out.word(72 << 16);
                out.raw(&[0, 0, 0, 0, 0, 1]);
                // No name for what coded it, 24 bits per pixel, and no palette.
                out.raw(&[0; 32]);
                out.raw(&[0, 24, 0xFF, 0xFF]);
            }
            Media::Sound {
                channels,
                rate,
                bits,
            } => {
                out.raw(&[0; 8]);
                out.raw(&channels.to_be_bytes());
                out.raw(&bits.to_be_bytes());
                out.raw(&[0; 4]);
                out.word(u32::from(self.codec.stored_rate(rate)).shl(16_u32));
            }
        }
        out.raw(&self.atoms);
        out.close(open);
    }

    /// Whether `read` says the same of the samples.
    fn is(&self, read: &Entry) -> bool {
        let same = match self.media {
            Media::Picture { width, height } => read
                .video
                .is_some_and(|video| (video.width, video.height) == (width, height)),
            Media::Sound {
                channels,
                rate,
                bits,
            } => {
                // Uncompressed sound is described nowhere else, so all of this has to be right.
                let is_clear = !self.codec.is_uncompressed()
                    || (channels > 0
                        && rate > 0
                        && rate == self.codec.stored_rate(rate).into()
                        && read.value_bits() == self.codec.value_bits().or(Some(bits.into())));
                // Its rate is laid out in another way.
                let is_true_hd = self.codec == Code(*b"mlpa");
                let is_known = !self.codec.is_counted_plain() && !is_true_hd;
                let as_given = read.audio.is_some_and(|audio| {
                    (audio.channels, audio.bit_depth) == (channels.into(), bits.into())
                });
                is_clear && is_known && as_given
            }
        };
        same && read.codec == self.codec
    }
}

impl NewTrack {
    /// A track to be played, of unknown language. Pictures are shown at the size they are coded in. All
    /// sound is in one `group`, so that a player does not play two tracks of it at once.
    #[must_use]
    pub fn new(id: NonZeroU32, clock: Clock, entry: NewEntry) -> Self {
        let (width, height, group) = match entry.media {
            Media::Picture { width, height } => (width.into(), height.into(), 0),
            Media::Sound { .. } => (0.0, 0.0, 1),
        };
        Self {
            id,
            clock,
            edits: Vec::new(),
            entry,
            language: Language::Iso639("und".into()),
            enabled: true,
            group,
            preroll: 0,
            width,
            height,
            matrix: Track::UPRIGHT,
            name: String::new(),
        }
    }

    /// The `trak`, without samples and edits.
    fn write(&self) -> Atoms {
        let mut out = Atoms::default();
        let trak = out.open(Code::TRAK);
        self.write_header(&mut out);
        let mdia = out.open(Code::MDIA);

        let mdhd = out.open(Code::MDHD);
        out.raw(&[0; 12]);
        out.word(self.clock.ticks_per_second());
        out.word(0);
        out.raw(&self.language.packed().to_be_bytes());
        out.raw(&[0; 2]);
        out.close(mdhd);
        if let Language::Bcp47(tag) = &self.language {
            let elng = out.open(Code::ELNG);
            out.raw(&[0; 4]);
            out.raw(tag.as_bytes());
            out.raw(&[0]);
            out.close(elng);
        }

        let (handler, header, flags, zeros) = match self.entry.media {
            Media::Picture { .. } => (Code::VIDE, Code(*b"vmhd"), 1, 8),
            Media::Sound { .. } => (Code::SOUN, Code(*b"smhd"), 0, 4),
        };
        let hdlr = out.open(Code::HDLR);
        out.raw(&[0; 8]);
        out.raw(&handler.0);
        out.raw(&[0; 12]);
        out.raw(self.name.as_bytes());
        out.raw(&[0]);
        out.close(hdlr);

        let minf = out.open(Code::MINF);
        let header = out.open(header);
        out.word(flags);
        out.raw(&[0; 8][..zeros]);
        out.close(header);
        let dinf = out.open(Code::DINF);
        let dref = out.open(Code::DREF);
        out.word(0);
        out.word(1);
        // The flag says that this is the file itself.
        out.atom(Code(*b"url "), &[0, 0, 0, 1]);
        out.close(dref);
        out.close(dinf);
        let stbl = out.open(Code::STBL);
        let stsd = out.open(Code::STSD);
        out.word(0);
        out.word(1);
        self.entry.write(&mut out);
        for open in [stsd, stbl, minf, mdia, trak] {
            out.close(open);
        }
        out
    }

    /// Writes `tkhd`.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "what does not fit is not read back as it was given"
    )]
    fn write_header(&self, out: &mut Atoms) {
        let tkhd = out.open(Code::TKHD);
        // It is part of the movie, and maybe enabled.
        out.word(2 + u32::from(self.enabled));
        out.raw(&[0; 8]);
        out.word(self.id.get());
        out.raw(&[0; 18]);
        out.raw(&self.group.to_be_bytes());
        // Full volume, for sound.
        out.raw(&match self.entry.media {
            Media::Picture { .. } => [0; 4],
            Media::Sound { .. } => [1, 0, 0, 0],
        });
        for number in self.matrix {
            out.raw(&number.to_be_bytes());
        }
        for size in [self.width, self.height] {
            // Rounded, as `core` has no function for it.
            out.word((size * 65_536.0 + 0.5) as u32);
        }
        out.close(tkhd);
    }

    /// The first atom that says something else than it should, if a [`Reader`] makes `read` of it.
    fn misread(&self, read: &Track) -> Option<Code> {
        // It has room for 65,536ths of a pixel.
        let is_near = |read: f64, given: f64| (read - given).abs() * 65_536.0 < 1.0;
        let size = is_near(read.width, self.width) && is_near(read.height, self.height);
        let language = match self.language {
            Language::Bcp47(_) => Code::ELNG,
            _ => Code::MDHD,
        };
        let is_read = [
            (Code::TKHD, size),
            (language, read.language == self.language),
            (Code::HDLR, read.handler_name == self.name),
            (
                Code::STSD,
                matches!(&read.entries[..], [entry] if self.entry.is(entry)),
            ),
        ];
        let wrong = is_read.into_iter().find(|&(_, is_read)| !is_read);
        wrong.map(|(code, _)| code)
    }
}

impl TrackPreface {
    /// The furthest that a sample can be from the one that has to be decoded for it.
    const MOST_PREROLL: u16 = 1 << 15;

    /// A track that was not in an MP4 file before.
    ///
    /// # Errors
    /// [`WriteError::Unstorable`] if a [`Reader`] would not read all of it back as it was given: a name with a
    /// zero in it, say, or a size of 65,536 pixels. Also if a language tag has anything but printable ASCII in
    /// it, or the clock has over 2³¹ − 1 ticks a second, which many programs misread. If the entry says that
    /// samples are encrypted, or it is larger than `moov` may be.
    ///
    /// What can't be said of the edits is found by [`Index::finish`](crate::Index::finish).
    pub fn new(track: &NewTrack) -> Result<Self, WriteError> {
        let texts = track.name.len() + track.language.as_str().unwrap_or_default().len();
        if (track.entry.atoms.len() + texts) as u64 >= Reader::MAX_MOVIE {
            return Err(WriteError::TooLarge(Code::MOOV));
        }
        if let Language::Bcp47(tag) = &track.language {
            let is_printable = tag.bytes().all(|byte| byte.is_ascii_graphic());
            if tag.is_empty() || !is_printable {
                return Err(WriteError::Unstorable(Code::ELNG));
            }
        }
        if track.clock.ticks_per_second() > i32::MAX.unsigned_abs() {
            return Err(WriteError::Unstorable(Code::MDHD));
        }
        if track.preroll > Self::MOST_PREROLL {
            return Err(WriteError::Unstorable(Code::SGPD));
        }
        let bytes = track.write().into_bytes();
        let field = Field {
            atom: Atom {
                code: Code::TRAK,
                parent: Some(Code::MOOV),
                at: 0,
                body: 8..bytes.len() as u64,
            },
            bytes: &bytes[8..],
        };
        // Only the lengths of edits are in the movie's clock, and it has none yet.
        let movie = Movie {
            clock: track.clock,
            duration: None,
            fragment_duration: None,
            matrix: Track::UPRIGHT,
            fragmented: false,
            atom: field.atom.clone(),
        };
        let mut notes = Notes::new();
        let (read, _) = Track::read(&field, 0, &movie, 0, &mut notes)?;
        if let Some(code) = track.misread(&read) {
            return Err(WriteError::Unstorable(code));
        }
        let mut preface = Self::of(&field, &read, None, &track.edits)?;
        // That it lacks tables is noted too. The atoms in the entry, which are not made here, come last.
        let atoms_at = (bytes.len() - track.entry.atoms.len()) as u64;
        let faults = notes.take_faults();
        let is_faulty = faults.iter().any(|fault| fault.at >= atoms_at);
        if is_faulty || notes.overflow(&field.atom).is_err() {
            return Err(WriteError::Unstorable(Code::STSD));
        }
        preface.listed = notes.used();
        preface.is_new = true;
        preface.preroll = track.preroll;
        Ok(preface)
    }
}
