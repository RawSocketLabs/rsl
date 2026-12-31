//! Reordered HEVC pictures, including leading pictures on both sides of a cut.

use media::{Container, Refusal, Stored};
use media_h265::Error;
use media_isobmff::Code;

use super::{Film, Pixels, at, instead_of, refusal, take, without_display_size as open};
use crate::clip::{Clip, TABLES, atom, element, entry, matroska_with, words};
use crate::cut::millis;
use crate::movie::Strip;

// x265 4.3, 32x32 BT.709. The left half is black and the right half white.
// The pixels are twice as wide as high. The display-window=2,4,6,8
// offsets are in 4:2:0 chroma samples, leaving 16x8 luma samples.
const VPS: &[u8] = &[
    0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03,
    0x00, 0x00, 0x03, 0x00, 0x1e, 0x95, 0x98, 0x09,
];
const SPS: &[u8] = &[
    0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03,
    0x00, 0x1e, 0xa0, 0x42, 0x08, 0x59, 0x65, 0x66, 0xab, 0xca, 0xf1, 0x06, 0xa0, 0x20, 0x20, 0x21,
    0x67, 0x28, 0x98, 0x00, 0x00, 0x03, 0x00, 0x08, 0x00, 0x00, 0x03, 0x00, 0x50, 0x40,
];
const PPS: &[u8] = &[0x44, 0x01, 0xc1, 0x71, 0xa1, 0x12];
const IDR: &[u8] = &[
    0x28, 0x01, 0xaf, 0x09, 0xe0, 0x40, 0x04, 0x3f, 0xfa, 0xee, 0x8e, 0xa4, 0x5b, 0xe0, 0x99, 0x9f,
    0xc1, 0x2f, 0xe0,
];

fn setup(width: u8, sets: &[&[u8]]) -> Vec<u8> {
    let mut config = vec![0; 23];
    config[0] = 1;
    config[21] = width - 1;
    config[22] = u8::try_from(sets.len()).unwrap();
    for set in sets {
        config.extend([
            0x80 | (set[0] >> 1),
            0,
            1,
            0,
            u8::try_from(set.len()).unwrap(),
        ]);
        config.extend_from_slice(set);
    }
    atom(*b"hvcC", &config)
}

fn packet(width: u8, units: &[&[u8]]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for unit in units {
        let length = u32::try_from(unit.len()).unwrap().to_be_bytes();
        bytes.extend_from_slice(&length[4 - usize::from(width)..]);
        bytes.extend_from_slice(unit);
    }
    bytes
}

fn strip(atoms: &[u8], frames: &[Vec<u8>]) -> Strip {
    let mut strip = Strip::video(1000, vec![100; frames.len()])
        .with_size(32, 32)
        .with_codec(*b"hev1", atoms);
    for (sample, bytes) in strip.samples.iter_mut().zip(frames) {
        sample.body.clone_from(bytes);
    }
    strip
}

#[test]
fn configuration_and_in_band_sets_with_each_length_width() {
    for width in 1..=4 {
        let config = setup(width, &[VPS, SPS, PPS]);
        let in_band = packet(width, &[VPS, SPS, PPS, IDR]);
        let picture = packet(width, &[IDR]);
        for video in [
            strip(&config, std::slice::from_ref(&picture)),
            strip(&setup(width, &[]), std::slice::from_ref(&in_band)),
            strip(&setup(width, &[]), &[in_band, picture]).with_keys(&[0, 1]),
        ] {
            let time = if video.samples.len() == 1 { 0 } else { 100 };
            let film = open(video);
            let image = take(film.thumbnail().at(millis(time))).unwrap();
            assert_eq!(at(&image), millis(time));
            let pixels = Pixels::of(image.bytes());
            assert_eq!(pixels.size, (16, 4));
            assert_eq!(pixels.at((11, 2)), [0; 3]);
            assert_eq!(pixels.at((12, 2)), [255; 3]);
        }
    }
}

