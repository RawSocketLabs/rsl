//! Sample entries: a codec, its setup, and what the samples it describes look like.

use alloc::vec::Vec;
use core::ops::{BitAnd, BitOr, Shl};

use media_types::{Packing, Pcm, Values};

use crate::field::{Children, Field, Notes};
use crate::layout::{Picture, Sound, SoundV1, SoundV2};
use crate::{Atom, Code, Error, ErrorKind};

/// One way that a track's samples are coded. Most tracks have one.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Entry {
    /// The codec, such as `avc1`, or what protects it, such as `encv`.
    pub codec: Code,

    /// The codec inside, where `codec` names what was done to it.
    pub original: Option<Code>,

    /// Picture size, on a video track.
    pub video: Option<Video>,

    /// Sample rate and channels, on an audio track.
    pub audio: Option<Audio>,

    /// How samples become codec frames.
    pub packing: Packing,

    /// Whether its samples are in another file. They are then left out.
    pub external: bool,

    /// Whether the data reference explicitly locates samples in this file.
    pub self_contained: bool,

    /// Where the entry is.
    pub atom: Atom,

    /// The atoms inside it, and inside `QuickTime`'s `wave`. [`Entry::get`] gives their contents.
    /// Empty for kinds of track other than video and audio, because where theirs start is not
    /// known.
    pub atoms: Vec<Atom>,

    /// The entry's contents, after its size and code.
    pub bytes: Vec<u8>,

    pub(crate) shape: Shape,
}

/// Picture size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Video {
    /// Width of the coded picture in pixels.
    pub width: u16,

    /// Height of the coded picture in pixels.
    pub height: u16,
}

/// Sample rate and channels, as the entry gives them. Many codecs have their own word on these in
/// their setup, and there the entry can be wrong.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Audio {
    /// Samples per second. The oldest layout can't give 65,536 or more, and may then say 0.
    pub rate: f64,

    /// Number of channels.
    pub channels: u32,

    /// Bits per sample. It is 16 for most sound, whatever is true: see [`Entry::value_bits`].
    pub bit_depth: u32,
}

/// What a kind of track puts at the start of its entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Media {
    Picture,

    /// `extended` if `QuickTime`'s longer layouts are allowed.
    Sound {
        extended: bool,
    },

    Other,
}

/// How the samples of an entry become packets, when that is not one for one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shape {
    /// Whether they are uncompressed sound, stored an audio frame at a time.
    pub(crate) uncompressed: bool,

    /// Whether the entry says that their values take other room than their bits need.
    padded: bool,

    /// What the values of `lpcm` are like, if the entry says so.
    linear: Option<Linear>,

    /// What to use when the size of a sample is given as 1.
    one: One,
}

/// What `QuickTime` says of `lpcm`, in flags that Apple's Core Audio has too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Linear(u32);

impl Linear {
    const FLOAT: u32 = 0x1;

    const BIG_ENDIAN: u32 = 0x2;

    const SIGNED: u32 = 0x4;

    /// All of one channel comes before the next.
    const SPLIT: u32 = 0x20;

    /// How many of the bits come after the point.
    const FRACTION: u32 = 0x1F80;

    /// Values of this many bits. `None` if they are not one after another, or not whole numbers either.
    fn pcm(self, bits: u8) -> Option<Pcm> {
        let has = |flag: u32| self.0.bitand(flag) != 0;
        if has(Self::SPLIT.bitor(Self::FRACTION)) {
            return None;
        }
        let values = if has(Self::FLOAT) {
            Values::Float
        } else if has(Self::SIGNED) {
            Values::Signed
        } else {
            Values::Unsigned
        };
        Pcm::new(values, bits, has(Self::BIG_ENDIAN))
    }
}

/// What it means that a sample's size is given as 1. `QuickTime` does that for sound whatever the size
/// is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum One {
    /// One byte.
    #[default]
    Byte,

    /// These units.
    Unit(Pack),

    /// Something that the entry should say and does not.
    Unknown,
}

/// Samples to put together in one packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pack {
    /// How many samples make a unit.
    pub(crate) samples: u32,

    /// Size of a unit.
    pub(crate) bytes: u32,

    /// Most units in a packet.
    pub(crate) most: u32,
}

impl Pack {
    /// Most audio frames of uncompressed sound in a packet, as in ffmpeg.
    const FRAMES: u32 = 1024;

