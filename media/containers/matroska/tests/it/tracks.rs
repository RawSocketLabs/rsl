//! What a track entry says.

use std::slice;

use media_matroska::{Addition, ErrorKind, Id, Kind, Language, Track};
use media_types::{Packing, Pcm, Values};

use crate::build::*;
use crate::read::{Pick, Read};

/// The only track of a file whose entry has these elements besides the required ones, and the
/// kinds of fault found in it.
fn read(extra: impl AsRef<[u8]>) -> (Track, Vec<ErrorKind>) {
    let events = Read::all(&file(bytes![info(), tracks(bytes![track(5), extra])]));
    let [track] = events.tracks()[..] else {
        panic!("{events:?}")
    };
    (
        track.clone(),
        events
            .faults()
            .iter()
            .map(|fault| fault.kind.clone())
            .collect(),
    )
}

#[test]
fn defaults_are_the_specifications() {
    let (track, faults) = read("");
    assert_eq!(faults, []);
    assert_eq!((track.kind, track.codec.as_str()), (Kind::Video, "V_AV1"));
    assert_eq!(
        (track.enabled, track.default, track.forced),
        (true, true, false)
    );
    assert_eq!(
        (track.language.as_str(), &track.language),
        ("eng", &Language::Undeclared)
    );
    assert_eq!(
        (track.timing.delay, track.timing.preroll, track.timing.frame),
        (0, 0, None)
    );
    assert_eq!(
        (track.timing.grain, &track.timing.packing),
        (1_000_000, &Packing::Whole)
    );
    assert_eq!(
        (track.video, track.audio, track.private),
        (None, None, None)
    );

    let (track, _) = read(el(Id::AUDIO, ""));
    let audio = track.audio.expect("an Audio element");
    assert_eq!((audio.rate, audio.output_rate), (8000.0, 8000.0));
    assert_eq!((audio.channels, audio.bit_depth), (1, None));
}

#[test]
fn everything_declared() {
    let video = bytes![uint(Id::PIXEL_WIDTH, 1920), uint(Id::PIXEL_HEIGHT, 1080)];
    let audio = bytes![
        el(Id::SAMPLING_FREQUENCY, 22050_f32.to_be_bytes()),
        el(Id::OUTPUT_SAMPLING_FREQUENCY, 44100_f64.to_be_bytes()),
        uint(Id::CHANNELS, 2),
        uint(Id::BIT_DEPTH, 24),
    ];
    let (track, faults) = read(bytes![
        // Text may be padded with zeros.
        el(Id::NAME, "Main\0\0"),
        el(Id::LANGUAGE, "por"),
        el(Id::LANGUAGE_BCP_47, "pt-BR"),
        uint(Id::FLAG_ENABLED, 0),
        uint(Id::FLAG_DEFAULT, 0),
        uint(Id::FLAG_FORCED, 1),
        uint(Id::DEFAULT_DURATION, 41_708_333),
        uint(Id::CODEC_DELAY, 6_500_000),
        uint(Id::SEEK_PRE_ROLL, 80_000_000),
        el(Id::CODEC_PRIVATE, [1, 2, 3]),
        el(Id::VIDEO, video),
        el(Id::AUDIO, audio),
    ]);
    assert_eq!(faults, []);
    assert_eq!(
        (track.name.as_deref(), track.language.as_str()),
        (Some("Main"), "pt-BR")
    );
    assert_eq!(
        (track.enabled, track.default, track.forced),
        (false, false, true)
    );
    assert_eq!(track.timing.frame, Some(41_708_333));
    assert_eq!(
        (track.timing.delay, track.timing.preroll),
        (6_500_000, 80_000_000)
    );
    assert_eq!(track.setup().as_deref(), Some(&[1, 2, 3][..]));
    let video = track.video.expect("a Video element");
    assert_eq!((video.width, video.height), (1920, 1080));
    let audio = track.audio.expect("an Audio element");
    assert_eq!((audio.rate, audio.output_rate), (22050.0, 44100.0));
    assert_eq!((audio.channels, audio.bit_depth), (2, Some(24)));
}

#[test]
fn a_sample_rate_has_to_be_one() {
    let default = 8000.0;
    for (stored, read_as) in [
        (384_000.0, 384_000.0),
        (f64::from(u32::MAX), f64::from(u32::MAX)),
        (1e300, default),
        (0.0, default),
        (f64::NAN, default),
    ] {
        for id in [Id::SAMPLING_FREQUENCY, Id::OUTPUT_SAMPLING_FREQUENCY] {
            let (track, faults) = read(el(Id::AUDIO, el(id, stored.to_be_bytes())));
            let audio = track.audio.expect("an Audio element");
            // The second is the first unless it says otherwise.
            assert!(audio.output_rate.total_cmp(&read_as).is_eq(), "{stored}");
            let is_good = stored.total_cmp(&read_as).is_eq();
            let expected = [ErrorKind::BadValue(id)];
            assert_eq!(faults, &expected[usize::from(is_good)..], "{stored}");
        }
    }
}

