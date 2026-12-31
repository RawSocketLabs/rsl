//! VP9 pictures in `WebM` and MP4, including hidden references and spatial layers.

use std::time::Duration;

use media::{Container, Refusal};
use media_vp9::Error;

use super::{Film, Pixels, at, instead_of, refusal, take, without_display_size as open};
use crate::clip::{Clip, atom, element, entry, matroska_with, words};
use crate::cut::millis;
use crate::movie::Strip;

// libvpx 16x16 keyframes. The lossless BT.709 pictures have Y=235 or a blue
// chroma step from 84 to 172 at row four. RGB is lossless in planar GBR order.
// WIDE is WHITE with a render size of 32x16. NEXT predicts BLACK, AGAIN shows slot 0.
const WHITE: &[u8] = &[
    0x82, 0x49, 0x83, 0x42, 0x40, 0x00, 0xf0, 0x00, 0xf6, 0x00, 0x38, 0x24, 0x1c, 0x18, 0x00, 0x00,
    0x00, 0x20, 0x00, 0x00, 0x10, 0xbf, 0xff, 0xff, 0xed, 0x13, 0xe0, 0x00, 0x00, 0x00,
];
const WIDE: &[u8] = &[
    0x82, 0x49, 0x83, 0x42, 0x40, 0x00, 0xf0, 0x00, 0xf8, 0x00, 0xf8, 0x00, 0x7e, 0x00, 0x38, 0x24,
    0x1c, 0x18, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x10, 0xbf, 0xff, 0xff, 0xed, 0x13, 0xe0, 0x00,
    0x00, 0x00,
];
const BLUE: &[u8] = &[
    0x82, 0x49, 0x83, 0x42, 0x40, 0x00, 0xf0, 0x00, 0xf6, 0x00, 0x38, 0x24, 0x1c, 0x18, 0x00, 0x00,
    0x00, 0x20, 0x00, 0x00, 0x57, 0x47, 0xc6, 0x40, 0xdf, 0xff, 0xff, 0xff, 0xc3, 0xdd, 0xbf, 0xff,
    0xff, 0xff, 0x3d, 0xcc, 0x96, 0x20,
];
const RGB: &[u8] = &[
    0xa2, 0x49, 0x83, 0x42, 0xe0, 0x00, 0xf0, 0x00, 0xf6, 0x00, 0x38, 0x24, 0x1c, 0x18, 0x00, 0x00,
    0x00, 0x20, 0x00, 0x00, 0x4c, 0x87, 0xff, 0xff, 0xf6, 0x18, 0xc0, 0x37, 0xff, 0xff, 0xff, 0xf4,
    0xa6, 0x81, 0xb7, 0xff, 0xff, 0xff, 0xda, 0x6b, 0x20, 0xa5, 0x00,
];
const BLACK: &[u8] = &[
    0x82, 0x49, 0x83, 0x42, 0x00, 0x00, 0xf0, 0x00, 0xf4, 0x00, 0x38, 0x24, 0x1c, 0x18, 0x4a, 0x00,
    0x00, 0x30, 0x60, 0x00, 0x00, 0x10, 0xbf, 0xff, 0xfd, 0x48, 0x8c, 0x00,
];
const NEXT: &[u8] = &[134, 0, 64, 146, 152, 0, 80, 0, 0, 3, 32, 0, 0, 66, 64];
const AGAIN: &[u8] = &[0x88];

fn strip(packets: &[&[u8]], atoms: &[u8]) -> Strip {
    let mut strip = Strip::video(1000, vec![100; packets.len()])
        .with_size(16, 16)
        .with_codec(*b"vp09", atoms);
    for (sample, packet) in strip.samples.iter_mut().zip(packets) {
        sample.body = packet.to_vec();
    }
    strip
}

fn setup(format: u8) -> Vec<u8> {
    atom(*b"vpcC", &[1, 0, 0, 0, 0, 10, format, 1, 1, 1, 0, 0])
}

fn movie(packets: &[&[u8]], keys: &[usize]) -> Film {
    open(strip(packets, &setup(0x82)).with_keys(keys))
}

fn hidden(key: &[u8]) -> Vec<u8> {
    let mut frame = key.to_vec();
    frame[0] &= !2;
    frame
}

fn packet(frames: &[&[u8]]) -> Vec<u8> {
    let marker = 0xc0 | u8::try_from(frames.len() - 1).unwrap();
    let mut packet = frames.concat();
    packet.push(marker);
    packet.extend(
        frames
            .iter()
            .map(|frame| u8::try_from(frame.len()).unwrap()),
    );
    packet.push(marker);
    packet
}

