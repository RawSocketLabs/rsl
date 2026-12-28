//! Sample entries.

use media_isobmff::{Code, Entry, ErrorKind};
use media_types::Packing;

use crate::build::*;
use crate::read::{Pick, Read};

/// The entries of a track, and what was wrong with them.
fn read(trak: &Trak) -> (Vec<Entry>, Vec<ErrorKind>) {
    let events = Read::all(&single(trak));
    (events.track().entries.clone(), events.fault_kinds())
}

/// The same for one entry of a video track.
fn video(entry: Bytes) -> (Entry, Vec<ErrorKind>) {
    let (mut entries, faults) = read(&Trak {
        stsd: Trak::stsd(entry),
        ..Trak::default()
    });
    assert_eq!(entries.len(), 1);
    (entries.remove(0), faults)
}

/// The same for one entry of an audio track.
fn audio(entry: Bytes) -> (Entry, Vec<ErrorKind>) {
    let (mut entries, faults) = read(&Trak::sound(entry));
    assert_eq!(entries.len(), 1);
    (entries.remove(0), faults)
}

#[test]
fn video_size_and_setup() {
    let atoms = bytes![atom(Code::AVCC, "setup"), atom(code("pasp"), [0; 8])];
    let stored = picture(code("avc1"), atoms);
    let (entry, faults) = video(stored.clone());
    let size = entry.video.map(|video| (video.width, video.height));
    assert_eq!((entry.codec, size), (code("avc1"), Some((640, 360))));
    assert_eq!((entry.audio, entry.original), (None, None));
    assert_eq!(entry.get(Code::AVCC), Some(&b"setup"[..]));
    assert_eq!(entry.get(Code::HVCC), None);
    assert_eq!(entry.bytes, stored[8..]);
    assert_eq!((entry.packing, faults), (Packing::Whole, vec![]));
}

/// `QuickTime` ends the list with four zero bytes.
#[test]
fn zeros_after_the_last_atom() {
    let atoms = bytes![atom(Code::AVCC, "setup"), [0; 4]];
    let (entry, faults) = video(picture(code("avc1"), atoms));
    assert_eq!((entry.atoms.len(), faults), (1, vec![]));
}

#[test]
fn the_oldest_sound_layout() {
    let esds = atom(Code::ESDS, "setup");
    let (entry, faults) = audio(sound(code("mp4a"), 2, 16, esds));
    let audio = entry.audio.unwrap();
    assert_eq!(
        (audio.rate, audio.channels, audio.bit_depth),
        (48_000.0, 2, 16)
    );
    assert_eq!(entry.get(Code::ESDS), Some(&b"setup"[..]));
    assert_eq!((entry.video, faults), (None, vec![]));
}

/// ISO/IEC 14496-1 descriptors: an `ES_Descriptor` (tag 3) that holds a `DecoderConfigDescriptor` (tag 4),
/// with every optional field in between and lengths in one byte and in four.
#[test]
fn the_codec_that_esds_names() {
    let named = |esds: &[u8]| {
        let (entry, _) = audio(sound(code("mp4a"), 2, 16, atom(Code::ESDS, esds)));
        entry.object_type()
    };
    let plain = bytes![[0; 4], [3, 6], [0, 1, 0], [4, 1, 0x40]];
    let full = |decoder: [u8; 3]| {
        let head = bytes![[0; 4], [3, 0x80, 0x80, 0x80, 14], [0, 1, 0xE0]];
        bytes![head, [0, 9], b"\x03url", [0, 8], decoder]
    };
    assert_eq!(named(&plain), Some(0x40));
    assert_eq!(named(&full([4, 1, 0x6B])), Some(0x6B));
    assert_eq!(
        named(&full([4, 2, 0x6B])),
        None,
        "longer than what holds it"
    );
    for cut in 0..plain.len() {
        assert_eq!(named(&plain[..cut]), None, "cut at {cut}");
    }
    assert_eq!(named(&bytes![[0; 4], [5, 1, 0x40]]), None);
}

/// It is within the same descriptor as the number of the codec, after 13 bytes.
#[test]
fn what_esds_has_for_the_decoder() {
    let setup = |esds: &[u8]| {
        let (entry, _) = audio(sound(code("mp4a"), 2, 16, atom(Code::ESDS, esds)));
        entry.decoder_setup().map(<[u8]>::to_vec)
    };
    let full = |decoder: &[u8]| {
        let size = u8::try_from(decoder.len()).expect("small");
        let decoder = bytes![[4, size], decoder];
        let size = u8::try_from(decoder.len() + 3).expect("small");
        bytes![[0; 4], [3, size], [0, 1, 0], decoder]
    };
    let aac = full(&bytes![[0x40], [0; 12], [5, 2, 0x12, 0x10], [6, 1, 2]]);
    assert_eq!(setup(&aac), Some(vec![0x12, 0x10]));
    assert_eq!(
        setup(&full(&bytes![[0x6B], [0; 12]])),
        None,
        "it needs none"
    );
    assert_eq!(setup(&full(&[0x40])), None, "the rest is missing");
    let long = full(&bytes![[0x40], [0; 12], [5, 3, 0x12, 0x10]]);
    assert_eq!(setup(&long), None, "longer than what holds it");
}