#[test]
fn a_seek_keeps_in_band_replacements_without_decoding_prior_pictures() {
    let mut square = SPS.to_vec();
    square[26..28].copy_from_slice(&[0xf0, 0x16]);
    for width in 1..=4 {
        for initial in [&[VPS, SPS, PPS][..], &[]] {
            let config = setup(width, initial);
            for prior in [IDR, &IDR[..3]] {
                let first = packet(width, &[VPS, &square, PPS, prior]);
                let second = packet(width, &[IDR]);
                let film = open(strip(&config, &[first, second]).with_keys(&[0, 1]));
                let image = take(film.thumbnail().at(millis(150))).unwrap();
                assert_eq!(at(&image), millis(100));
                assert_eq!((image.width(), image.height()), (16, 8));
            }
        }
    }
}

/// Exercise the same access units under both container readers.
fn as_matroska(film: &Film) -> Film {
    let mut bytes = Vec::new();
    film.source
        .plan_as(Container::Matroska)
        .unwrap()
        .write(&mut bytes)
        .unwrap();
    Film::of(&Clip(bytes))
}

#[test]
fn a_seek_reads_replacements_after_a_bad_unit_or_a_superseded_set() {
    let mut square = SPS.to_vec();
    square[26..28].copy_from_slice(&[0xf0, 0x16]);
    for width in 1..=4 {
        let config = setup(width, &[VPS, SPS, PPS]);
        for samples in [
            [
                packet(width, &[&[0x4e, 0, 0x80], VPS, &square, PPS, IDR]),
                packet(width, &[IDR]),
            ],
            [
                packet(width, &[&PPS[..4], IDR]),
                packet(width, &[VPS, &square, PPS, IDR]),
            ],
        ] {
            let movie = open(strip(&config, &samples).with_keys(&[0, 1]));
            for film in [as_matroska(&movie), movie] {
                let image = take(film.thumbnail().at(millis(150))).unwrap();
                assert_eq!(at(&image), millis(100));
                assert_eq!((image.width(), image.height()), (16, 8));
            }
        }

        // Without a good replacement the damaged PPS must stay invalid.
        let samples = [packet(width, &[&PPS[..4], IDR]), packet(width, &[IDR])];
        let movie = open(strip(&config, &samples).with_keys(&[0, 1]));
        for film in [as_matroska(&movie), movie] {
            assert_eq!(
                refusal(film.thumbnail().at(millis(150))),
                Refusal::H265(Error::MissingPicture(0))
            );
        }
    }
}

#[test]
fn an_edit_can_start_on_a_discarded_picture() {
    let config = setup(4, &[VPS, SPS, PPS]);
    let mut reset = IDR.to_vec();
    reset[2] |= 0x40;
    let samples = [packet(4, &[IDR]), packet(4, &[IDR]), packet(4, &[&reset])];
    let movie = open(
        strip(&config, &samples)
            .with_keys(&[0, 1, 2])
            .with_edits(&[[200, 100, 0x1_0000]]),
    );
    let image = take(movie.thumbnail().at(millis(50))).unwrap();
    assert_eq!(at(&image), millis(0));
}

#[test]
fn the_next_random_access_picture_can_discard_a_queued_frame() {
    for width in 1..=4 {
        let config = setup(width, &[VPS, SPS, PPS]);
        let mut second = IDR.to_vec();
        second[2] |= 0x40;
        let frames = [packet(width, &[IDR]), packet(width, &[&second])];
        let movie = open(strip(&config, &frames).with_keys(&[0, 1]));
        for film in [as_matroska(&movie), movie] {
            assert_eq!(
                refusal(film.thumbnail().at(millis(50))),
                Refusal::EmptyFrame
            );
            let next = take(film.thumbnail().at(millis(150))).unwrap();
            assert_eq!(at(&next), millis(100));
        }
    }
}