#[track_caller]
fn check(film: &Film, time: u64, gray: u8) {
    let picture = take(film.thumbnail().at(millis(time + 25))).unwrap();
    assert_eq!(at(&picture), millis(time));
    assert_eq!(picture.caveats(), &[]);
    let pixels = Pixels::of(picture.bytes());
    assert_eq!(pixels.size, (16, 16));
    assert_eq!(pixels.at((0, 0)), [gray; 3]);
    assert!(pixels.values.iter().all(|&pixel| pixel == [gray; 3]));
}

#[test]
fn sync_flags_cannot_make_a_reference_or_a_redisplay_independent() {
    for keys in [&[0][..], &[0, 1], &[0, 2]] {
        let film = movie(&[BLACK, NEXT, AGAIN], keys);
        check(&film, 0, 0);
        check(&film, 100, 0);
        check(&film, 200, 0);
    }
}

#[test]
fn hidden_frames_affect_later_packets_but_are_not_shown_themselves() {
    let film = movie(&[BLACK, &hidden(WHITE), AGAIN], &[0]);
    check(&film, 0, 0);
    assert_eq!(
        refusal(film.thumbnail().at(millis(125))),
        Refusal::EmptyFrame
    );
    check(&film, 200, 255);

    // The second of the three layers is the last one shown. When playing
    // through the packet, though, the third layer replaces every slot.
    let layers = packet(&[BLACK, WHITE, &hidden(BLACK)]);
    let film = movie(&[&layers, AGAIN], &[0]);
    check(&film, 0, 255);
    check(&film, 100, 0);
}

#[test]
fn an_unmarked_keyframe_ends_an_earlier_failure_even_if_hidden() {
    let short = &BLACK[..3];
    for keys in [&[0][..], &[0, 2]] {
        check(&movie(&[short, BLACK, NEXT], keys), 200, 0);
        check(&movie(&[short, &hidden(WHITE), AGAIN], keys), 200, 255);
        let film = movie(&[BLACK, short, NEXT], keys);
        assert_eq!(
            refusal(film.thumbnail().at(millis(225))),
            Refusal::Vp9(Error::Short)
        );
    }
}

#[test]
fn distinguish_bad_packet_boundaries_and_missing_references() {
    let reason = |bytes: &[u8]| refusal(movie(&[bytes], &[0]).thumbnail());
    assert_eq!(reason(AGAIN), Refusal::Vp9(Error::NoReference));
    assert_eq!(
        reason(&[0x88, 0x88, 0xc0, 1, 0xc0]),
        Refusal::Vp9(Error::Extra)
    );
    assert_eq!(reason(&BLACK[..5]), Refusal::Vp9(Error::Short));
}

#[test]
fn render_size_is_the_fallback_for_a_missing_pixel_shape() {
    let size = |atoms| {
        let picture = take(open(strip(&[WIDE], atoms)).thumbnail()).unwrap();
        (picture.width(), picture.height())
    };
    assert_eq!(size(&[]), (16, 8));
    assert_eq!(size(&atom(*b"pasp", &words(&[1, 2]))), (8, 16));
}

#[test]
fn full_range_rgb_needs_no_container_color_fields() {
    let film = open(strip(&[RGB], &[]));
    let picture = take(film.thumbnail()).unwrap();
    let pixels = Pixels::of(picture.bytes());
    assert_eq!(pixels.at((0, 0)), [20, 70, 181]);
}

#[test]
fn a_keyframe_within_a_packet_can_restart_only_what_follows_it() {
    let short = &BLACK[..3];
    let after = packet(&[AGAIN, &hidden(WHITE)]);
    let before = packet(&[&hidden(WHITE), AGAIN]);
    for keys in [&[0][..], &[0, 1], &[0, 2]] {
        let film = movie(&[short, &after, AGAIN], keys);
        check(&film, 200, 255);
        assert_eq!(
            refusal(film.thumbnail().at(millis(125))),
            Refusal::Vp9(Error::Short)
        );
        check(&movie(&[BLACK, &after, AGAIN], keys), 100, 0);
        check(&movie(&[short, &before, AGAIN], keys), 100, 255);
        let shown = packet(&[AGAIN, WHITE]);
        check(&movie(&[short, &shown, AGAIN], keys), 100, 255);
        let both = packet(&[AGAIN, &hidden(WHITE), AGAIN]);
        check(&movie(&[short, &both, AGAIN], keys), 100, 255);
    }
}

#[test]
fn a_range_in_the_entry_counts_even_if_the_color_numbers_are_unknown() {
    let mut full = WHITE.to_vec();
    full[4] = 0x50;
    let limited = atom(*b"vpcC", &[1, 0, 0, 0, 0, 10, 0x82, 2, 2, 2, 0, 0]);
    check(&open(strip(&[&full], &[])), 0, 235);
    check(&open(strip(&[&full], &limited)), 0, 255);

    // A range for the whole picture in colr still takes precedence.
    let color = atom(*b"colr", b"nclx\0\x02\0\x02\0\x02\x80");
    check(&open(strip(&[&full], &[limited, color].concat())), 0, 235);
}