    /// Largest unit believed. It keeps every sum of sizes within 64 bits.
    const MAX_BYTES: u32 = 1 << 24;

    fn new(samples: u32, bytes: u32, most: u32) -> Option<Self> {
        let valid = samples > 0 && (1..=Self::MAX_BYTES).contains(&bytes);
        valid.then_some(Self {
            samples,
            bytes,
            most,
        })
    }

    /// Bytes that `samples` take.
    pub(crate) fn size(self, samples: u64) -> u64 {
        samples.div_ceil(self.samples.into()) * u64::from(self.bytes)
    }

    /// Most samples in a packet.
    pub(crate) fn limit(self) -> u64 {
        u64::from(self.samples) * u64::from(self.most)
    }
}

impl Shape {
    /// How to pack samples that the file says are all `size` bytes.
    pub(crate) fn pack(self, size: u32) -> Option<Pack> {
        match self.one {
            One::Unit(unit) if size == 1 => Some(unit),
            _ => Pack::new(1, size, Pack::FRAMES).filter(|_| self.uncompressed),
        }
    }

    /// Whether it can't be told how large samples are that the file says are all `size` bytes.
    pub(crate) fn is_unclear(self, size: u32) -> bool {
        size == 1 && self.one == One::Unknown
    }
}

impl Entry {
    /// Length of what every entry starts with: six bytes kept for later use, and the number of a
    /// data reference.
    const COMMON: usize = 8;

    pub(crate) fn read(
        field: &Field<'_>,
        media: Media,
        references: &References,
        notes: &mut Notes,
    ) -> Self {
        let mut entry = Self {
            codec: field.code(),
            original: None,
            video: None,
            audio: None,
            packing: Packing::Whole,
            external: false,
            self_contained: false,
            atom: field.atom.clone(),
            atoms: Vec::new(),
            bytes: field.bytes.to_vec(),
            shape: Shape::default(),
        };
        if let Some((external, self_contained)) = notes.checked(references.resolve(field)) {
            entry.external = external;
            entry.self_contained = self_contained;
        }
        let atoms_at = match media {
            Media::Picture => entry.picture(field),
            Media::Sound { extended } => entry.sound(field, extended),
            Media::Other => Ok(None),
        };
        let atoms = atoms_at.and_then(|at| at.map(|at| field.children_after(at)).transpose());
        if let Some(atoms) = notes.checked(atoms).flatten() {
            entry.list(atoms, notes);
        }
        let encrypted = matches!(
            entry.codec,
            Code::ENCV | Code::ENCA | Code::ENCT | Code::ENCS
        );
        if encrypted || entry.atoms.iter().any(|atom| atom.code == Code::SINF) {
            entry.packing = Packing::Encrypted;
        }
        entry
    }

    /// The contents of the first atom named `code` in [`Entry::atoms`], such as [`Code::AVCC`].
    #[must_use]
    pub fn get(&self, code: Code) -> Option<&[u8]> {
        let atom = self.atoms.iter().find(|atom| atom.code == code)?;
        let from = |at: u64| usize::try_from(at.checked_sub(self.atom.body.start)?).ok();
        self.bytes.get(from(atom.body.start)?..from(atom.body.end)?)
    }

    /// Which codec `esds` names, as a number from the MPEG-4 registration authority's list: 0x40 is AAC.
    /// `mp4a` and `mp4v` stand for many codecs, and only this tells them apart.
    #[must_use]
    pub fn object_type(&self) -> Option<u8> {
        self.decoder()?.first().copied()
    }

    /// What `esds` holds for the decoder, such as the `AudioSpecificConfig` of AAC. MP3 needs none, for
    /// example, and has none.
    #[must_use]
    pub fn decoder_setup(&self) -> Option<&[u8]> {
        /// Tag of the descriptor that only the decoder understands.
        const SETUP: u8 = 5;

        /// Bytes before it: the codec, what kind of stream it is, a buffer size and two bit rates.
        const FIXED: usize = 13;

        descriptor(self.decoder()?.get(FIXED..)?, SETUP).map(|(setup, _)| setup)
    }