#[test]
fn a_picture_with_output_disabled_does_not_replace_the_previous_one() {
    let mut pps = PPS.to_vec();
    pps[2] = 0xd1;
    for width in 1..=4 {
        let config = setup(width, &[VPS, SPS, &pps]);
        let samples = [0xaf, 0xad, 0xaf].map(|flags| {
            let mut idr = IDR.to_vec();
            idr[2..5].copy_from_slice(&[flags, 0x84, 0xf0]);
            packet(width, &[&idr])
        });
        let keys = open(strip(&config, &samples).with_keys(&[0, 2]));
        let image = take(keys.thumbnail().keyframe().at(millis(150))).unwrap();
        assert_eq!(at(&image), millis(0));
        assert_eq!(instead_of(&image), None);
        let movie = open(strip(&config, &samples).with_keys(&[0, 1, 2]));
        for film in [as_matroska(&movie), movie] {
            let first = take(film.thumbnail()).unwrap();
            let held = take(film.thumbnail().at(millis(150))).unwrap();
            assert_eq!(at(&held), millis(0));
            assert_eq!(first.bytes(), held.bytes());
            let last = take(film.thumbnail().at(millis(250))).unwrap();
            assert_eq!(at(&last), millis(200));
            if matches!(film.source.stored(), Stored::Matroska(_)) {
                for fragments in [None, Some(millis(100))] {
                    let mut bytes = Vec::new();
                    film.source
                        .range(millis(100)..millis(200))
                        .plan_as(Container::Mp4 { fragments })
                        .unwrap()
                        .write(&mut bytes)
                        .unwrap();
                    let cut = Film::of(&Clip(bytes));
                    let still = take(cut.thumbnail().at(millis(50))).unwrap();
                    assert_eq!(first.bytes(), still.bytes());
                }
            }
        }
    }
}

#[test]
fn a_whole_copy_retains_a_hidden_reset_that_discards_pending_output() {
    let mut pps = PPS.to_vec();
    pps[2] = 0xd1;
    let config = setup(4, &[VPS, SPS, &pps]);
    let samples = [0xaf, 0xaf, 0xed].map(|flags| {
        let mut idr = IDR.to_vec();
        idr[2..5].copy_from_slice(&[flags, 0x84, 0xf0]);
        packet(4, &[&idr])
    });
    let movie = open(strip(&config, &samples).with_keys(&[0, 1, 2]));
    for film in [as_matroska(&movie), movie] {
        let image = take(film.thumbnail().at(millis(250))).unwrap();
        assert_eq!(at(&image), millis(0));
    }
}

#[test]
fn a_whole_remux_keeps_the_last_picture_until_the_hidden_sample_ends() {
    let mut pps = PPS.to_vec();
    pps[2] = 0xd1;
    let config = setup(4, &[VPS, SPS, &pps]);
    let samples = [0xaf, 0xad].map(|flags| {
        let mut idr = IDR.to_vec();
        idr[2..5].copy_from_slice(&[flags, 0x84, 0xf0]);
        packet(4, &[&idr])
    });
    let movie = open(strip(&config, &samples).with_keys(&[0, 1]));
    let copy = as_matroska(&movie);
    let image = take(copy.thumbnail().at(millis(150))).unwrap();
    assert_eq!(at(&image), millis(0));
}

