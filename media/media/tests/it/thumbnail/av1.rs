//! AV1 pictures in MP4 and `WebM`, including those decoded before the packet that shows them.

use media::{Caveat, Container, Refusal};
use media_av1::Error;

use super::{Film, Pixels, at, instead_of, refusal, take, without_display_size as open};
use crate::clip::{Clip, atom, element, entry, matroska_with, words};
use crate::cut::millis;
use crate::movie::Strip;

// The 64x64 pictures of the media-av1 decoder tests, in limited-range BT.709. dav1d decodes Y of 126
// for the keyframe and its prediction, 129 for the hidden keyframe from slot 1. Both have neutral color.
const SETUP: &[u8] = &[0x81, 0, 0x0C, 0];
const SEQUENCE: &[u8] = &[
    10, 15, 0, 0, 0, 6, 88, 15, 192, 252, 2, 140, 16, 16, 16, 16, 64,
];
const KEY: &[u8] = &[50, 8, 24, 22, 64, 0, 0, 0, 3, 88];
const HIDDEN: &[u8] = &[50, 9, 10, 32, 37, 144, 0, 0, 0, 0, 160];
const INTER: &[u8] = &[50, 14, 52, 60, 0, 0, 0, 2, 217, 0, 0, 0, 0, 0, 4, 226];
const AGAIN: &[u8] = &[26, 1, 152];

/// Each packet shows one picture for 100 ms.
fn strip(setup: &[u8], packets: &[&[u8]], extra: &[u8]) -> Strip {
    let atoms = [atom(*b"av1C", setup), extra.to_vec()].concat();
    let mut strip = Strip::video(1000, vec![100; packets.len()])
        .with_size(64, 64)
        .with_codec(*b"av01", &atoms);
    for (sample, packet) in strip.samples.iter_mut().zip(packets) {
        sample.body = packet.to_vec();
    }
    strip
}

#[track_caller]
fn check(film: &Film, time: u64, gray: u8) {
    let picture = take(film.thumbnail().at(millis(time + 25))).unwrap();
    assert_eq!(at(&picture), millis(time));
    assert_eq!(picture.caveats(), &[]);
    let pixels = Pixels::of(picture.bytes());
    assert_eq!(pixels.size, (64, 64));
    assert_eq!(pixels.at((0, 0)), [gray; 3]);
    assert!(pixels.values.iter().all(|&pixel| pixel == [gray; 3]));
}

#[test]
fn hidden_pictures_wait_for_their_own_packet_even_when_sync_flags_are_wrong() {
    let second = [HIDDEN, INTER].concat();
    for (setup, first) in [
        ([SETUP, SEQUENCE].concat(), KEY.to_vec()),
        (SETUP.to_vec(), [SEQUENCE, KEY].concat()),
    ] {
        let strip = strip(&setup, &[&first, &second, AGAIN], &[]);
        for keys in [&[0][..], &[0, 1], &[0, 2]] {
            let film = open(strip.clone().with_keys(keys));
            check(&film, 0, 128);
            check(&film, 100, 128);
            check(&film, 200, 132);
        }
    }
}

#[test]
fn a_non_scalable_packet_can_show_its_picture_before_a_hidden_one() {
    let first = [SEQUENCE, KEY, HIDDEN].concat();
    let film = open(strip(SETUP, &[&first, AGAIN], &[]).with_keys(&[0]));
    check(&film, 0, 128);
    check(&film, 100, 132);
}

#[test]
fn a_bad_setup_before_a_new_sequence_need_not_be_read() {
    let first = [SEQUENCE, KEY].concat();
    let before = strip(&[0x82, 0, 0, 0], &[KEY, KEY], &[]);
    let after = strip(SETUP, &[&first, INTER], &[]);
    let combined = before.followed_by(after);
    for keys in [&[0][..], &[0, 1], &[0, 2]] {
        check(&open(combined.clone().with_keys(keys)), 300, 128);
    }
}