#[test]
fn invisible_blocks_supply_references_without_appearing_in_the_timeline() {
    let block = |time, flags, frame: &[u8]| {
        element(&[0xa3], &[&[0x81, 0, time, flags][..], frame].concat())
    };
    let blocks = [
        block(0, 0x80, WHITE),
        block(100, 0x88, BLACK),
        block(200, 0, AGAIN),
    ];
    let film = webm(&[], &blocks.concat());
    check(&film, 0, 255);
    let before = take(film.thumbnail().at(millis(125))).unwrap();
    assert_eq!(at(&before), millis(0));
    assert_eq!(Pixels::of(before.bytes()).at((0, 0)), [255; 3]);
    let key = take(film.thumbnail().at(millis(225)).keyframe()).unwrap();
    assert_eq!(at(&key), millis(0));
    check(&film, 200, 0);
    let only = webm(&[], &block(0, 0x88, BLACK));
    assert_eq!(refusal(only.thumbnail()), Refusal::NothingShown);
}

#[test]
fn compressed_chroma_metadata_is_not_absent() {
    let zlib = element(&[0x50, 0x34], &element(&[0x42, 0x54], &[0]));
    let encoding = [element(&[0x50, 0x32], &[2]), zlib].concat();
    let encodings = element(&[0x6d, 0x80], &element(&[0x62, 0x40], &encoding));
    let extra = [element(&[0x63, 0xa2], &[4, 1, 1]), encodings].concat();
    let film = webm(&extra, &blue(&[]));
    assert_eq!(refusal(film.thumbnail()), Refusal::Packed);
}

fn blue(additions: &[u8]) -> Vec<u8> {
    let block = element(&[0xa1], &[&[0x81, 0, 0, 0][..], BLUE].concat());
    element(&[0xa0], &[block.as_slice(), additions].concat())
}

fn webm(extra: &[u8], blocks: &[u8]) -> Film {
    let color = [element(&[0x55, 0xb8], &[2]), element(&[0x55, 0xb1], &[1])].concat();
    let video = [
        element(&[0xb0], &[16]),
        element(&[0xba], &[16]),
        element(&[0x55, 0xb0], &color),
    ]
    .concat();
    let track = [entry(1, "V_VP9"), element(&[0xe0], &video), extra.to_vec()].concat();
    let content = [element(&[0xe7], &[0]), blocks.to_vec()].concat();
    let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &content);
    Film::of(&matroska_with("webm", &[track], &cluster))
}

#[test]
fn a_specific_chroma_position_overrides_the_track_then_the_stream() {
    let pixels = |film: Film| {
        let picture = take(film.thumbnail()).unwrap();
        Pixels::of(picture.bytes()).values
    };
    let top_left = pixels(open(strip(&[BLUE], &setup(0x82))));
    let left = pixels(open(strip(&[BLUE], &setup(0x80))));
    assert_ne!(top_left, left);
    assert_eq!(pixels(open(strip(&[BLUE], &[]))), top_left);
    assert_eq!(pixels(webm(&[], &blue(&[]))), left);
    assert_eq!(
        pixels(webm(&element(&[0x63, 0xa2], &[4, 1, 1]), &blue(&[]))),
        top_left
    );
}

#[test]
fn a_second_picture_must_not_be_silently_discarded() {
    let more = element(&[0xa6], &element(&[0xa5], WHITE));
    let additions = element(&[0x75, 0xa1], &more);
    let film = webm(&[], &blue(&additions));
    assert_eq!(refusal(film.thumbnail()), Refusal::Vp9Additions);
}

#[test]
fn the_same_picture_is_selected_in_webm_and_both_kinds_of_mp4() {
    let webm = Film::load("talk.webm");
    let shot = webm.thumbnail().at(millis(1250)).width(80);
    let exact = take(shot).unwrap();
    assert_eq!((exact.width(), exact.height()), (80, 45));

    // Frame 37 at 30,000/1,001 fps. The block time is rounded to milliseconds.
    assert_eq!(at(&exact), Duration::from_nanos(1_234_566_667));
    let key = take(shot.keyframe()).unwrap();
    assert_eq!(
        (at(&key), instead_of(&key)),
        (millis(0), Some(millis(1250)))
    );
    assert_ne!(key.bytes(), exact.bytes());
    for fragments in [None, Some(millis(0))] {
        let plan = webm.source.plan_as(Container::Mp4 { fragments }).unwrap();
        let mut bytes = Vec::new();
        plan.write(&mut bytes).unwrap();
        let mp4 = Film::of(&Clip(bytes));
        let shot = mp4.thumbnail().at(millis(1250)).width(80);
        assert_eq!(take(shot).unwrap().bytes(), exact.bytes());
        assert_eq!(take(shot.keyframe()).unwrap().bytes(), key.bytes());
    }
}