#[test]
fn a_copy_preserves_the_setup_in_force_at_a_later_sync_sample() {
    let mut square = SPS.to_vec();
    square[26..28].copy_from_slice(&[0xf0, 0x16]);
    for width in 1..=4 {
        for initial in [&[VPS, SPS, PPS][..], &[]] {
            let config = setup(width, initial);
            let samples = [
                packet(width, &[VPS, &square, PPS, IDR]),
                packet(width, &[IDR]),
            ];
            // Construct the source independently, including tracks with no
            // arrays in CodecPrivate and all parameter sets in the first block.
            let size = [element(&[0xb0], &[32]), element(&[0xba], &[32])].concat();
            let track = [
                entry(1, "V_MPEGH/ISO/HEVC"),
                element(&[0x63, 0xa2], &config[8..]),
                element(&[0xe0], &size),
                element(&[0x23, 0xe3, 0x83], &100_000_000_u32.to_be_bytes()),
            ]
            .concat();
            let mut cluster = element(&[0xe7], &[0]);
            for (time, data) in [0, 100].into_iter().zip(&samples) {
                let block = [&[0x81, 0, time, 0x80][..], data].concat();
                cluster.extend(element(&[0xa3], &block));
            }
            let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &cluster);
            let source = Film::of(&matroska_with("matroska", &[track], &cluster));
            let movie = open(strip(&config, &samples).with_keys(&[0, 1]));
            for source in [movie, source] {
                for container in [
                    Container::Matroska,
                    Container::Mp4 { fragments: None },
                    Container::Mp4 {
                        fragments: Some(millis(100)),
                    },
                ] {
                    let mut bytes = Vec::new();
                    source
                        .source
                        .range(millis(100)..)
                        .plan_as(container)
                        .unwrap()
                        .write(&mut bytes)
                        .unwrap();
                    assert!(
                        bytes.windows(square.len()).any(|bytes| bytes == square),
                        "{width}: {container:?} missing replacement SPS"
                    );
                    let film = Film::of(&Clip(bytes));
                    let image = take(film.thumbnail()).unwrap();
                    assert_eq!(
                        (image.width(), image.height()),
                        (16, 8),
                        "width {width}, {container:?}"
                    );
                }
            }
        }
    }
}

/// A hidden IDR supplies the PPS and starts decoding. Giving it a
/// presentation time before the cut cannot discard that dependency.
#[test]
fn an_invisible_sync_sample_stays_in_the_decode_span() {
    let mut pps = PPS.to_vec();
    pps[2] = 0xd1;
    let mut hidden = IDR.to_vec();
    hidden[2..5].copy_from_slice(&[0xad, 0x84, 0xf0]);
    let mut shown = IDR.to_vec();
    shown[2..5].copy_from_slice(&[0xaf, 0x84, 0xf0]);
    let first = packet(4, &[VPS, SPS, &pps, &hidden]);
    let config = setup(4, &[]);
    let movie = open(strip(&config, &[first.clone(), packet(4, &[&shown])]).with_keys(&[0]));
    let matroska = as_matroska(&movie);
    for (source, from) in [(movie, 100), (matroska, 0)] {
        for output in [
            Container::Mp4 { fragments: None },
            Container::Mp4 {
                fragments: Some(millis(100)),
            },
            Container::Matroska,
        ] {
            let mut bytes = Vec::new();
            source
                .source
                .range(millis(from)..)
                .plan_as(output)
                .unwrap()
                .write(&mut bytes)
                .unwrap();
            assert!(
                bytes.windows(first.len()).any(|data| data == first),
                "from {from} to {output:?}"
            );
            let result = Film::of(&Clip(bytes));
            let image = take(result.thumbnail().at(millis(50))).unwrap();
            assert_eq!((image.width(), image.height()), (16, 4));
        }
    }
}

#[test]
fn an_empty_hev1_record_requires_the_chain_used_by_the_first_retained_slice() {
    for width in 1..=4 {
        let config = setup(width, &[]);
        let valid = packet(width, &[VPS, SPS, PPS, IDR]);
        for first in [
            packet(width, &[IDR, VPS, SPS, PPS]),
            packet(width, &[VPS, SPS, IDR]),
            packet(width, &[VPS, PPS, IDR]),
            packet(width, &[SPS, PPS, IDR]),
            packet(width, &[VPS, SPS, &PPS[..4], IDR]),
            valid[..valid.len() - 1].to_vec(),
        ] {
            let movie = open(strip(&config, &[first, valid.clone()]).with_keys(&[0, 1]));
            assert!(matches!(
                movie.source.plan_as(Container::Matroska),
                Err(media::Error {
                    kind: media::ErrorKind::Refused {
                        reason: Refusal::Setup(_),
                        ..
                    },
                    ..
                })
            ));
            let mut cut = Vec::new();
            movie
                .source
                .range(millis(100)..)
                .plan_as(Container::Matroska)
                .unwrap()
                .write(&mut cut)
                .unwrap();
            let film = Film::of(&Clip(cut));
            let image = take(film.thumbnail()).unwrap();
            assert_eq!((image.width(), image.height()), (16, 4));
        }
    }
}