    /// Borrow the sole MPEG-4 `AudioSpecificConfig` of a self-contained
    /// `mp4a` entry for signaling to another decoder.
    ///
    /// This checks the descriptor boundaries and stream type, leaving
    /// interpretation of the configuration to the audio codec. Accepts
    /// a single version-zero `esds`, no ES dependency, URL or OCR reference,
    /// and either no SL descriptor or the predefined MP4 configuration.
    /// Extra descriptors, an empty setup or external data return `None`.
    /// For inspection of other layouts use [`Self::decoder_setup`].
    #[must_use]
    pub fn audio_specific_config(&self) -> Option<&[u8]> {
        if self.codec != Code(*b"mp4a")
            || self.audio.is_none()
            || self.external
            || self.packing != Packing::Whole
            || self.atoms.iter().filter(|a| a.code == Code::ESDS).count() != 1
        {
            return None;
        }
        let ([0, 0, 0, 0], esds) = self.get(Code::ESDS)?.split_first_chunk()? else {
            return None;
        };
        let (stream, []) = descriptor(esds, 3)? else {
            return None;
        };
        let ([_, _, flags], body) = stream.split_first_chunk()?;
        if flags & 0xe0 != 0 {
            return None;
        }
        let (decoder, tail) = descriptor(body, 4)?;
        if !tail.is_empty() && !matches!(descriptor(tail, 6)?, ([2], [])) {
            return None;
        }

        // MPEG-4 Audio, streamType 5, downstream, reserved bit set.
        let ([0x40, 0x15, ..], setup) = decoder.split_first_chunk::<13>()? else {
            return None;
        };
        let (config, []) = descriptor(setup, 5)? else {
            return None;
        };
        (!config.is_empty()).then_some(config)
    }

    /// The descriptor in `esds` that is about the decoder.
    fn decoder(&self) -> Option<&[u8]> {
        /// Tag of the descriptor that holds the others.
        const STREAM: u8 = 3;

        /// Tag of the one that names the codec, right after its size.
        const DECODER: u8 = 4;

        let (_, esds) = self.get(Code::ESDS)?.split_first_chunk::<4>()?;
        let (stream, _) = descriptor(esds, STREAM)?;
        let (&[_, _, flags], mut rest) = stream.split_first_chunk()?;
        if flags.bitand(0x80) != 0 {
            rest = rest.get(2..)?;
        }
        if flags.bitand(0x40) != 0 {
            let (&length, url) = rest.split_first()?;
            rest = url.get(length.into()..)?;
        }
        if flags.bitand(0x20) != 0 {
            rest = rest.get(2..)?;
        }
        descriptor(rest, DECODER).map(|(decoder, _)| decoder)
    }

    /// Bits that one value of uncompressed sound takes. [`Audio::bit_depth`] says 16 for many of those with
    /// more, where the name of the codec or an atom of its own tells. `None` for any other codec, and if
    /// the file does not say.
    #[must_use]
    pub fn value_bits(&self) -> Option<u32> {
        let codec = self.original.unwrap_or(self.codec);
        let bits = match &codec.0 {
            // Version and flags, then the byte order, then this.
            b"ipcm" | b"fpcm" => self.get(Code(*b"pcmC"))?.get(5).map(|&bits| bits.into()),
            _ if codec.value_bits().is_some() => codec.value_bits(),
            _ if codec.is_uncompressed() => self.audio.map(|audio| audio.bit_depth),
            _ => None,
        };
        bits.filter(|&bits| bits > 0)
    }

    /// How the values of uncompressed sound are stored. `None` for any other codec and for µ-law and A-law, or if
    /// the file does not say or it is a way that [`Pcm`] can't state.
    #[must_use]
    pub fn pcm(&self) -> Option<Pcm> {
        if self.shape.padded {
            return None;
        }
        let bits = u8::try_from(self.value_bits()?).ok()?;
        let codec = self.original.unwrap_or(self.codec);
        match &codec.0 {
            // The two without a name are `raw ` or `twos`, whichever has such values.
            b"raw " | b"NONE" | [0, 0, 0, 0] if bits == 8 => {
                Pcm::new(Values::Unsigned, bits, false)
            }
            b"twos" | b"NONE" | [0, 0, 0, 0] => Pcm::new(Values::Signed, bits, true),
            b"sowt" => Pcm::new(Values::Signed, bits, false),
            b"in24" | b"in32" => Pcm::new(Values::Signed, bits, self.is_big_endian()?),
            b"fl32" | b"fl64" => Pcm::new(Values::Float, bits, self.is_big_endian()?),
            // Only `fpcm` has other sizes.
            b"ipcm" if (16..=32).contains(&bits) => {
                Pcm::new(Values::Signed, bits, self.is_pcmc_big_endian()?)
            }
            b"fpcm" => Pcm::new(Values::Float, bits, self.is_pcmc_big_endian()?),
            b"lpcm" => self.shape.linear?.pcm(bits),
            _ => None,
        }
    }

