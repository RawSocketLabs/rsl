//! What browsers and playlists call a codec. The values are the examples of the specifications, or those that
//! ffmpeg gives for the same file, unless a test says otherwise.

use media::Source;
use proptest::collection;
use proptest::prelude::*;

use crate::clip::{Clip, atom, element, matroska};
use crate::codings::{self, esds};
use crate::movie::{Movie, Strip};
use crate::to_mp4;

/// Main profile, level 3.1, as in annex E of ISO/IEC 14496-15.
const HEVC: [u8; 13] = [1, 1, 0x60, 0, 0, 0, 0xB0, 0, 0, 0, 0, 0, 93];

fn string(source: &Source) -> Option<&str> {
    source.tracks()[0].setups[0].codec_string.as_deref()
}

/// What the string for `strip` is in an MP4 file.
fn in_mp4(strip: Strip) -> Option<String> {
    let source = Movie::new(1000, [strip]).clip().open().expect("it opens");
    string(&source).map(Into::into)
}

fn picture(name: [u8; 4], setup: [u8; 4], body: &[u8]) -> Option<String> {
    in_mp4(codings::video(name, &atom(setup, body)))
}

fn sound(name: [u8; 4], atoms: &[u8]) -> Option<String> {
    in_mp4(codings::sound(name, atoms, [0; 4]))
}

/// What it is for a track of a Matroska file.
fn in_matroska(entry: Vec<u8>) -> Option<String> {
    let source = matroska(&[entry]).open().expect("it opens");
    string(&source).map(Into::into)
}

/// `colr` with the numbers for primaries, transfer and matrix, and the byte with the range.
fn colr([primaries, transfer, matrix]: [u8; 3], range: u8) -> Vec<u8> {
    let numbers = [0, primaries, 0, transfer, 0, matrix, range];
    atom(*b"colr", &[&b"nclx"[..], &numbers].concat())
}

/// The bytes of zeros and ones, with zeros at the end. Anything else is there to be read by people.
fn bits(text: &str) -> Vec<u8> {
    let digits: Vec<_> = text.bytes().filter(|byte| b"01".contains(byte)).collect();
    let byte = |digits: &[u8]| {
        let bits = digits.iter().chain(&[b'0'; 8]).take(8);
        bits.fold(0, |byte, digit| byte << 1 | (digit - b'0'))
    };
    digits.chunks(8).map(byte).collect()
}

/// `av1C` with a header that gives colors. Its own bytes say main profile, level 3.0, 10 bits, and color samples
/// where the first of brightness is.
fn av1(header: &str) -> Vec<u8> {
    let header = bits(header);
    let size = u8::try_from(header.len()).expect("small");
    // Something else comes before it.
    [
        &[0x81, 0x04, 0x4E, 0, 0x2A, 1, 0xFF, 0x0A, size],
        &header[..],
    ]
    .concat()
}

#[test]
fn real_files() {
    for (name, expected) in [
        ("talk.mp4", ["avc1.640015", "mp4a.40.2"]),
        ("talk.mkv", ["avc1.640015", "mp4a.40.2"]),
    ] {
        let source = media::open(Clip::path(name)).expect("it opens");
        let strings = source.tracks().iter();
        let strings: Vec<_> = strings
            .map(|track| track.setups[0].codec_string.as_deref())
            .collect();
        assert_eq!(strings, expected.map(Some), "{name}");
    }
}

/// RFC 6381 section 3.6, with the header of the setup around the three bytes.
#[test]
fn h264_has_three_bytes() {
    let setup = [1, 0x64, 0, 0x28, 0xFF, 0xE0, 0];
    for name in [*b"avc1", *b"avc3"] {
        let expected = format!("{}.640028", name.escape_ascii());
        assert_eq!(picture(name, *b"avcC", &setup), Some(expected));
    }
    let entry = to_mp4::video_as("V_MPEG4/ISO/AVC", &setup, &[], &[]);
    assert_eq!(in_matroska(entry).as_deref(), Some("avc1.640028"));
}