fn before_new_sequence(film: &Film, prior: &[u8]) {
    let mut containers = vec![Container::Matroska];
    if matches!(film.source.stored(), Stored::Mp4(_)) {
        containers.extend([
            Container::Mp4 { fragments: None },
            Container::Mp4 {
                fragments: Some(millis(100)),
            },
        ]);
    }
    for container in containers {
        let mut bytes = Vec::new();
        film.source
            .range(..millis(1000))
            .plan_as(container)
            .unwrap()
            .write(&mut bytes)
            .unwrap();
        let shortened = Film::of(&Clip(bytes));
        let held = take(shortened.thumbnail().at(millis(950))).unwrap();
        assert_eq!(at(&held), millis(800));
        assert_eq!(held.bytes(), prior);
        assert!(matches!(
            take(shortened.thumbnail().at(millis(1050))),
            Err(media::ErrorKind::PastEnd { .. })
        ));
    }
}

#[test]
fn a_matroska_seek_checks_the_in_band_sets_of_the_same_track() {
    let config = setup(4, &[VPS, SPS, PPS]);
    let size = [element(&[0xb0], &[32]), element(&[0xba], &[32])].concat();
    let mut square = SPS.to_vec();
    square[26..28].copy_from_slice(&[0xf0, 0x16]);

    // Store the three common length bytes in the track. Decoding the
    // damaged first IDR would fail, but its parameter sets are intact.
    let fields = [
        element(&[0x42, 0x54], &[3]),
        element(&[0x42, 0x55], &[0; 3]),
    ]
    .concat();
    let compression = element(&[0x50, 0x34], &fields);
    let track = [
        entry(1, "V_MPEGH/ISO/HEVC"),
        element(&[0x63, 0xa2], &config[8..]),
        element(&[0xe0], &size),
        element(&[0x23, 0xe3, 0x83], &100_000_000_u32.to_be_bytes()),
        element(&[0x6d, 0x80], &element(&[0x62, 0x40], &compression)),
    ]
    .concat();
    let mut cluster = element(&[0xe7], &[0]);
    for (time, data) in [
        (0, packet(4, &[&square, PPS, &IDR[..3]])),
        (100, packet(4, &[IDR])),
    ] {
        let payload = data.strip_prefix(&[0; 3]).unwrap();
        let block = [&[0x81, 0, time, 0x80][..], payload].concat();
        cluster.extend(element(&[0xa3], &block));
    }
    let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &cluster);
    let film = Film::of(&matroska_with("matroska", &[track], &cluster));
    let image = take(film.thumbnail().at(millis(150))).unwrap();
    assert_eq!(at(&image), millis(100));
    assert_eq!((image.width(), image.height()), (16, 8));
}

#[test]
fn a_new_setup_replaces_the_parameter_sets_and_unit_width() {
    let first = strip(&setup(1, &[VPS, SPS, PPS]), &[packet(1, &[IDR])]);
    let last = |sets: &[&[u8]]| strip(&setup(4, sets), &[packet(4, &[IDR])]).with_keys(&[]);
    let film = open(first.clone().followed_by(last(&[PPS, SPS, VPS])));
    let one = take(film.thumbnail()).unwrap();
    let two = take(film.thumbnail().at(millis(150))).unwrap();
    assert_eq!(at(&two), millis(100));
    assert_eq!(one.bytes(), two.bytes());

    let film = open(first.followed_by(last(&[VPS, SPS])));
    assert_eq!(
        refusal(film.thumbnail().at(millis(150))),
        Refusal::H265(Error::MissingPicture(0))
    );
}

