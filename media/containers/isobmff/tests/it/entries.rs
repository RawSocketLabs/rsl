//! Sample entries.

use media_isobmff::{Code, Entry, ErrorKind};
use media_types::{Packing, Pcm, Values};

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

/// Byte orders and signs are those of files that ffmpeg makes, which it reads the same way.
#[test]
fn how_values_of_uncompressed_sound_are_stored() {
    let pcm =
        |codec: Code, stated: u16, atoms: &[u8]| audio(sound(codec, 2, stated, atoms)).0.pcm();
    let signed = |bits, big_endian| Pcm::new(Values::Signed, bits, big_endian);
    let float = |bits, big_endian| Pcm::new(Values::Float, bits, big_endian);
    let unsigned = Pcm::new(Values::Unsigned, 8, false);
    let plain = |codec: &str, stated| pcm(code(codec), stated, b"");
    assert_eq!(plain("raw ", 8), unsigned);
    assert_eq!(plain("raw ", 16), None);
    assert_eq!(plain("twos", 8), signed(8, false));
    assert_eq!(plain("twos", 16), signed(16, true));
    assert_eq!(plain("sowt", 8), signed(8, false));
    assert_eq!(plain("sowt", 16), signed(16, false));
    assert_eq!(plain("twos", 12), None);
    for unnamed in [code("NONE"), Code([0; 4])] {
        assert_eq!(pcm(unnamed, 8, b""), unsigned);
        assert_eq!(pcm(unnamed, 16, b""), signed(16, true));
    }
    for other in ["mp4a", "ulaw", "alaw", "ima4"] {
        assert_eq!(plain(other, 16), None, "{other}");
    }

    // The highest byte is first unless `enda` says otherwise.
    let enda = |order: [u8; 2]| atom(code("enda"), order);
    for (codec, expected) in [
        ("in24", signed as fn(_, _) -> _),
        ("in32", signed),
        ("fl32", float),
        ("fl64", float),
    ] {
        let bits = if codec == "in24" {
            24
        } else if codec == "fl64" {
            64
        } else {
            32
        };
        assert_eq!(plain(codec, 16), expected(bits, true), "{codec}");
        for (order, big_endian) in [([0, 0], true), ([0, 1], false)] {
            let pcm = pcm(code(codec), 16, &enda(order));
            assert_eq!(pcm, expected(bits, big_endian), "{codec}");
        }
        assert_eq!(pcm(code(codec), 16, &enda([1, 0])), None);
        assert_eq!(pcm(code(codec), 16, &atom(code("enda"), [1])), None);
    }

    // In MP4 `pcmC` says it, and has to be there.
    let config = |flags, bits| atom(code("pcmC"), [0, 0, 0, 0, flags, bits]);
    assert_eq!(pcm(code("ipcm"), 16, &config(1, 24)), signed(24, false));
    assert_eq!(pcm(code("ipcm"), 16, &config(0, 24)), signed(24, true));
    assert_eq!(pcm(code("fpcm"), 16, &config(1, 32)), float(32, false));
    assert_eq!(pcm(code("fpcm"), 16, &config(0, 64)), float(64, true));
    assert_eq!(pcm(code("fpcm"), 16, &config(0, 16)), None);
    assert_eq!(pcm(code("ipcm"), 16, &config(1, 8)), None);
    assert_eq!(pcm(code("ipcm"), 16, &config(1, 64)), None);
    let newer = atom(code("pcmC"), [1, 0, 0, 0, 1, 24]);
    assert_eq!(pcm(code("ipcm"), 16, &newer), None);
    assert_eq!(plain("ipcm", 16), None);
}

/// Such as 24 bits in 32, of which nothing says where in those they are.
#[test]
fn values_with_other_room_than_they_need_are_not_known() {
    // Samples in a packet, and bytes of a packet, a frame and a value.
    let stated = |bytes_per_frame| {
        let more = words(&[1, bytes_per_frame / 2, bytes_per_frame, 2]);
        audio(longer_sound(code("in24"), 1, [2, 16], 0, more))
            .0
            .pcm()
    };
    assert_eq!(stated(6), Pcm::new(Values::Signed, 24, true));
    assert_eq!(stated(8), None);
    assert_eq!(stated(4), None);
}