#[test]
fn h265_has_its_flags_turned_around() {
    let of = |setup: &[u8]| picture(*b"hvc1", *b"hvcC", &[setup, &[0; 10]].concat());
    assert_eq!(of(&HEVC).as_deref(), Some("hvc1.1.6.L93.B0"));

    // High tier, 10 bits, and constraints with a zero between them.
    let mut setup = HEVC;
    setup[1] = 0x22;
    setup[2] = 0x20;
    setup[8] = 0x08;
    setup[12] = 153;
    assert_eq!(of(&setup).as_deref(), Some("hvc1.2.4.H153.B0.0.8"));

    // The third space of profiles, all flags that there are, and no constraints.
    let setup = [1, 0xC4, 0x80, 0, 0, 1, 0, 0, 0, 0, 0, 0, 30];
    assert_eq!(of(&setup).as_deref(), Some("hvc1.C4.80000001.L30"));

    let setup = [&HEVC[..], &[0; 10]].concat();
    let entry = to_mp4::video_as("V_MPEGH/ISO/HEVC", &setup, &[], &[]);
    assert_eq!(in_matroska(entry).as_deref(), Some("hvc1.1.6.L93.B0"));
}

/// The arrays are needed to decode, but a track can already be named
/// from the fixed prefix, even if its parameter sets are damaged.
#[test]
fn h265_can_be_named_before_the_first_array_arrives() {
    let mut prefix = [&HEVC[..], &[0; 10]].concat();
    prefix[22] = 1;
    for name in [*b"hvc1", *b"hev1"] {
        let expected = format!("{}.1.6.L93.B0", name.escape_ascii());
        assert_eq!(picture(name, *b"hvcC", &prefix), Some(expected));
    }
    let entry = to_mp4::video_as("V_MPEGH/ISO/HEVC", &prefix, &[], &[]);
    assert_eq!(in_matroska(entry).as_deref(), Some("hvc1.1.6.L93.B0"));
}

/// Both of these are in the binding of AV1 to MP4.
#[test]
fn av1_has_colors_if_they_are_unusual() {
    let plain = [0x81, 0x01, 0x0C, 0];
    let of = |setup: &[u8]| picture(*b"av01", *b"av1C", setup);
    assert_eq!(of(&plain).as_deref(), Some("av01.0.01M.08"));

    let setup = atom(*b"av1C", &[0x81, 0x04, 0x4E, 0]);
    let strip = codings::video(*b"av01", &[setup, colr([9, 16, 9], 0)].concat());
    let expected = "av01.0.04M.10.0.112.09.16.09.0";
    assert_eq!(in_mp4(strip).as_deref(), Some(expected));

    // High tier, 12 bits, 4:2:2, and everything gray.
    let professional = [0x81, 0x54, 0xF8, 0];
    let expected = "av01.2.20H.12.1.100.01.01.01.0";
    assert_eq!(of(&professional).as_deref(), Some(expected));
}

/// Most files made by ffmpeg have the colors nowhere else. This is what it stores for a 10-bit file.
#[test]
fn av1_has_the_colors_of_its_header() {
    let setup = b"\x81\0\x4C\0\x0A\x0E\0\0\0\x04\x3C\xFE\xCC\x02\xF8\x50\x20\x20\x90\x40";
    let expected = "av01.0.00M.10.0.110.02.02.09.0";
    assert_eq!(
        picture(*b"av01", *b"av1C", setup).as_deref(),
        Some(expected)
    );
    let entry = to_mp4::video_as("V_AV1", setup, &[], &[]);
    assert_eq!(in_matroska(entry).as_deref(), Some(expected));
}

/// A `colr` that knows only a part, or nothing, does not hide what the header knows.
#[test]
fn av1_has_the_colors_of_both_places() {
    let still = |colors: &str| {
        av1(&format!(
            "000 1 1 00100 0011 0001 1111 11 000 000 1 0 {colors}"
        ))
    };
    // UHD television, for all values.
    let header = still("1 00001001 00010000 00001001 1 10 0");
    // Only that all values are used.
    let bare = still("0 1 10 0");
    let none = vec![0x81, 0x04, 0x4E, 0];
    let nclc = atom(*b"colr", b"nclc\0\x01\0\x01\0\x01");
    for (setup, color, expected) in [
        (&header, colr([2, 2, 2], 0), ".09.16.09.1"),
        (&header, colr([2, 2, 2], 0x80), ".09.16.09.1"),
        (&header, colr([1, 2, 6], 0), ".01.16.06.0"),
        // This one has no range.
        (&header, nclc.clone(), ".01.01.01.1"),
        // No list has numbers that high.
        (&header, colr([255, 1, 1], 0), ".09.01.01.0"),
        (&bare, colr([9, 2, 9], 0x80), ".09.02.09.1"),
        (&bare, colr([2, 2, 2], 0), ".01.01.01.1"),
        (&none, colr([9, 2, 9], 0), ".09.02.09.0"),
        (&none, colr([2, 2, 2], 0x80), ".01.01.01.1"),
        (&none, nclc, ".01.01.01.0"),
    ] {
        let atoms = [atom(*b"av1C", setup), color.clone()].concat();
        let string = in_mp4(codings::video(*b"av01", &atoms));
        let expected = format!("av01.0.04M.10.0.112{expected}");
        assert_eq!(string, Some(expected), "{setup:X?} {color:X?}");
    }
}