#[test]
fn the_container_can_override_the_streams_pixel_shape_or_window() {
    let config = setup(2, &[VPS, SPS, PPS]);
    let square = atom(*b"pasp", &words(&[1, 1]));
    let frame = packet(2, &[IDR]);
    let atoms = [config, square].concat();
    let film = open(strip(&atoms, std::slice::from_ref(&frame)));
    let image = take(film.thumbnail()).unwrap();
    assert_eq!((image.width(), image.height()), (16, 8));

    for (width, expected) in [(16, (16, 32)), (32, (32, 32)), (33, (16, 8))] {
        let crop = atom(*b"clap", &words(&[width, 1, 32, 1, 0, 1, 0, 1]));
        let film = open(strip(
            &[atoms.clone(), crop].concat(),
            std::slice::from_ref(&frame),
        ));
        let image = take(film.thumbnail()).unwrap();
        assert_eq!((image.width(), image.height()), expected);
    }
}

#[test]
fn a_packet_must_show_one_picture_and_have_a_usable_configuration() {
    let reason = |atoms: &[u8], bytes: Vec<u8>| refusal(open(strip(atoms, &[bytes])).thumbnail());
    let setup = setup(1, &[VPS, SPS, PPS]);
    let picture = || packet(1, &[IDR]);
    assert!(matches!(reason(&[], picture()), Refusal::Setup(_)));
    assert_eq!(
        reason(&atom(*b"hvcC", &[1]), picture()),
        Refusal::H265(Error::Short)
    );
    assert_eq!(reason(&setup, vec![10, 40, 1]), Refusal::H265(Error::Short));
    assert_eq!(reason(&setup, packet(1, &[PPS])), Refusal::EmptyFrame);
    assert_eq!(
        reason(&setup, packet(1, &[IDR, IDR])),
        Refusal::SeveralImages
    );
    for tag in [*b"dvh1", *b"dvhe"] {
        let film = open(strip(&[], &[picture()]).with_codec(tag, &setup));
        assert!(matches!(refusal(film.thumbnail()), Refusal::Undecoded(_)));
    }
    for tag in [*b"dvcC", *b"dvvC"] {
        for data in [&[1, 0, 10, 1, 0][..], &[1, 0, 10, 1], &[1, 0, 20]] {
            let dolby = atom(tag, data);
            assert_eq!(
                reason(&[setup.clone(), dolby].concat(), picture()),
                Refusal::Undecoded("Dolby Vision".into())
            );
        }
    }
}

#[test]
fn matroska_cannot_present_a_dolby_only_track_as_ordinary_hevc() {
    let config = setup(1, &[VPS, SPS, PPS]);
    let size = [element(&[0xb0], &[32]), element(&[0xba], &[32])].concat();
    let block = [&[0x81, 0, 0, 0x80][..], &packet(1, &[IDR])].concat();
    let content = [element(&[0xe7], &[0]), element(&[0xa3], &block)].concat();
    let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &content);
    let movie = |data: &[u8]| {
        let fields = [
            element(&[0x41, 0xe7], b"dvcC"),
            element(&[0x41, 0xed], data),
        ]
        .concat();
        let track = [
            entry(1, "V_MPEGH/ISO/HEVC"),
            element(&[0x63, 0xa2], &config[8..]),
            element(&[0xe0], &size),
            element(&[0x41, 0xe4], &fields),
        ]
        .concat();
        Film::of(&matroska_with("matroska", &[track], &cluster))
    };
    for data in [&[1, 0, 10, 0x35, 0][..], &[1, 0, 10, 1], &[1, 0, 20]] {
        assert_eq!(
            refusal(movie(data).thumbnail()),
            Refusal::Undecoded("Dolby Vision".into())
        );
    }
    assert!(take(movie(&[1, 0, 14, 0x35, 0x60]).thumbnail()).is_ok());
}