/// Its atoms start later, and `wave` holds the ones that matter.
#[test]
fn quicktime_sound_layout_1() {
    let wave = bytes![
        atom(Code::FRMA, "mp4a"),
        atom(Code::ESDS, "setup"),
        numbers(Code([0; 4]), &[])
    ];
    let more = bytes![words(&[1024, 0, 0, 2]), atom(Code::WAVE, wave)];
    let stored = longer_sound(code("mp4a"), 1, [2, 16], -2, more);
    let (entry, faults) = audio(stored);
    assert_eq!(faults, []);
    assert_eq!(entry.get(Code::ESDS), Some(&b"setup"[..]));
    let codes: Vec<_> = entry
        .atoms
        .iter()
        .map(|atom| (atom.code, atom.parent))
        .collect();
    let inside = Some(Code::WAVE);
    assert_eq!(
        codes,
        [
            (Code::FRMA, inside),
            (Code::ESDS, inside),
            (Code([0; 4]), inside),
            (Code::WAVE, Some(code("mp4a"))),
        ]
    );
}

#[test]
fn quicktime_sound_layout_2() {
    let entry = |atoms_at: u32| {
        let more = bytes![
            words(&[atoms_at]),
            96_000f64.to_be_bytes(),
            words(&[6, 0x7F00_0000, 24, 0, 18, 1]),
            atom(code("chan"), "abc"),
        ];
        longer_sound(code("lpcm"), 2, [3, 16], -2, more)
    };
    let (read, faults) = audio(entry(72));
    let audio_facts = read.audio.unwrap();
    assert_eq!(faults, []);
    assert_eq!(
        (
            audio_facts.rate,
            audio_facts.channels,
            audio_facts.bit_depth
        ),
        (96_000.0, 6, 24)
    );
    assert_eq!(read.get(code("chan")), Some(&b"abc"[..]));
    // Atoms that would start inside the layout, or after the entry.
    for bad in [0, 71, 84, u32::MAX] {
        let (read, faults) = audio(entry(bad));
        assert_eq!(faults, [ErrorKind::BadValue(code("lpcm"))], "{bad}");
        assert_eq!(read.atoms, []);
    }
}

/// Text and arithmetic would carry them on.
#[test]
fn a_sample_rate_has_to_be_one() {
    for (rate, good) in [
        (0.0, true),
        (384_000.0, true),
        (-1.0, false),
        (1e300, false),
        (f64::INFINITY, false),
        (f64::NAN, false),
    ] {
        let more = bytes![
            words(&[72]),
            rate.to_be_bytes(),
            words(&[6, 0x7F00_0000, 24, 0, 18, 1]),
        ];
        let (entry, faults) = audio(longer_sound(code("lpcm"), 2, [3, 16], -2, more));
        let expected = [ErrorKind::BadValue(code("lpcm"))];
        assert_eq!(faults, &expected[usize::from(good)..], "{rate}");
        let read = entry
            .audio
            .is_some_and(|audio| audio.rate.total_cmp(&rate).is_eq());
        assert_eq!(read, good, "{rate}");
    }
}

/// The entries of 24 and 32 bits are as ffmpeg writes them, with 16 in the usual place.
#[test]
fn bits_of_uncompressed_sound() {
    let bits = |codec: &str, stated: u16, atoms: &[u8]| {
        audio(sound(code(codec), 2, stated, atoms)).0.value_bits()
    };
    assert_eq!(bits("sowt", 16, b""), Some(16));
    assert_eq!(bits("twos", 8, b""), Some(8));
    assert_eq!(bits("twos", 0, b""), None);
    assert_eq!(bits("in24", 16, b""), Some(24));
    assert_eq!(bits("fl64", 16, b""), Some(64));
    let config = atom(code("pcmC"), [0, 0, 0, 0, 1, 24]);
    assert_eq!(bits("ipcm", 16, &config), Some(24));
    assert_eq!(bits("fpcm", 16, &atom(code("pcmC"), [0, 0, 0, 0, 1])), None);
    assert_eq!(bits("ipcm", 16, b""), None);
    assert_eq!(bits("mp4a", 16, b""), None);
    // Encrypted, and named inside.
    let inside = atom(code("sinf"), atom(Code::FRMA, "in24"));
    assert_eq!(bits("enca", 16, &inside), Some(24));
}

/// MP4 uses `stsd` version 1 for a layout that `QuickTime` has nothing to do with.
#[test]
fn mp4_sound_layout_1() {
    let mut trak = Trak::sound(longer_sound(
        code("mp4a"),
        1,
        [2, 16],
        0,
        atom(Code::ESDS, "setup"),
    ));
    trak.stsd[8] = 1;
    let (entries, faults) = read(&trak);
    assert_eq!(entries[0].get(Code::ESDS), Some(&b"setup"[..]));
    assert_eq!(faults, []);
}