/// The colors that are usual could be wrong then.
#[test]
fn av1_with_a_damaged_header_has_none() {
    let whole =
        av1("000 1 1 00100 0011 0001 1111 11 000 000 1 0 1 00001001 00010000 00001001 1 10 0");
    let of = |setup: &[u8]| picture(*b"av01", *b"av1C", setup);
    assert!(of(&whole).is_some());
    // From five bytes on something else starts, and after seven the header.
    for end in 5..whole.len() {
        let is_between = end == 7;
        assert_eq!(of(&whole[..end]).is_some(), is_between, "{end} bytes");
    }
    // The size fits, but what is in it ends too early.
    assert_eq!(of(&av1("000 1 1 00100 0011")), None);
}

#[test]
fn av1_needs_only_the_first_sequence_for_its_colors() {
    let of = |setup: &[u8]| picture(*b"av01", *b"av1C", setup);
    let mut setup =
        av1("000 1 1 00100 0011 0001 1111 11 000 000 1 0 1 00000010 00000010 00000010 1");
    let expected = "av01.0.04M.10.0.112.02.02.02.1";
    assert_eq!(of(&setup).as_deref(), Some(expected));
    setup.push(0x0C); // Another unit, missing its extension.
    assert_eq!(of(&setup).as_deref(), Some(expected));

    // Before the sequence, a missing extension or a forbidden bit makes the record unreadable.
    assert_eq!(of(&[0x81, 4, 0x4E, 0, 0x0C]), None);
    setup[4] |= 0x80;
    assert_eq!(of(&setup), None);
}

/// Every part of the header that is only sometimes there, by the tables of section 5.5 of the AV1 bitstream
/// specification.
#[test]
fn the_colors_of_av1_come_after_all_kinds_of_things() {
    let long = "0".repeat(32);
    let colors = "00001001 00010000 00001001";
    let timing = format!("1 {long}{long} 1 00101 1 00111 {long} 00000 00000");
    // Two ways to play it: one of a high level with delays of 8 bits, and one without.
    let first = "000000000000 01000 1 1 11111111 11111111 1 1 0101";
    let ways = format!("1 00001 {first} 000000000000 00100 0 0");
    // Pictures of 4 by 2 bits, and frames with numbers.
    let size = "0011 0001 1111 11 1 0011 001";
    let full = format!(
        "000 0 0 {timing} {ways} {size} 101 1010 1 11 0 1 0 1 011 000 \
         1 0 1 {colors} 1 10 0"
    );
    let expected = "av01.0.04M.10.0.112.09.16.09.1";
    let of = |header: &str| picture(*b"av01", *b"av1C", &av1(header));
    assert_eq!(of(&full).as_deref(), Some(expected));

    // A still picture leaves most of it out.
    let still = format!("000 1 1 00100 0011 0001 1111 11 000 000 1 0 1 {colors} 1 10 0");
    assert_eq!(of(&still).as_deref(), Some(expected));

    // No order of pictures, and tools for screens left out.
    let few = format!(
        "000 0 0 0 0 00000 000000000000 00100 0011 0001 1111 11 0 000 0000 0 0 0 000 \
         1 0 1 {colors} 1 10 0"
    );
    assert_eq!(of(&few).as_deref(), Some(expected));

    // It does not say what the numbers are, only that all values are used.
    let bare = "000 1 1 00100 0011 0001 1111 11 000 000 1 0 0 1 10 0";
    let expected = "av01.0.04M.10.0.112.01.01.01.1";
    assert_eq!(of(bare).as_deref(), Some(expected));
}