// RGB from the independent FFmpeg and zscale reference in thumbcheck.py,
// in presentation order. This point differs by at least 13 levels in one
// or more channels for every pair of frames.
const AT_76_42: [[u8; 3]; 20] = [
    [152, 152, 221],
    [115, 136, 191],
    [16, 120, 211],
    [48, 147, 228],
    [63, 103, 231],
    [52, 119, 219],
    [25, 97, 194],
    [45, 108, 179],
    [0, 92, 119],
    [111, 109, 177],
    [100, 168, 185],
    [144, 165, 218],
    [126, 158, 218],
    [98, 137, 198],
    [103, 115, 220],
    [88, 143, 171],
    [125, 95, 181],
    [146, 115, 196],
    [188, 82, 207],
    [212, 92, 217],
];

#[track_caller]
fn check(film: &Film, time: u64, index: usize) -> Vec<u8> {
    let picture = take(film.thumbnail().at(millis(time + 50))).unwrap();
    assert_eq!(at(&picture), millis(time));
    assert_eq!(picture.caveats(), &[]);
    let pixels = Pixels::of(picture.bytes());
    assert_eq!(pixels.size, (112, 64));
    let rgb = pixels.at((76, 42));
    let expected = AT_76_42[index];
    assert!(
        rgb.into_iter()
            .zip(expected)
            .all(|(a, b)| a.abs_diff(b) <= 1),
        "{index} {rgb:?} {expected:?}"
    );
    picture.bytes().to_vec()
}

#[test]
fn a_sync_mark_cannot_make_a_leading_picture_independent() {
    let path = [&TABLES[..], &[b"stss"]].concat();
    let marked = Clip::load("turn.mp4").rewrite(&path, |keys| {
        assert_eq!(&keys[8..], words(&[1, 10]));
        keys[12..].copy_from_slice(&11_u32.to_be_bytes());
    });
    check(&Film::of(&marked), 900, 9);
}

#[test]
fn open_gop_in_mp4_fragments_and_matroska() {
    let film = Film::load("turn.mp4");
    let copies = [
        Container::Matroska,
        Container::Mp4 {
            fragments: Some(millis(0)),
        },
    ]
    .map(|format| {
        let plan = film.source.plan_as(format).unwrap();
        let mut bytes = Vec::new();
        plan.write(&mut bytes).unwrap();
        Film::of(&Clip(bytes))
    });
    for index in 0..20 {
        let time = u64::try_from(index).unwrap() * 100;
        let expected = check(&film, time, index);
        for copy in &copies {
            assert_eq!(check(copy, time, index), expected);
        }
    }
    for film in [&film, &copies[0], &copies[1]] {
        for (time, key) in [(950, 0), (1250, 1000)] {
            let shot = take(film.thumbnail().at(millis(time)).keyframe()).unwrap();
            assert_eq!(
                (at(&shot), instead_of(&shot)),
                (millis(key), Some(millis(time)))
            );
            assert_eq!(
                shot.bytes(),
                take(film.thumbnail().at(millis(key))).unwrap().bytes()
            );
        }
    }
}

#[test]
fn a_broken_link_in_the_middle_suppresses_its_leading_picture() {
    let mut clip = Clip::load("turn.mp4");
    assert_eq!(clip.0[4116], 0x2a);
    clip.0[4116] = 0x20; // BLA_W_LP in place of the second CRA
    let original = Film::of(&clip);
    let mut bytes = Vec::new();
    original
        .source
        .plan_as(Container::Matroska)
        .unwrap()
        .write(&mut bytes)
        .unwrap();
    for film in [original, Film::of(&Clip(bytes))] {
        let prior = check(&film, 800, 8);
        let held = take(film.thumbnail().at(millis(950))).unwrap();
        assert_eq!(at(&held), millis(800));
        assert_eq!(held.bytes(), prior);
        check(&film, 1000, 10);
        before_new_sequence(&film, &prior);
    }
}