#[test]
fn a_later_keyframe_can_still_need_an_earlier_sequence() {
    let first = [SEQUENCE, KEY].concat();
    let film = open(strip(SETUP, &[&first, KEY], &[]).with_keys(&[0, 1]));
    check(&film, 100, 128);

    // An unusable AVC entry before the AV1 part of the track is irrelevant to it.
    let before = Strip::video(1000, [100; 5]);
    let after = strip(&[SETUP, SEQUENCE].concat(), &[KEY, INTER], &[]);
    let film = open(before.followed_by(after));
    check(&film, 600, 128);
}

/// Losing an entire picture leaves the decoder guessing which references are current.
#[test]
fn an_unreadable_packet_matters_until_a_sequence_restart() {
    let first = [SEQUENCE, KEY].concat();
    let tiles = &[34, 2, 0, 160];
    let header = &[26, 6, 24, 22, 64, 0, 0, 8];
    let whole = [&header[..], &tiles[..]].concat();
    let intact = open(strip(SETUP, &[&first, &whole, INTER], &[]));
    check(&intact, 200, 132);
    let repeated = [HIDDEN, AGAIN].concat();
    let intact = open(strip(SETUP, &[&first, &repeated, INTER], &[]));
    check(&intact, 200, 132);

    // Just its tiles, an empty packet, a broken unit, only metadata, or a hidden picture without the shown one.
    for lost in [&tiles[..], &[], &[0xFF], &[42, 1, 0], HIDDEN] {
        let strip = strip(SETUP, &[&first, lost, INTER, &first, INTER], &[]);
        let film = open(strip.with_keys(&[0]));
        let guessed = take(film.thumbnail().at(millis(225))).unwrap();
        assert_eq!(
            guessed.caveats(),
            [Caveat::DamagedPicture { track: Some(0) }]
        );
        check(&film, 300, 128);
        check(&film, 400, 128);
    }
}

#[test]
fn a_false_sync_flag_cannot_make_an_earlier_fault_matter_again() {
    let first = [SEQUENCE, KEY].concat();
    let setup = [SETUP, SEQUENCE].concat();
    let strip = strip(&setup, &[&first, &[66, 0], &first, KEY], &[]);
    for keys in [&[0, 2][..], &[0, 2, 3], &[0]] {
        check(&open(strip.clone().with_keys(keys)), 300, 128);
    }
    let film = open(strip.with_keys(&[0]));
    assert_eq!(
        refusal(film.thumbnail().at(millis(125))),
        Refusal::Av1(Error::TileList)
    );
}

#[test]
fn an_unmarked_restart_separates_the_picture_from_a_lost_cluster() {
    let size = [element(&[0xB0], &[64]), element(&[0xBA], &[64])].concat();
    let track = [entry(1, "V_AV1"), element(&[0xE0], &size)].concat();
    let cluster = |at, bytes: &[u8]| {
        let content = [element(&[0xE7], &[at]), bytes.to_vec()].concat();
        element(&[0x1F, 0x43, 0xB6, 0x75], &content)
    };
    let shown = |flags| element(&[0xA3], &[&[0x81, 0, 0, flags][..], SEQUENCE, KEY].concat());
    let next = element(&[0xA3], &[&[0x81, 0, 100, 0][..], INTER].concat());
    let groups = [
        cluster(0, &shown(0x80)),
        cluster(100, &[0xA3, 0]),
        cluster(200, &[shown(0), next].concat()),
    ];
    let film = Film::of(&matroska_with("webm", &[track], &groups.concat()));
    for at in [225, 325] {
        let picture = take(film.thumbnail().at(millis(at))).unwrap();
        assert_eq!(picture.caveats(), [Caveat::Damaged]);
    }
}