/// The first two are in the binding of VP9 to MP4.
#[test]
fn vp9_has_colors_if_they_are_unusual() {
    let of = |setup: &[u8]| picture(*b"vp09", *b"vpcC", setup);
    let setup = b"\x01\0\0\0\x02\x0A\xA3\x09\x10\x09\0\0";
    let expected = "vp09.02.10.10.01.09.16.09.01";
    assert_eq!(of(setup).as_deref(), Some(expected));
    let setup = b"\x01\0\0\0\0\x29\x82\x01\x01\x01\0\0";
    assert_eq!(of(setup).as_deref(), Some("vp09.00.41.08"));

    // Colors that are not known are not the usual ones.
    let setup = b"\x01\0\0\0\0\x29\x82\x02\x02\x02\0\0";
    let expected = "vp09.00.41.08.01.02.02.02.00";
    assert_eq!(of(setup).as_deref(), Some(expected));

    // Nor is another place for the samples of color.
    let setup = b"\x01\0\0\0\0\x29\x80\x01\x01\x01\0\0";
    let expected = "vp09.00.41.08.00.01.01.01.00";
    assert_eq!(of(setup).as_deref(), Some(expected));

    // No list has numbers that high.
    let setup = b"\x01\0\0\0\0\x29\x82\xFF\x01\x64\0\0";
    let expected = "vp09.00.41.08.01.02.01.02.00";
    assert_eq!(of(setup).as_deref(), Some(expected));
}

/// `WebM` has short names, which browsers know. For VP9 it can have what the long one is made of.
#[test]
fn names_in_webm() {
    for (codec, setup, expected) in [
        ("V_VP8", &[][..], "vp8"),
        ("V_VP9", &[], "vp9"),
        ("V_VP9", &[1, 1, 2, 2, 1, 41, 3, 1, 10], "vp09.02.41.10"),
        // Without the level, but as usual otherwise.
        ("V_VP9", &[1, 1, 0, 3, 1, 8], "vp9"),
        (
            "V_VP9",
            &[1, 1, 1, 2, 1, 41, 3, 1, 8, 4, 1, 3],
            "vp09.01.41.08.03.01.01.01.00",
        ),
        ("V_AV1", &[0x81, 0x01, 0x0C, 0], "av01.0.01M.08"),
    ] {
        let entry = to_mp4::video_as(codec, setup, &[], &[]);
        assert_eq!(in_matroska(entry).as_deref(), Some(expected), "{setup:?}");
    }
    for (codec, setup, expected) in [
        ("A_OPUS", &[][..], "opus"),
        ("A_VORBIS", &[], "vorbis"),
        ("A_FLAC", &[], "fLaC"),
        ("A_AC3", &[], "ac-3"),
        ("A_MPEG/L3", &[], "mp4a.6B"),
        ("A_AAC", &[0x11, 0x90], "mp4a.40.2"),
    ] {
        let entry = to_mp4::sound(codec, setup, &[]);
        assert_eq!(in_matroska(entry).as_deref(), Some(expected), "{codec}");
    }

    // The short name would say 8 bits and 4:2:0.
    for facts in [
        &[1, 1, 2][..],
        &[3, 1, 10],
        &[1, 1, 2, 3, 1, 10],
        &[1, 1, 2, 2, 1, 0, 3, 1, 10],
        // It is not known how color is stored.
        &[1, 1, 1, 2, 1, 41, 3, 1, 8],
        &[1, 1, 3, 2, 1, 41, 3, 1, 10],
    ] {
        let entry = to_mp4::video_as("V_VP9", facts, &[], &[]);
        assert_eq!(in_matroska(entry), None, "{facts:?}");
    }

    let facts = [1, 1, 2, 2, 1, 41, 3, 1, 10];
    let color = [
        element(&[0x55, 0xB1], &[9]),
        element(&[0x55, 0xB9], &[2]),
        element(&[0x55, 0xBA], &[16]),
        element(&[0x55, 0xBB], &[9]),
    ];
    let color = element(&[0x55, 0xB0], &color.concat());
    let entry = to_mp4::video_as("V_VP9", &facts, &color, &[]);
    let expected = "vp09.02.41.10.01.09.16.09.01";
    assert_eq!(in_matroska(entry).as_deref(), Some(expected));
}