/// Either start on the second random access picture or end the preceding
/// sequence immediately before it. Include many prefix units before the CRA.
fn cut(stripped: bool, after_eos: bool) -> Film {
    let clip = Clip::load("turn.mp4");
    let film = Film::of(&clip);
    let Stored::Mp4(stored) = film.source.stored() else {
        panic!("an MP4")
    };
    let config = stored.tracks[0].entries[0].get(Code::HVCC).unwrap();
    let setup = media_h265::Setup::new(config).unwrap();
    let sets = media_h265::Sets::from_setup(&setup).unwrap();
    let mut continuous = media_h265::Decoder::new(sets, 16 << 20);
    let size = [element(&[0xb0], &[112]), element(&[0xba], &[64])].concat();
    let mut track = [
        entry(1, "V_MPEGH/ISO/HEVC"),
        element(&[0x63, 0xa2], config),
        element(&[0xe0], &size),
        element(&[0x23, 0xe3, 0x83], &100_000_000_u32.to_be_bytes()),
    ]
    .concat();
    if stripped {
        let fields = [element(&[0x42, 0x54], &[3]), element(&[0x42, 0x55], &[0])].concat();
        let compression = element(&[0x50, 0x34], &fields);
        track.extend(element(
            &[0x6d, 0x80],
            &element(&[0x62, 0x40], &compression),
        ));
    }
    let mut cluster = element(&[0xe7], &[0]);
    let samples = stored.samples.iter().flat_map(|s| s.packets());
    let times = [
        0_i16, 4, 2, 1, 3, 8, 6, 5, 7, 10, 9, 14, 12, 11, 13, 18, 16, 15, 17, 19,
    ];
    for (sample, time) in samples.zip(times) {
        if !after_eos && time < 9 {
            continue;
        }
        let range = sample.payload.ranges().next().unwrap();
        let place = |n| usize::try_from(n).unwrap();
        let mut data = Vec::new();
        if time == 10 {
            data.extend(packet(4, &[&[78, 1, 128]]).repeat(65));
        }
        data.extend_from_slice(&clip.0[place(range.start)..place(range.end)]);
        if time == 7 {
            data.extend(packet(4, &[&[72, 1, 128]]));
        }
        for unit in media_h265::Units::sized(&data, setup.size_len) {
            continuous
                .push(&unit.unwrap(), Some(i64::from(time)))
                .unwrap();
        }
        let data = if stripped {
            data.strip_prefix(&[0]).unwrap()
        } else {
            &data
        };
        let [hi, lo] = ((time - if after_eos { 0 } else { 10 }) * 100).to_be_bytes();
        let flags = if sample.key { 0x80 } else { 0 };
        let block = [&[0x81, hi, lo, flags][..], data].concat();
        cluster.extend(element(&[0xa3], &block));
    }
    let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &cluster);
    continuous.finish().unwrap();
    let displayed = std::iter::from_fn(|| continuous.next_picture())
        .map(|picture| picture.time.unwrap())
        .collect::<Vec<_>>();
    let mut expected = if after_eos {
        (0..=6).collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    expected.extend(10..20);
    assert_eq!(displayed, expected);
    Film::of(&matroska_with("matroska", &[track], &cluster))
}

#[test]
fn a_cut_ignores_the_undecodable_leading_picture() {
    for stripped in [false, true] {
        let film = cut(stripped, false);
        check(&film, 0, 10);
        check(&film, 100, 11);
        check(&film, 900, 19);
        let film = cut(stripped, true);
        // The CRA after EOS discards delayed pictures 7 and 8 (C.5.2.2).
        // Picture 9 is a skipped RASL. The preceding BLA case flushes instead.
        let prior = check(&film, 600, 6);
        for time in [750, 850, 950] {
            let held = take(film.thumbnail().at(millis(time))).unwrap();
            assert_eq!(at(&held), millis(600));
            assert_eq!(held.bytes(), prior);
        }
        check(&film, 1000, 10);

        // Ending the file before that CRA releases the old queue at EOF.
        let final_frame = check(&Film::load("turn.mp4"), 800, 8);
        before_new_sequence(&film, &final_frame);
    }
}