#[test]
fn only_layers_of_the_same_packet_compete() {
    const LAYERS: &[u8] = &[
        10, 15, 0, 3, 1, 6, 88, 15, 192, 252, 2, 140, 16, 16, 16, 16, 64,
    ];
    const LOW: &[u8] = &[54, 0, 8, 24, 22, 64, 0, 0, 0, 3, 88];
    const HIGH: &[u8] = &[54, 8, 8, 24, 22, 64, 0, 0, 0, 0, 160];
    let setup = [SETUP, LAYERS].concat();
    let both = [LOW, HIGH].concat();
    let film = open(strip(&setup, &[LOW, HIGH, &both, LOW], &[]));
    check(&film, 0, 128);
    check(&film, 100, 132);
    check(&film, 200, 132);
    check(&film, 300, 128);

    // A shown enhancement layer does not make up for a missing base-layer picture.
    let missing = [&[54, 0][..], &HIDDEN[1..], HIGH].concat();
    let film = open(strip(&setup, &[LOW, &missing], &[]));
    let picture = take(film.thumbnail().at(millis(125))).unwrap();
    assert_eq!(
        picture.caveats(),
        [Caveat::DamagedPicture { track: Some(0) }]
    );

    let error = film.source.h264().plan_as(Container::Matroska).unwrap_err();
    assert!(matches!(
        error.kind,
        media::ErrorKind::Refused {
            reason: Refusal::DamagedVideo,
            ..
        }
    ));

    // The track setup describes only the first sequence. A later keyframe without a sequence
    // header still needs the layer mask from the last change, even when marked as a sync sample.
    let first = [SEQUENCE, KEY].concat();
    let change = [LAYERS, &both].concat();
    let initial = [SETUP, SEQUENCE].concat();
    let strip = strip(&initial, &[&first, &change, &both], &[]);
    for keys in [&[0][..], &[0, 2]] {
        check(&open(strip.clone().with_keys(keys)), 200, 132);
    }
}

#[test]
fn the_display_size_fills_in_only_for_a_missing_pixel_shape() {
    // Stretched to 80 by 60 for display, hence 64 by 48 without enlarging.
    const WIDE: &[u8] = &[50, 12, 24, 32, 9, 224, 7, 118, 64, 0, 0, 0, 3, 88];
    let size = |extra: &[u8]| {
        let film = open(strip(&[SETUP, SEQUENCE].concat(), &[WIDE], extra));
        let picture = take(film.thumbnail()).unwrap();
        (picture.width(), picture.height())
    };
    assert_eq!(size(&[]), (64, 48));
    assert_eq!(size(&atom(*b"pasp", &words(&[1, 2]))), (32, 64));
}

#[test]
fn bad_setup_missing_references_and_partial_pictures_are_different() {
    let setup = [SETUP, SEQUENCE].concat();
    for suffix in [&[0x12, 0][..], &[0x12, 1, 128], &[0x12, 2, 128, 0]] {
        let delimited = [setup.as_slice(), suffix].concat();
        check(&open(strip(&delimited, &[KEY], &[])), 0, 128);
    }
    let reason =
        |setup: &[u8], frame: &[u8]| refusal(open(strip(setup, &[frame], &[])).thumbnail());
    assert_eq!(
        reason(&[0x82, 0, 0, 0], KEY),
        Refusal::Av1(Error::Version(2))
    );
    assert!(matches!(
        reason(&[&setup[..], KEY].concat(), AGAIN),
        Refusal::Setup(_)
    ));
    assert!(matches!(
        reason(&[&setup[..], &[0x12, 2, 128, 1]].concat(), KEY),
        Refusal::Setup(_)
    ));
    assert_eq!(reason(SETUP, KEY), Refusal::Av1(Error::NoSequence));
    assert_eq!(reason(&setup, AGAIN), Refusal::Av1(Error::NoReference));
    assert_eq!(reason(&setup, HIDDEN), Refusal::EmptyFrame);
    assert_eq!(reason(&setup, &[66, 0]), Refusal::Av1(Error::TileList));
    assert_eq!(reason(&setup, &[50, 10, 1]), Refusal::Av1(Error::Short));

    // The header is complete, but its tile is absent.
    let header = &[26, 6, 24, 22, 64, 0, 0, 8];
    let film = open(strip(&setup, &[header], &[]));
    let picture = take(film.thumbnail()).unwrap();
    assert_eq!(
        picture.caveats(),
        [Caveat::DamagedPicture { track: Some(0) }]
    );
}