/// The kinds of AAC are in ISO/IEC 14496-3, and the numbers from 60 on in the list of the MP4 registration
/// authority.
#[test]
fn sound_in_mp4() {
    for (object, setup, expected) in [
        (0x40, &[0x11, 0x90][..], "mp4a.40.2"),
        // Both kinds of HE-AAC, and xHE-AAC, whose number does not fit into five bits.
        (0x40, &[0x2B, 0x11, 0x88, 0], "mp4a.40.5"),
        (0x40, &[0xEB, 0x09, 0x88, 0], "mp4a.40.29"),
        (0x40, &[0xF9, 0x46, 0x40, 0], "mp4a.40.42"),
        (0x67, &[0x11, 0x90], "mp4a.67"),
        (0x6B, &[], "mp4a.6B"),
        (0x69, &[], "mp4a.69"),
    ] {
        let atoms = esds(object, setup);
        assert_eq!(sound(*b"mp4a", &atoms).as_deref(), Some(expected));
    }
    let opus = atom(*b"dOps", codings::OPUS);
    assert_eq!(sound(*b"Opus", &opus).as_deref(), Some("Opus"));
    assert_eq!(sound(*b"fLaC", &[]).as_deref(), Some("fLaC"));
    assert_eq!(sound(*b"ec-3", &[]).as_deref(), Some("ec-3"));
}

/// A player has to know what is inside, and learns of the encryption in another way.
#[test]
fn what_encrypted_frames_decrypt_to() {
    let setup = atom(*b"avcC", &[1, 0x64, 0, 0x28, 0xFF, 0xE0, 0]);
    let original = atom(*b"sinf", &atom(*b"frma", b"avc1"));
    let strip = codings::video(*b"encv", &[setup, original].concat());
    assert_eq!(in_mp4(strip).as_deref(), Some("avc1.640028"));
}

/// Half a string would make a browser say no.
#[test]
fn none_if_something_is_missing() {
    let whole_hevc = [&HEVC[..], &[0; 10]].concat();
    let mut no_level = whole_hevc.clone();
    no_level[12] = 0;
    for (name, setup, body) in [
        (*b"avc1", *b"free", &[][..]),
        (*b"avc1", *b"avcC", &[1, 0x64, 0, 0x28, 0xFF, 0xE0]),
        (*b"avc1", *b"avcC", &[1, 0, 0, 0, 0, 0, 0]),
        (*b"hvc1", *b"hvcC", &whole_hevc[..22]),
        (*b"hvc1", *b"hvcC", &no_level),
        (*b"av01", *b"av1C", &[0x81, 0, 0x0C]),
        // Another version.
        (*b"av01", *b"av1C", &[0x82, 0, 0x0C, 0]),
        (*b"vp09", *b"free", &[]),
        // A level that is not known.
        (*b"vp09", *b"vpcC", b"\x01\0\0\0\0\0\x82\x01\x01\x01\0\0"),
        // Dolby Vision that does not build on a plain picture, and something unheard of.
        (*b"dvh1", *b"hvcC", &whole_hevc),
        (*b"what", *b"free", &[]),
    ] {
        let name_shown = name.escape_ascii();
        assert_eq!(picture(name, setup, body), None, "{name_shown}: {body:?}");
    }
    assert_eq!(sound(*b"mp4a", &[]), None);
    // The second byte of a setup is missing, or it says no kind of sound. Two numbers are not those of a codec.
    for (object, setup) in [
        (0x40, &[][..]),
        (0x40, &[0x11]),
        (0x40, &[0, 0x10]),
        (0, &[0x11, 0x90]),
        (0xFF, &[0x11, 0x90]),
    ] {
        let atoms = esds(object, setup);
        assert_eq!(sound(*b"mp4a", &atoms), None, "{object:X} {setup:X?}");
    }
    let entry = to_mp4::sound("A_AAC/MPEG4/LC", &[], &[]);
    assert_eq!(in_matroska(entry), None);
}

proptest! {
    /// Whatever the setup holds, the string can go between quotes in a web page.
    #[test]
    fn nothing_strange_gets_into_it(
        kind in 0..5_usize,
        start in any::<bool>(),
        mut body in collection::vec(any::<u8>(), 0..60),
    ) {
        let (name, setup, first) = [
            (*b"avc1", *b"avcC", 1),
            (*b"hvc1", *b"hvcC", 1),
            (*b"av01", *b"av1C", 0x81),
            (*b"vp09", *b"vpcC", 1),
            (*b"mp4a", *b"esds", 0),
        ][kind];
        if let Some(byte) = body.first_mut().filter(|_| start) {
            *byte = first;
        }
        if kind == 2 && start && body.len() > 6 {
            // The whole rest is a header.
            body[4] = 0x08;
        }
        let string = picture(name, setup, &body).unwrap_or_default();
        let is_plain = string.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'.');
        prop_assert!(is_plain, "{}", string);
    }
}