#[test]
fn elements_inside_that_are_not_read_are_listed() {
    let colour = el(Id::POSITION, "?");
    let size = bytes![uint(Id::PIXEL_WIDTH, 2), uint(Id::PIXEL_HEIGHT, 2), &colour];
    let (track, _) = read(bytes![el(Id::PREV_SIZE, "?"), el(Id::VIDEO, size)]);
    let other: Vec<_> = track.other.iter().map(|element| element.id).collect();
    assert_eq!(other, [Id::PREV_SIZE, Id::POSITION]);
}

/// The numbers of the elements are those of RFC 9559 section 5.1.4.1.17.
#[test]
fn additions_are_read_in_order() {
    let (track, faults) = read(bytes![
        b"\x41\xE4\x8E\x41\xE7\x84dvcC\x41\xED\x84\x01\x00\x10\x11",
        b"\x41\xE4\x8D\x41\xE7\x81\x04\x41\xF0\x81\x04\x41\xA4\x82HD",
        b"\x41\xE4\x80",
    ]);
    assert_eq!((faults, track.other), (vec![], vec![]));
    let mut dolby = Addition::default();
    dolby.kind = 0x6476_6343;
    dolby.data = Some(vec![1, 0, 0x10, 0x11]);
    let mut beside = Addition::default();
    (beside.kind, beside.id) = (4, Some(4));
    beside.name = Some("HD".into());
    assert_eq!(track.additions, [dolby, beside, Addition::default()]);

    // A fault in one spoils that value only.
    let twice = bytes![
        uint(Id::BLOCK_ADD_ID_TYPE, 1),
        uint(Id::BLOCK_ADD_ID_TYPE, 2)
    ];
    let (track, faults) = read(el(Id::BLOCK_ADDITION_MAPPING, twice));
    assert_eq!(faults, [ErrorKind::Duplicate(Id::BLOCK_ADD_ID_TYPE)]);
    assert_eq!(track.additions[0].kind, 1);
}

fn encodings(steps: &[Bytes]) -> Bytes {
    let steps: Vec<_> = steps
        .iter()
        .map(|step| el(Id::CONTENT_ENCODING, step))
        .collect();
    el(Id::CONTENT_ENCODINGS, steps.concat())
}

fn compression(algorithm: u64, settings: &[u8]) -> Bytes {
    let settings = el(Id::CONTENT_COMP_SETTINGS, settings);
    el(
        Id::CONTENT_COMPRESSION,
        bytes![uint(Id::CONTENT_COMP_ALGO, algorithm), settings],
    )
}

fn scope(scope: u64) -> Bytes {
    uint(Id::CONTENT_ENCODING_SCOPE, scope)
}

#[test]
fn packing_of_frames_and_setup_data() {
    let packing = |steps: &[Bytes]| {
        let (track, faults) = read(encodings(steps));
        assert_eq!(faults, []);
        (track.timing.packing, track.private_packing)
    };
    let strip = || Packing::Stripped(vec![0, 0, 1]);
    let stripped = compression(3, &[0, 0, 1]);
    assert_eq!(
        packing(slice::from_ref(&stripped)),
        (strip(), Packing::Whole)
    );
    assert_eq!(
        packing(&[bytes![scope(2), &stripped]]),
        (Packing::Whole, strip())
    );
    assert_eq!(packing(&[bytes![scope(3), &stripped]]), (strip(), strip()));
    // Zlib is the default algorithm.
    let zlib = el(Id::CONTENT_COMPRESSION, "");
    assert_eq!(
        packing(slice::from_ref(&zlib)),
        (Packing::Zlib, Packing::Whole)
    );
    assert_eq!(packing(&[compression(1, &[])]).0, Packing::Unknown);
    let encrypted = uint(Id::CONTENT_ENCODING_TYPE, 1);
    assert_eq!(packing(slice::from_ref(&encrypted)).0, Packing::Encrypted);
    // Two steps on the frames; one on the setup data.
    let chain = [bytes![scope(3), zlib], encrypted];
    assert_eq!(packing(&chain), (Packing::Unknown, Packing::Zlib));
}

/// Frames that are packed in a way the file garbles must never look like plain ones.
#[test]
fn a_fault_in_the_packing_never_reads_as_no_packing() {
    let twice = bytes![compression(3, &[1]), compression(3, &[2])];
    let bad_child = bytes![compression(3, &[1]), [0x00]];
    for steps in [
        bytes![],
        bytes![scope(0), compression(0, &[])],
        twice,
        bad_child,
    ] {
        let (track, faults) = read(encodings(&[steps]));
        assert_eq!(faults.len(), 1);
        assert_eq!(track.timing.packing, Packing::Unknown);
        assert_eq!(track.private_packing, Packing::Unknown);
    }
}