#[test]
fn webm_can_carry_the_sequence_in_the_first_block() {
    let size = [element(&[0xB0], &[64]), element(&[0xBA], &[64])].concat();
    let entry = [entry(1, "V_AV1"), element(&[0xE0], &size)].concat();
    let first = [&[0x81, 0, 0, 0x80][..], SEQUENCE, KEY].concat();
    let second = [&[0x81, 0, 100, 0][..], HIDDEN, INTER].concat();
    let content = [
        element(&[0xE7], &[0]),
        element(&[0xA3], &first),
        element(&[0xA3], &second),
    ]
    .concat();
    let cluster = element(&[0x1F, 0x43, 0xB6, 0x75], &content);
    let film = |track| Film::of(&matroska_with("webm", &[track], &cluster));
    check(&film(entry.clone()), 0, 128);

    // A private part compressed with zlib is different from an absent one.
    let zlib = element(&[0x50, 0x34], &element(&[0x42, 0x54], &[0]));
    let encoding = [element(&[0x50, 0x32], &[2]), zlib].concat();
    let encodings = element(&[0x6D, 0x80], &element(&[0x62, 0x40], &encoding));
    let track = [entry, element(&[0x63, 0xA2], SETUP), encodings].concat();
    assert_eq!(refusal(film(track).thumbnail()), Refusal::Packed);
}

#[test]
fn a_ten_bit_webm_and_its_mp4_copies_show_the_same_grain() {
    let webm = Film::load("av1.webm");
    let shot = webm.thumbnail().at(millis(1250)).width(70);
    let exact = take(shot).unwrap();
    assert_eq!((exact.width(), exact.height()), (70, 40));
    assert_eq!(at(&exact), millis(1200));
    assert_eq!(exact.caveats(), &[]);
    let key = take(shot.keyframe()).unwrap();
    assert_eq!(
        (at(&key), instead_of(&key)),
        (millis(1000), Some(millis(1250)))
    );
    assert_ne!(key.bytes(), exact.bytes());
    for fragments in [None, Some(millis(0))] {
        let plan = webm.source.plan_as(Container::Mp4 { fragments }).unwrap();
        let mut bytes = Vec::new();
        plan.write(&mut bytes).unwrap();
        let mp4 = Film::of(&Clip(bytes));
        let shot = mp4.thumbnail().at(millis(1250)).width(70);
        assert_eq!(take(shot).unwrap().bytes(), exact.bytes());
        assert_eq!(take(shot.keyframe()).unwrap().bytes(), key.bytes());
    }
}

#[test]
fn dolby_only_pictures_need_a_dolby_decoder_in_both_containers() {
    let mut config = [0; 24];
    config[0] = 1;
    config[2] = 10 << 1;
    config[3] = 0x35;
    let first = [SEQUENCE, KEY].concat();
    let refused = |film: Film| {
        let error = film.source.h264().plan_as(Container::Matroska).unwrap_err();
        assert!(
            matches!(error.kind, media::ErrorKind::Refused {
            reason: Refusal::Undecoded(ref name), ..
        } if name == "Dolby Vision"),
            "{error:?}"
        );
    };
    refused(open(strip(SETUP, &[&first], &[]).with_codec(*b"dav1", &[])));
    for tag in [*b"dvcC", *b"dvvC"] {
        refused(open(strip(SETUP, &[&first], &atom(tag, &config))));
    }

    let video = [element(&[0xb0], &[64]), element(&[0xba], &[64])].concat();
    let extension = [
        element(&[0x41, 0xe7], b"dvvC"),
        element(&[0x41, 0xed], &config),
    ]
    .concat();
    let track = [
        entry(1, "V_AV1"),
        element(&[0xe0], &video),
        element(&[0x41, 0xe4], &extension),
        element(&[0x63, 0xa2], SETUP),
        element(&[0x23, 0xe3, 0x83], &100_000_000_u32.to_be_bytes()),
    ]
    .concat();
    let content = [
        element(&[0xe7], &[0]),
        element(&[0xa3], &[&[0x81, 0, 0, 0x80][..], &first].concat()),
    ]
    .concat();
    let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &content);
    refused(Film::of(&matroska_with("matroska", &[track], &cluster)));
}