fn protected(kind: Code, info: Code) -> Bytes {
    let inside = bytes![atom(Code::FRMA, "avc1"), atom(code("schm"), [0; 12])];
    picture(kind, atom(info, inside))
}

#[test]
fn protected_and_restricted_video() {
    let facts = |entry: Bytes| {
        let (entry, faults) = video(entry);
        assert_eq!(faults, []);
        (entry.original, entry.packing)
    };
    let inner = Some(code("avc1"));
    assert_eq!(
        facts(protected(Code::ENCV, Code::SINF)),
        (inner, Packing::Encrypted)
    );
    // Some files keep the codec's own code.
    assert_eq!(
        facts(protected(code("avc1"), Code::SINF)),
        (inner, Packing::Encrypted)
    );
    assert_eq!(facts(picture(Code::ENCV, "")), (None, Packing::Encrypted));
    assert_eq!(
        facts(protected(Code::RESV, Code::RINF)),
        (inner, Packing::Whole)
    );
    let (entry, faults) = video(picture(Code::ENCV, atom(Code::SINF, "")));
    assert_eq!(entry.original, None);
    assert_eq!(faults, [ErrorKind::Missing(Code::FRMA)]);
    let broken = sized(Code::FRMA, 99, "avc1");
    let (_, faults) = video(picture(Code::ENCV, atom(Code::SINF, broken)));
    let overrun = ErrorKind::Overrun(Code::FRMA);
    assert_eq!(faults, [overrun, ErrorKind::Missing(Code::FRMA)]);
}

/// Streams often start in the clear and are encrypted from then on.
#[test]
fn a_track_whose_entries_differ_in_packing() {
    let packing = |entries: Bytes| {
        let stsd = Trak::stsd(entries);
        let events = Read::all(&single(&Trak {
            stsd,
            ..Trak::default()
        }));
        events.track().timing.packing.clone()
    };
    let clear = || picture(code("avc1"), "");
    let locked = || protected(Code::ENCV, Code::SINF);
    assert_eq!(packing(bytes![clear(), clear()]), Packing::Whole);
    assert_eq!(packing(bytes![locked(), locked()]), Packing::Encrypted);
    assert_eq!(packing(bytes![clear(), locked()]), Packing::Unknown);
    assert_eq!(packing(Bytes::new()), Packing::Unknown);
}

/// A lost entry would shift the numbers of those after it.
#[test]
fn a_wrong_count_of_entries() {
    let mut trak = Trak::default();
    trak.stsd[15] = 2;
    let (entries, faults) = read(&trak);
    assert_eq!(entries.len(), 1);
    assert_eq!(faults, [ErrorKind::BadValue(Code::STSD)]);
}

#[test]
fn a_damaged_entry_is_kept() {
    // The layout is cut short.
    let (entry, faults) = video(atom(code("avc1"), bytes![[0; 6], [0, 1], [0; 20]]));
    assert_eq!((entry.codec, entry.video), (code("avc1"), None));
    assert_eq!(faults, [ErrorKind::BadValue(code("avc1"))]);
    // It names a data reference that is not there.
    let mut stored = picture(code("avc1"), "");
    stored[15] = 2;
    let (entry, faults) = video(stored);
    assert!(entry.video.is_some() && !entry.external);
    assert_eq!(faults, [ErrorKind::BadValue(code("avc1"))]);
    // An atom inside runs on.
    let atoms = bytes![atom(Code::AVCC, "setup"), sized(code("pasp"), 99, "")];
    let (entry, faults) = video(picture(code("avc1"), atoms));
    assert_eq!(entry.get(Code::AVCC), Some(&b"setup"[..]));
    assert_eq!(faults, [ErrorKind::Overrun(code("pasp"))]);
}

/// Nothing is known of how these start, so their atoms are not looked for.
#[test]
fn entries_of_other_kinds() {
    let entry = atom(code("tx3g"), bytes![[0; 6], [0, 1], [9; 30]]);
    let trak = Trak {
        hdlr: hdlr([0; 4], Code::SBTL, "\0"),
        stsd: Trak::stsd(entry),
        ..Trak::default()
    };
    let (entries, faults) = read(&trak);
    let entry = &entries[0];
    assert_eq!((entry.video, entry.audio), (None, None));
    assert_eq!((entry.atoms.len(), entry.bytes.len()), (0, 38));
    assert_eq!(faults, []);
}

#[test]
fn codes_that_are_not_text() {
    assert_eq!(Code(*b"avc1").to_string(), "avc1");
    assert_eq!(Code(*b"\xA9nam").to_string(), "\\xa9nam");
    assert_eq!(format!("{:?}", Code::MOOV), "Code(moov)");
}