/// The first three flags are those of files that ffmpeg makes.
#[test]
fn how_values_of_lpcm_are_stored() {
    let lpcm = |flags: u32, bits: u32, bytes: u32| {
        let more = bytes![
            words(&[72]),
            96_000f64.to_be_bytes(),
            words(&[2, 0x7F00_0000, bits, flags, bytes, 1]),
        ];
        let (entry, faults) = audio(longer_sound(code("lpcm"), 2, [3, 16], -2, more));
        assert_eq!(faults, []);
        entry.pcm()
    };
    let is = |values, bits, big_endian| Pcm::new(values, bits, big_endian);
    assert_eq!(lpcm(0x0C, 24, 6), is(Values::Signed, 24, false));
    assert_eq!(lpcm(0x09, 32, 8), is(Values::Float, 32, false));
    assert_eq!(lpcm(0x0E, 16, 4), is(Values::Signed, 16, true));
    assert_eq!(lpcm(0x08, 8, 2), is(Values::Unsigned, 8, false));
    assert_eq!(lpcm(0x0B, 64, 16), is(Values::Float, 64, true));

    // One channel after the other, numbers with a fraction, and values with room around them.
    assert_eq!(lpcm(0x2C, 24, 6), None);
    assert_eq!(lpcm(0x8C, 24, 6), None);
    assert_eq!(lpcm(0x100C, 24, 6), None);
    assert_eq!(lpcm(0x04, 24, 8), None);
    assert_eq!(lpcm(0x0C, 20, 6), None);

    // The older layouts have no flags.
    assert_eq!(audio(sound(code("lpcm"), 2, 16, b"")).0.pcm(), None);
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

#[test]
fn a_single_unambiguous_audio_setup_for_delivery() {
    let desc = |tag: u8, body: &[u8]| {
        let size = u8::try_from(body.len()).unwrap();
        bytes![[tag, 0x80, 0x80, 0x80, size], body]
    };
    let config = desc(5, &[0x12, 0x10]);
    let decoder = |kind, data: &[u8]| desc(4, &bytes![[0x40, kind], [0; 11], data]);
    let audio_decoder = decoder(0x15, &config);
    let stream = |body: &[u8]| desc(3, &bytes![[0, 1, 0], body]);
    let es = stream(&audio_decoder);
    let sl = desc(6, &[2]);
    let full = |data: &[u8]| bytes![[0; 4], data];
    let read = |body: &[u8]| {
        let (entry, _) = audio(sound(code("mp4a"), 2, 16, atom(Code::ESDS, body)));
        entry.audio_specific_config().map(<[u8]>::to_vec)
    };
    let valid = full(&stream(&bytes![&audio_decoder, &sl]));
    assert_eq!(read(&valid), Some(vec![0x12, 0x10]));
    assert_eq!(read(&full(&es)), Some(vec![0x12, 0x10]));
    for cut in 0..valid.len() {
        assert_eq!(read(&valid[..cut]), None);
    }
    for other in [
        stream(&decoder(0x11, &config)),
        stream(&decoder(0x15, &[])),
        stream(&decoder(0x15, &[5, 0])),
        stream(&decoder(0x15, &bytes![&config, [5, 2, 0x11, 0x88]])),
        stream(&decoder(0x15, &[5, 0x80, 0x80, 0x80, 0x82, 1, 2])),
        stream(&bytes![&audio_decoder, &audio_decoder]),
        stream(&bytes![&audio_decoder, &sl, &sl]),
        stream(&bytes![&audio_decoder, [6, 1, 0]]),
        bytes![&es, &es],
        desc(3, &bytes![[0, 1, 0x40, 0], &audio_decoder]),
    ] {
        assert_eq!(read(&full(&other)), None);
    }
    let atom = atom(Code::ESDS, &valid);
    let (entry, _) = audio(sound(code("mp4a"), 2, 16, bytes![&atom, &atom]));
    assert_eq!(entry.audio_specific_config(), None);
    assert_eq!(entry.decoder_setup(), Some(&[0x12, 0x10][..]));
}
