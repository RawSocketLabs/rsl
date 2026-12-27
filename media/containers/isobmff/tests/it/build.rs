//! Writes atoms.

use media_isobmff::Code;

pub(crate) type Bytes = Vec<u8>;

/// Joins parts into one run of bytes.
macro_rules! bytes {
    ($($part:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut all: Vec<u8> = Vec::new();
        $(all.extend_from_slice($part.as_ref());)*
        all
    }};
}
pub(crate) use bytes;

pub(crate) fn code(text: &str) -> Code {
    Code(text.as_bytes().try_into().expect("four characters"))
}

pub(crate) fn atom(code: Code, body: impl AsRef<[u8]>) -> Bytes {
    let size = u32::try_from(8 + body.as_ref().len()).expect("small");
    sized(code, size, body)
}

/// An atom that claims to be `size` bytes long, its size and code included.
pub(crate) fn sized(code: Code, size: u32, body: impl AsRef<[u8]>) -> Bytes {
    bytes![size.to_be_bytes(), code.0, body]
}

/// An atom that gives its size in 64 bits.
pub(crate) fn long(code: Code, size: u64, body: impl AsRef<[u8]>) -> Bytes {
    bytes![1u32.to_be_bytes(), code.0, size.to_be_bytes(), body]
}

/// Numbers of 32 bits each.
pub(crate) fn words(words: &[u32]) -> Bytes {
    words.iter().flat_map(|word| word.to_be_bytes()).collect()
}

/// An atom that holds numbers and nothing else.
pub(crate) fn numbers(code: Code, list: &[u32]) -> Bytes {
    atom(code, words(list))
}

/// A table that claims to have `count` rows.
pub(crate) fn claimed<const N: usize>(code: Code, count: u32, rows: &[[u32; N]]) -> Bytes {
    atom(code, bytes![words(&[0, count]), words(rows.as_flattened())])
}

pub(crate) fn table<const N: usize>(code: Code, rows: &[[u32; N]]) -> Bytes {
    claimed(code, u32::try_from(rows.len()).expect("few"), rows)
}

/// `stsz` with a size for each sample.
pub(crate) fn sizes(sizes: &[u32]) -> Bytes {
    let count = u32::try_from(sizes.len()).expect("few");
    atom(Code::STSZ, bytes![words(&[0, 0, count]), words(sizes)])
}

/// `stsz` with one size for `count` samples.
pub(crate) fn alike(size: u32, count: u32) -> Bytes {
    numbers(Code::STSZ, &[0, size, count])
}

pub(crate) const MATRIX: [u32; 9] = [0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000];

pub(crate) fn ftyp() -> Bytes {
    atom(Code::FTYP, b"isom\0\0\x02\0isommp41")
}

/// `mvhd` for a movie of 5 seconds, in milliseconds.
pub(crate) fn mvhd() -> Bytes {
    let start = words(&[0, 0, 0, 1000, 5000]);
    atom(
        Code::MVHD,
        bytes![start, [0; 16], words(&MATRIX), [0; 24], words(&[9])],
    )
}

/// A picture entry: 640 by 360 pixels, and `atoms`.
pub(crate) fn picture(codec: Code, atoms: impl AsRef<[u8]>) -> Bytes {
    let size = [640u16.to_be_bytes(), 360u16.to_be_bytes()].concat();
    atom(codec, bytes![[0; 6], [0, 1], [0; 16], size, [0; 50], atoms])
}

/// A sound entry of the oldest layout, at 48 kHz.
pub(crate) fn sound(codec: Code, channels: u16, bits: u16, atoms: impl AsRef<[u8]>) -> Bytes {
    longer_sound(codec, 0, [channels, bits], 0, atoms)
}

/// A sound entry of layout `version`, whose further fields are part of `rest`.
pub(crate) fn longer_sound(
    codec: Code,
    version: u16,
    [channels, bits]: [u16; 2],
    compression: i16,
    rest: impl AsRef<[u8]>,
) -> Bytes {
    let start = bytes![[0; 6], [0, 1], version.to_be_bytes(), [0; 6]];
    let sizes = bytes![channels.to_be_bytes(), bits.to_be_bytes()];
    let end = bytes![
        compression.to_be_bytes(),
        [0; 2],
        words(&[48_000 << 16]),
        rest
    ];
    atom(codec, bytes![start, sizes, end])
}

pub(crate) fn hdlr(component: [u8; 4], kind: Code, name: impl AsRef<[u8]>) -> Bytes {
    atom(Code::HDLR, bytes![[0; 4], component, kind.0, [0; 12], name])
}

/// What goes into a `trak`. The default is a sound video track with ID 7 and a clock of 600 ticks a
/// second, that describes no samples.
#[derive(Clone)]
pub(crate) struct Trak {
    pub(crate) tkhd: Bytes,
    pub(crate) edts: Bytes,
    pub(crate) mdhd: Bytes,
    pub(crate) hdlr: Bytes,
    pub(crate) dref: Bytes,
    pub(crate) stsd: Bytes,