    /// What `QuickTime`'s `enda` says of the order of bytes. Without one it is the usual order there.
    fn is_big_endian(&self) -> Option<bool> {
        match self.get(Code(*b"enda")) {
            None | Some([0, 0, ..]) => Some(true),
            Some([0, 1, ..]) => Some(false),
            Some(_) => None,
        }
    }

    /// The same of MP4's `pcmC`: after version and flags, the lowest bit of a byte. Another version may be laid out
    /// in another way.
    fn is_pcmc_big_endian(&self) -> Option<bool> {
        let &[version, _, _, _, flags] = self.get(Code(*b"pcmC"))?.first_chunk()?;
        (version == 0).then_some(flags.bitand(1) == 0)
    }

    /// Reads the layout of a video track's entry. Returns where its atoms start.
    fn picture(&mut self, field: &Field<'_>) -> Result<Option<usize>, Error> {
        let common = field.after(Self::COMMON)?;
        let picture = common.layout(Picture::decode_prefix)?;
        self.video = Some(Video {
            width: picture.width,
            height: picture.height,
        });
        Ok(Some(Self::COMMON + Picture::LEN))
    }

    /// Reads the layout of an audio track's entry. Returns where its atoms start.
    fn sound(&mut self, field: &Field<'_>, extended: bool) -> Result<Option<usize>, Error> {
        // If the entry can't be read, that is how it stays.
        self.shape.one = One::Unknown;
        let common = field.after(Self::COMMON)?;
        let sound = common.layout(Sound::decode_prefix)?;
        self.shape.uncompressed = self.codec.is_uncompressed();
        let mut audio = Audio {
            rate: f64::from(sound.rate) / 65_536.0,
            channels: sound.channels.into(),
            bit_depth: sound.bits.into(),
        };
        let uncompressed = self.shape.uncompressed;
        // With compression −2 a sample is a packet, so 1 is its size like any other.
        let mut counted_plain = uncompressed || self.codec.is_counted_plain();
        let new_unit = |samples, bytes| {
            let most = if uncompressed && samples == 1 {
                Pack::FRAMES
            } else {
                1
            };
            Pack::new(samples, bytes, most)
        };
        let mut unit = None;
        // Whether a value may take more room than its bits need.
        let mut padded = false;
        let atoms_at = match (sound.version, extended) {
            (1, true) => {
                let more = common.layout(SoundV1::decode_prefix)?;
                counted_plain = uncompressed || sound.compression != -2;
                if counted_plain {
                    unit = new_unit(more.samples_per_packet, more.bytes_per_frame);
                }
                SoundV1::LEN
            }
            (2, true) => {
                let more = common.layout(SoundV2::decode_prefix)?;
                // Not that of any sound, and it could be text of 300 digits.
                if !(0.0..=f64::from(u32::MAX)).contains(&more.rate) {
                    return Err(field.bad());
                }
                audio = Audio {
                    rate: more.rate,
                    channels: more.channels,
                    bit_depth: more.bits,
                };
                if uncompressed {
                    unit = new_unit(more.samples_per_packet, more.bytes_per_packet);
                    padded = true;
                    self.shape.linear = Some(Linear(more.format_flags));
                }
                // It counts from the start of the entry, so from before the size and code.
                let header = self.atom.body.start - self.atom.at;
                let inside = u64::from(more.atoms).checked_sub(header + Self::COMMON as u64);
                let at = inside.and_then(|at| usize::try_from(at).ok());
                at.filter(|&at| at >= SoundV2::LEN && at <= common.bytes.len())
                    .ok_or(field.bad())?
            }
            _ => Sound::LEN,
        };
        if uncompressed {
            let bits = self.codec.value_bits().unwrap_or(audio.bit_depth);
            let frame = bits.div_ceil(8).checked_mul(audio.channels);
            let plain = frame.and_then(|frame| new_unit(1, frame));
            unit = match (unit, plain) {
                // What the entry states has to be possible.
                (Some(unit), Some(plain)) => {
                    let needed = u64::from(unit.samples) * u64::from(plain.bytes);
                    let stated = u64::from(unit.bytes);
                    self.shape.padded = stated != needed;
                    let fits = stated == needed || (padded && stated > needed);
                    fits.then_some(unit)
                }
                (unit, plain) => unit.or(plain),
            };
        }
        self.shape.one = match unit {
            Some(unit) => One::Unit(unit),
            None if counted_plain => One::Unknown,
            None => One::Byte,
        };
        self.audio = Some(audio);
        Ok(Some(Self::COMMON + atoms_at))
    }