#[test]
fn a_second_list_of_packings_is_a_fault_whatever_is_in_either() {
    let encrypted = || encodings(&[uint(Id::CONTENT_ENCODING_TYPE, 1)]);
    let garbled = encodings(&[bytes![]]);
    for (first, second, count) in [
        (encrypted(), el(Id::CONTENT_ENCODINGS, ""), 1),
        (encrypted(), encodings(&[compression(3, &[1])]), 1),
        (
            garbled,
            encodings(&[bytes![scope(2), compression(3, &[1])]]),
            2,
        ),
    ] {
        let (track, faults) = read(bytes![first, second]);
        assert_eq!(faults.len(), count, "{faults:?}");
        assert_eq!(
            faults.last(),
            Some(&ErrorKind::Duplicate(Id::CONTENT_ENCODINGS))
        );
        assert_eq!(track.timing.packing, Packing::Unknown);
        assert_eq!(track.private_packing, Packing::Unknown);
    }
}

/// RFC 9559 table 21: scope 4 packs the settings of the next step, so its prefix is not the real one.
#[test]
fn a_scope_beyond_frames_and_setup_data_is_not_ignored() {
    let next = bytes![scope(4), compression(0, &[])];
    let steps = [next, bytes![scope(1), compression(3, &[0x78, 0x9C])]];
    let undefined = [bytes![scope(8), uint(Id::CONTENT_ENCODING_TYPE, 1)]];
    for steps in [&steps[..], &undefined] {
        let (track, _) = read(encodings(steps));
        assert_eq!(track.timing.packing, Packing::Unknown);
        assert_eq!(track.private_packing, Packing::Unknown);
    }
}

#[test]
fn setup_data_is_unpacked() {
    let steps = encodings(&[bytes![scope(2), compression(3, b"ab")]]);
    let (track, _) = read(bytes![steps, el(Id::CODEC_PRIVATE, "cd")]);
    assert_eq!(track.private.as_deref(), Some(&b"cd"[..]));
    assert_eq!(track.setup().as_deref(), Some(&b"abcd"[..]));
}

/// Such a track's times are not in Segment Ticks, and nothing says how to round them.
#[test]
fn a_track_with_its_own_scale_has_no_times() {
    let scale = el(Id::TRACK_TIMESTAMP_SCALE, 0.5_f64.to_be_bytes());
    let entry = tracks(bytes![track(5), scale]);
    let group = bytes![
        el(Id::BLOCK, block(5, 7, 0, "x")),
        uint(Id::BLOCK_DURATION, 9)
    ];
    let cluster = bytes![uint(Id::TIMESTAMP, 0), el(Id::BLOCK_GROUP, group)];
    let events = Read::all(&file(bytes![info(), entry, el(Id::CLUSTER, cluster)]));
    assert_eq!(events.tracks()[0].timestamp_scale, 0.5);
    assert_eq!(
        (events.blocks()[0].pts, events.blocks()[0].duration),
        (None, None)
    );
}

#[test]
fn info_values() {
    let body = bytes![
        uint(Id::TIMESTAMP_SCALE, 1000),
        el(Id::DURATION, 12.5_f32.to_be_bytes()),
        el(Id::TITLE, [b'a', 0xFF]),
        el(Id::WRITING_APP, "w"),
    ];
    let events = Read::all(&file(el(Id::INFO, body)));
    let info = events.info();
    assert_eq!((info.timestamp_scale, info.duration), (1000, Some(12.5)));
    assert_eq!(info.title.as_deref(), Some("a\u{FFFD}"));
    assert_eq!(
        (info.writing_app.as_deref(), info.muxing_app.as_deref()),
        (Some("w"), None)
    );
}

/// As the IETF's draft on the codecs of Matroska has it, and as ffmpeg makes them.
#[test]
fn how_values_of_uncompressed_sound_are_stored() {
    let pcm = |codec: &str, bits: u8| {
        let (mut track, _) = read(el(Id::AUDIO, el(Id::BIT_DEPTH, [bits])));
        track.codec = codec.into();
        track.pcm()
    };
    for (codec, values, big_endian) in [
        ("A_PCM/INT/LIT", Values::Signed, false),
        ("A_PCM/INT/BIG", Values::Signed, true),
        ("A_PCM/FLOAT/IEEE", Values::Float, false),
    ] {
        assert_eq!(pcm(codec, 32), Pcm::new(values, 32, big_endian), "{codec}");
        assert_eq!(pcm(codec, 20), None, "{codec}");
        assert_eq!(pcm(codec, 0), None, "{codec}");
    }
    for codec in ["A_PCM/INT/LIT", "A_PCM/INT/BIG"] {
        assert_eq!(pcm(codec, 8), Pcm::new(Values::Unsigned, 8, false));
    }
    assert_eq!(
        pcm("A_PCM/INT/LIT", 24),
        Pcm::new(Values::Signed, 24, false)
    );
    assert_eq!(pcm("A_FLAC", 24), None);

    // A file that does not say how many bits.
    let (mut track, _) = read(el(Id::AUDIO, ""));
    track.codec = "A_PCM/INT/LIT".into();
    assert_eq!(track.pcm(), None);
}