    /// Everything in `stbl` after `stsd`.
    pub(crate) tables: Bytes,
}

impl Default for Trak {
    fn default() -> Self {
        Self {
            tkhd: Self::tkhd(7),
            edts: Bytes::new(),
            mdhd: Self::mdhd(600),
            hdlr: hdlr([0; 4], Code::VIDE, "Video\0"),
            dref: Self::dref(&[1]),
            stsd: Self::stsd(picture(code("avc1"), "")),
            tables: sizes(&[]),
        }
    }
}

impl Trak {
    /// With the sound entry `entry`.
    pub(crate) fn sound(entry: impl AsRef<[u8]>) -> Self {
        Self {
            hdlr: hdlr([0; 4], Code::SOUN, "Sound\0"),
            stsd: Self::stsd(entry),
            ..Self::default()
        }
    }

    pub(crate) fn with_tables(self, tables: impl AsRef<[u8]>) -> Self {
        Self {
            tables: tables.as_ref().to_vec(),
            ..self
        }
    }

    pub(crate) fn tkhd(id: u32) -> Bytes {
        let start = words(&[1, 0, 0, id, 0, 5000]);
        let size = words(&[640 << 16, (360 << 16) + 0x8000]);
        atom(Code::TKHD, bytes![start, [0; 16], words(&MATRIX), size])
    }

    pub(crate) fn mdhd(rate: u32) -> Bytes {
        Self::language(rate, 0x55C4)
    }

    /// `mdhd` with this packed language.
    pub(crate) fn language(rate: u32, language: u16) -> Bytes {
        let start = words(&[0, 0, 0, rate, 3000]);
        atom(Code::MDHD, bytes![start, language.to_be_bytes(), [0; 2]])
    }

    /// `dref` with an entry for each of `flags`.
    pub(crate) fn dref(flags: &[u32]) -> Bytes {
        let entries: Vec<_> = flags
            .iter()
            .map(|&flags| numbers(code("url "), &[flags]))
            .collect();
        let count = u32::try_from(flags.len()).expect("few");
        atom(Code::DREF, bytes![words(&[0, count]), entries.concat()])
    }

    /// `stsd` around entries.
    pub(crate) fn stsd(entries: impl AsRef<[u8]>) -> Bytes {
        let mut rest = entries.as_ref();
        let mut count = 0;
        while let Some(size) = rest.first_chunk::<4>() {
            rest = &rest[u32::from_be_bytes(*size) as usize..];
            count += 1;
        }
        atom(Code::STSD, bytes![words(&[0, count]), entries])
    }

    pub(crate) fn bytes(&self) -> Bytes {
        let stbl = atom(Code::STBL, bytes![self.stsd, self.tables]);
        let minf = atom(Code::MINF, bytes![atom(Code::DINF, &self.dref), stbl]);
        let mdia = atom(Code::MDIA, bytes![self.mdhd, self.hdlr, minf]);
        atom(Code::TRAK, bytes![self.tkhd, self.edts, mdia])
    }
}

/// Four samples in two chunks, at bytes 1000 and 2000. They last 10, 10, 20 and 20 ticks and are 1 to
/// 4 bytes long.
pub(crate) fn four() -> Bytes {
    bytes![
        table(Code::STTS, &[[2, 10], [2, 20]]),
        table(Code::STSC, &[[1, 2, 1]]),
        sizes(&[1, 2, 3, 4]),
        table(Code::STCO, &[[1000], [2000]]),
    ]
}

/// `moov` with these after `mvhd`.
pub(crate) fn moov(children: impl AsRef<[u8]>) -> Bytes {
    atom(Code::MOOV, bytes![mvhd(), children])
}

/// `ftyp`, and `moov` with these after `mvhd`.
pub(crate) fn file(children: impl AsRef<[u8]>) -> Bytes {
    bytes![ftyp(), moov(children)]
}

/// A file with one track.
pub(crate) fn single(trak: &Trak) -> Bytes {
    file(trak.bytes())
}

/// `trex` for track 7: entry 1, 10 ticks and 5 bytes a sample, none of them a place to start.
pub(crate) fn trex() -> Bytes {
    numbers(Code::TREX, &[0, 7, 1, 10, 5, 0x1_0000])
}

/// A file whose video track 7 is all in `fragments`.
pub(crate) fn fragmented(fragments: impl AsRef<[u8]>) -> Bytes {
    let trak = Trak::default().bytes();
    let head = file(bytes![trak, atom(Code::MVEX, trex())]);
    bytes![head, fragments]
}

pub(crate) fn moof(trafs: impl AsRef<[u8]>) -> Bytes {
    atom(Code::MOOF, trafs)
}

pub(crate) fn traf(children: impl AsRef<[u8]>) -> Bytes {
    atom(Code::TRAF, children)
}