    /// Lists the atoms in `children`, and what is in `QuickTime`'s `wave`.
    fn list(&mut self, children: Children<'_>, notes: &mut Notes) {
        for child in children {
            let Some(child) = notes.checked(child) else {
                break;
            };
            match child.code() {
                Code::SINF | Code::RINF => self.unwrap(&child, notes),
                Code::WAVE => {
                    for inner in child.children() {
                        let Some(inner) = notes.checked(inner) else {
                            break;
                        };
                        notes.list(&mut self.atoms, inner.atom);
                    }
                }
                _ => {}
            }
            notes.list(&mut self.atoms, child.atom);
        }
    }

    /// Finds the codec inside protection or another wrapper that `info` describes.
    fn unwrap(&mut self, info: &Field<'_>, notes: &mut Notes) {
        let mut children = info.children().filter_map(|child| notes.checked(child));
        let frma = children.find(|child| child.code() == Code::FRMA);
        // Any fault in the rest is worth noting too.
        children.for_each(drop);
        let codec = frma.and_then(|frma| frma.bytes.first_chunk().copied());
        match codec {
            Some(codec) => self.original = self.original.or(Some(Code(codec))),
            None => notes.fault(info.atom.error(ErrorKind::Missing(Code::FRMA))),
        }
    }
}

/// The leading MPEG-4 descriptor's body and the remaining sibling descriptors.
fn descriptor(bytes: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (&found, mut rest) = bytes.split_first()?;
    if found != tag {
        return None;
    }
    // Its length is in up to four bytes of 7 bits. The top bit says that more follow.
    let mut length = 0_usize;
    for _ in 0..4 {
        let (&byte, after) = rest.split_first()?;
        length = length.shl(7_u32).bitor(usize::from(byte.bitand(0x7F)));
        rest = after;
        if byte.bitand(0x80) == 0 {
            return rest.split_at_checked(length);
        }
    }
    None
}

/// Which data references are to other files, from `dref`.
pub(crate) struct References {
    /// External and verified local flags for entries the reader found.
    entries: Option<Vec<(bool, bool)>>,

    /// Entry count declared by a data reference box with zero version and flags.
    declared: usize,
}

impl References {
    /// Reads `dref`. Without one, every sample is taken to be in this file.
    pub(crate) fn read(dref: Option<&Field<'_>>, notes: &mut Notes) -> Self {
        let list = dref.and_then(|dref| notes.checked(dref.children_after(8)));
        let Some(children) = list else {
            return Self {
                entries: None,
                declared: 0,
            };
        };
        let mut entries = Vec::new();
        for child in children {
            let Some(child) = notes.checked(child) else {
                break;
            };
            // Keep the reader's external flag independent of strict passthrough validation.
            let flags = child.bytes.get(3).ok_or(child.bad());
            let flags = notes.checked(flags).copied().unwrap_or(1);
            let local = match &child.code().0 {
                b"url " => child.bytes == [0, 0, 0, 1],
                b"alis" => child.bytes.starts_with(&[0, 0, 0, 1]),
                _ => false,
            };
            notes.list(&mut entries, (flags % 2 == 0, local));
        }
        let declared = dref
            .filter(|field| field.bytes.starts_with(&[0; 4]))
            .and_then(|field| field.bytes.get(4..8)?.first_chunk())
            .map_or(0, |count| u32::from_be_bytes(*count) as usize);
        Self {
            entries: Some(entries),
            declared,
        }
    }

    /// Whether the referenced entry is external or verified local in the declared table.
    fn resolve(&self, field: &Field<'_>) -> Result<(bool, bool), Error> {
        let Some(entries) = &self.entries else {
            return Ok((false, false));
        };
        let index = field.after(6)?.bytes.first_chunk().ok_or(field.bad())?;
        let index = usize::from(u16::from_be_bytes(*index));
        let found = index.checked_sub(1).and_then(|index| entries.get(index));
        found
            .map(|&(external, local)| (external, local && index <= self.declared))
            .ok_or(field.bad())
    }
}
