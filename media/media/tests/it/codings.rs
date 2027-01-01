//! What becomes of codecs and pictures when an MP4 file is made a Matroska one.
//!
//! The setups are put together by hand from the specifications of the codecs. The names, and which setup goes
//! with which, are those of the codec mappings of Matroska.

use media::media_matroska::{
    Audio, Color, ColorRange, Crop, Display, Gamut, Luminance, Projection, Unit, Video,
};
use media::{Caveat, ErrorKind, Refusal};

use crate::clip::{atom, words};
use crate::cut::Made;
use crate::movie::{Movie, Sample, Strip};

/// Two channels, 48,000 samples a second, 312 of which come before the first that is heard.
pub(crate) const OPUS: &[u8] = b"\0\x02\x01\x38\0\0\xBB\x80\0\0\0";

/// 10 bits, 4:2:0, and the colors of UHD television with a PQ curve, for all values.
pub(crate) const VP9: &[u8] = b"\x01\0\0\0\x02\x33\xA3\x09\x10\x09\0\0";

pub(crate) fn video(codec: [u8; 4], atoms: &[u8]) -> Strip {
    Strip::video(1000, [40; 3]).with_codec(codec, atoms)
}

/// Frames of 1024 samples that start with `head`.
pub(crate) fn sound(codec: [u8; 4], atoms: &[u8], head: [u8; 4]) -> Strip {
    let samples = (0..3).map(|id| {
        let mut sample = Sample::new(id, 1024, 20);
        sample.body[..4].copy_from_slice(&head);
        sample
    });
    Strip::sound(codec, 48_000, samples.collect()).with_codec(codec, atoms)
}

/// `esds` for a codec with this number, with what its decoder needs.
pub(crate) fn esds(object: u8, setup: &[u8]) -> Vec<u8> {
    let part = |tag: u8, body: Vec<u8>| {
        let size = u8::try_from(body.len()).expect("small");
        [vec![tag, size], body].concat()
    };
    let setup = if setup.is_empty() {
        Vec::new()
    } else {
        part(5, setup.to_vec())
    };
    let stream = if object == 0x40 { 0x15 } else { 0 };
    let decoder = part(4, [&[object, stream][..], &[0; 11], &setup].concat());
    atom(
        *b"esds",
        &[&[0; 4][..], &part(3, [vec![0, 1, 0], decoder].concat())].concat(),
    )
}

fn convert(strip: Strip) -> Result<Made, ErrorKind> {
    convert_to("new.mkv", strip)
}

fn convert_to(name: &str, strip: Strip) -> Result<Made, ErrorKind> {
    Made::try_to(name, &Movie::new(1000, [strip]).clip(), |source| {
        source.keep([0])
    })
}

fn refusal(made: Result<Made, ErrorKind>) -> Refusal {
    match made.map(|made| made.plan.to_string()) {
        Err(ErrorKind::Refused {
            track: Some(0),
            reason,
        }) => reason,
        other => panic!("{other:?}"),
    }
}

/// The blocks before the first frame of FLAC.
pub(crate) fn flac() -> Vec<u8> {
    // Blocks of 4096 samples, 44.1 kHz, 2 channels, 24 bits, and an unknown length.
    let rate = 44_100_u32 << 12 | 1 << 9 | 23 << 4;
    let info = [
        &[0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0][..],
        &words(&[rate, 0]),
        &[0; 16],
    ]
    .concat();
    [&[0x80, 0, 0, 34][..], &info].concat()
}

/// Channels, and samples in a second as they are stored and as they come out.
fn heard(channels: u32, rate: f64, output: f64) -> Audio {
    let mut audio = Audio::new(rate, channels);
    audio.output_rate = output;
    audio
}

#[test]
fn pictures_keep_what_their_decoder_needs() {
    let avc = [&[1, 66, 0, 30, 0xFF, 0xE1, 0, 2, 0x67, 66, 1, 0, 1, 0x68][..]].concat();
    let mut hevc = vec![0; 23];
    hevc[0] = 1;
    hevc[22] = 1;
    hevc.extend([0x20, 0, 1, 0, 1, 0x40]);
    let av1 = [0x81, 0, 0x0C, 0];
    // Profile 2, level 5.1, 10 bits, and samples of color where MPEG-2 has them.
    let facts = [1, 1, 2, 2, 1, 51, 3, 1, 10, 4, 1, 1];
    let cases: [(Strip, &str, Option<&[u8]>); 7] = [
        (
            video(*b"avc1", &atom(*b"avcC", &avc)),
            "V_MPEG4/ISO/AVC",
            Some(&avc),
        ),
        (
            video(*b"avc3", &atom(*b"avcC", &avc)),
            "V_MPEG4/ISO/AVC",
            Some(&avc),
        ),
        (
            video(*b"hvc1", &atom(*b"hvcC", &hevc)),
            "V_MPEGH/ISO/HEVC",
            Some(&hevc),
        ),
        (video(*b"av01", &atom(*b"av1C", &av1)), "V_AV1", Some(&av1)),
        (video(*b"vp09", &atom(*b"vpcC", VP9)), "V_VP9", Some(&facts)),
        (video(*b"vp09", &[]), "V_VP9", None),
        (video(*b"vp08", &atom(*b"vpcC", VP9)), "V_VP8", None),
    ];
    for (strip, codec, setup) in cases {
        let made = convert(strip).expect("it can be made");
        let track = &made.matroska()[0];
        assert_eq!((&track.codec[..], track.private.as_deref()), (codec, setup));
    }
}

#[test]
fn sound_keeps_what_its_decoder_needs() {
    let flac = flac();
    let head = b"OpusHead\x01\x02\x38\x01\x80\xBB\0\0\0\0\0";
    let mut deep = heard(2, 44_100.0, 44_100.0);
    deep.bit_depth = Some(24);
    let raw = [0x21; 4];
    let mpeg = |object, second| sound(*b"mp4a", &esds(object, &[]), [0xFF, second, 0x90, 0]);
    let aac = |setup: &[u8]| sound(*b"mp4a", &esds(0x40, setup), raw);
    let high = [0x2B, 0x92, 0x08, 0];
    let cases = [
        (
            aac(&[0x12, 0x10]),
            "A_AAC",
            vec![0x12, 0x10],
            heard(2, 44_100.0, 44_100.0),
        ),
        // Half the rate is stored. The second also stores one channel for both.
        (
            aac(&high),
            "A_AAC",
            high.to_vec(),
            heard(2, 22_050.0, 44_100.0),
        ),
        (
            aac(&[0xEB, 0x8A, 0x08, 0]),
            "A_AAC",
            vec![0xEB, 0x8A, 0x08, 0],
            heard(2, 22_050.0, 44_100.0),
        ),
        // The same, said after everything else, for decoders that do not know it.
        (
            aac(&[0x13, 0x90, 0x56, 0xE5, 0xA0]),
            "A_AAC",
            vec![0x13, 0x90, 0x56, 0xE5, 0xA0],
            heard(2, 22_050.0, 44_100.0),
        ),
        // Said to be absent.
        (
            aac(&[0x11, 0x88, 0x56, 0xE5, 0]),
            "A_AAC",
            vec![0x11, 0x88, 0x56, 0xE5, 0],
            heard(1, 48_000.0, 48_000.0),
        ),
        (
            mpeg(0x6B, 0xFB),
            "A_MPEG/L3",
            vec![],
            heard(2, 48_000.0, 48_000.0),
        ),
        (
            mpeg(0x69, 0xF3),
            "A_MPEG/L3",
            vec![],
            heard(2, 48_000.0, 48_000.0),
        ),
        (
            mpeg(0x6B, 0xFD),
            "A_MPEG/L2",
            vec![],
            heard(2, 48_000.0, 48_000.0),
        ),
        (
            sound(*b"Opus", &atom(*b"dOps", OPUS), raw),
            "A_OPUS",
            head.to_vec(),
            heard(2, 48_000.0, 48_000.0),
        ),
        (
            sound(
                *b"fLaC",
                &atom(*b"dfLa", &[&[0; 4], &flac[..]].concat()),
                raw,
            ),
            "A_FLAC",
            [b"fLaC", &flac[..]].concat(),
            deep,
        ),
        // Three channels in front, two behind, and one for low frequencies.
        (
            sound(*b"ac-3", &atom(*b"dac3", &[0x10, 0x3D, 0xE0]), raw),
            "A_AC3",
            vec![],
            heard(6, 48_000.0, 48_000.0),
        ),
        (
            sound(*b"ec-3", &atom(*b"dec3", &[0, 0, 0x20, 0x0F, 0]), raw),
            "A_EAC3",
            vec![],
            heard(6, 48_000.0, 48_000.0),
        ),
    ];
    for (strip, codec, setup, audio) in cases {
        let made = convert(strip).expect("it can be made");
        let track = &made.matroska()[0];
        assert_eq!(
            (&track.codec[..], track.private.clone().unwrap_or_default()),
            (codec, setup)
        );
        assert_eq!(track.audio, Some(audio), "{codec}");
    }
}

#[test]
fn setups_that_are_missing_or_damaged() {
    let raw = [0x21; 4];
    let cases = [
        video(*b"avc1", &[]),
        // No parameter sets, which are then between the frames.
        video(*b"avc3", &atom(*b"avcC", &[1, 66, 0, 30, 0xFF, 0xE0, 0])),
        video(*b"hev1", &atom(*b"hvcC", &[0; 23])),
        video(*b"av01", &atom(*b"av1C", &[0x81])),
        video(*b"av01", &atom(*b"av1C", &[0x82, 0, 0x0C, 0])),
        // Missing extension, forbidden bit and truncated unit after a complete one.
        video(*b"av01", &atom(*b"av1C", &[0x81, 0, 0x0C, 0, 0x0C])),
        video(*b"av01", &atom(*b"av1C", &[0x81, 0, 0x0C, 0, 0xAA, 0])),
        video(
            *b"av01",
            &atom(*b"av1C", &[0x81, 0, 0x0C, 0, 0x12, 0, 0x2A, 1]),
        ),
        sound(*b"mp4a", &esds(0x40, &[]), raw),
        sound(*b"mp4a", &esds(0x40, &[0x12]), raw),
        // The frames do not start like those of any layer.
        sound(*b"mp4a", &esds(0x6B, &[]), raw),
        sound(*b"mp4a", &esds(0x6B, &[]), [0xFF, 0xF9, 0, 0]),
        sound(*b"Opus", &atom(*b"dOps", &OPUS[..10]), raw),
        // More than two channels need a list of them.
        sound(
            *b"Opus",
            &atom(*b"dOps", &[OPUS[..10].to_vec(), vec![1, 1, 1, 0]].concat()),
            raw,
        ),
        sound(*b"fLaC", &atom(*b"dfLa", &[0; 30]), raw),
        sound(*b"ac-3", &atom(*b"dac3", &[0x10]), raw),
    ];
    for (at, strip) in cases.into_iter().enumerate() {
        let reason = refusal(convert(strip));
        assert!(matches!(reason, Refusal::Setup(_)), "{at}: {reason:?}");
    }
}

#[test]
fn what_can_not_be_moved_is_refused_by_name() {
    let raw = [0x21; 4];
    let refused = |strip| refusal(convert(strip)).to_string();
    assert_eq!(
        refused(Strip::pcm(100)),
        "PCM (sowt) can't be moved to another kind of file yet"
    );
    assert_eq!(
        refused(video(*b"dvh1", &[])),
        "Dolby Vision (dvh1) can't be moved to another kind of file yet"
    );
    assert_eq!(
        refused(video(*b"what", &[])),
        "what can't be moved to another kind of file yet"
    );
    // Only the kinds that WebM has.
    let to_webm = |strip| convert_to("new.webm", strip);
    to_webm(video(*b"vp08", &[])).expect("it can be made");
    to_webm(sound(*b"Opus", &atom(*b"dOps", OPUS), raw)).expect("it can be made");
    let aac = sound(*b"mp4a", &esds(0x40, &[0x12, 0x10]), raw);
    assert_eq!(refusal(to_webm(aac)).to_string(), "WebM has no AAC (mp4a)");
}

/// One in the file, and what a player is to do with it.
#[test]
fn pictures_look_the_same() {
    const ONE: i32 = 0x1_0000;

    let plain = Video::new(160, 90);
    let look = |atoms: &[u8], matrix: [i32; 4]| {
        let strip = video(*b"vp08", atoms).with_matrix(matrix);
        let made = convert(strip).expect("it can be made");
        assert_eq!(made.plan.caveats(), [], "all of it is there");
        made.matroska()[0].video.expect("it is video")
    };
    let upright = [ONE, 0, 0, ONE];
    assert_eq!(look(&[], upright), plain);
    // Programs write a matrix of zeros when they mean none.
    assert_eq!(look(&[], [0; 4]), plain);

    let shown = |width, height| {
        let unit = Unit::Pixels;
        Some(Display {
            width,
            height,
            unit,
        })
    };
    let aspect = |across, down| look(&atom(*b"pasp", &words(&[across, down])), upright).display;
    assert_eq!(aspect(1, 1), None);
    assert_eq!(aspect(4, 3), shown(213, 90));
    assert_eq!(aspect(3, 4), shown(160, 120));

    // 150 by 80 pixels, 2 to the left of the middle and 1 below.
    let clap = words(&[150, 1, 80, 1, (-2_i32).cast_unsigned(), 1, 1, 1]);
    let crop = Crop {
        top: 6,
        bottom: 4,
        left: 3,
        right: 7,
    };
    let mut cropped = plain;
    cropped.crop = crop;
    // The track says 160 by 90, which is what `pasp` is for.
    let atoms = [atom(*b"clap", &clap), atom(*b"pasp", &words(&[1, 1]))].concat();
    assert_eq!(look(&atoms, upright), cropped);

    let turned = |matrix| {
        let turn = look(&[], matrix).projection.expect("it is turned");
        assert_eq!(turn, {
            let mut same = Projection::default();
            (same.yaw, same.roll) = (turn.yaw, turn.roll);
            same
        });
        (turn.yaw, turn.roll)
    };
    // As ffmpeg reads both: a quarter to the right, half a turn, a quarter to the left, and a mirror.
    assert_eq!(turned([0, ONE, -ONE, 0]), (0.0, -90.0));
    assert_eq!(turned([-ONE, 0, 0, -ONE]), (0.0, 180.0));
    assert_eq!(turned([0, -ONE, ONE, 0]), (0.0, 90.0));
    assert_eq!(turned([-ONE, 0, 0, ONE]), (180.0, 0.0));
    for matrix in [[ONE, ONE, -ONE, ONE], [2 * ONE, 0, 0, ONE], [ONE, 0, 0, 0]] {
        let refused = refusal(convert(video(*b"vp08", &[]).with_matrix(matrix)));
        assert_eq!(refused, Refusal::Placement);
    }
}

#[test]
fn colors_are_kept() {
    let colors = |strip| {
        let made = convert(strip).expect("it can be made");
        assert_eq!(made.plan.caveats(), []);
        made.matroska()[0].video.expect("it is video").color
    };
    let nclx = |flags| {
        atom(
            *b"colr",
            &[b"nclx\0\x09\0\x10\0\x09", &[flags][..]].concat(),
        )
    };
    let full = Color::new(9, 16, 9, ColorRange::Full);
    let limited = Color::new(9, 16, 9, ColorRange::Limited);
    assert_eq!(colors(video(*b"vp08", &nclx(0x80))), Some(full));
    assert_eq!(colors(video(*b"vp08", &nclx(0))), Some(limited));
    // VP9 has them in its setup, but what holds for the whole picture comes first.
    let vpcc = atom(*b"vpcC", VP9);
    assert_eq!(colors(video(*b"vp09", &vpcc)), Some(full));
    assert_eq!(
        colors(video(*b"vp09", &[vpcc, nclx(0)].concat())),
        Some(limited)
    );

    // Green, blue, red and white of P3, up to 1000 candelas and down to 0.005.
    let points = [
        13_250, 34_500, 7500, 3000, 34_000, 16_000, 15_635, 16_450_u16,
    ];
    let points = points.map(u16::to_be_bytes).concat();
    let mdcv = atom(*b"mdcv", &[points, words(&[10_000_000, 50])].concat());
    let clli = atom(*b"clli", &[3, 0xE8, 0, 0]);
    let mut bright = Color::new(2, 2, 2, ColorRange::Unspecified);
    bright.gamut = Some(Gamut {
        red: [0.68, 0.32],
        green: [0.265, 0.69],
        blue: [0.15, 0.06],
        white: [0.3127, 0.329],
    });
    bright.luminance = Some(Luminance {
        min: 0.005,
        max: 1000.0,
    });
    // Zero is for what is not known.
    bright.max_light = Some(1000);
    assert_eq!(
        colors(video(*b"vp08", &[mdcv, clli].concat())),
        Some(bright)
    );
}

/// What is left out of an entry has to be named.
#[test]
fn what_a_picture_loses_is_named() {
    let lost = |atoms: &[u8]| {
        let made = convert(video(*b"vp08", atoms)).expect("it can be made");
        let caveats = made.plan.caveats().iter();
        let names = caveats.map(|caveat| match caveat {
            Caveat::NotCopied { name, count: 1 } => name.clone(),
            other => panic!("{other:?}"),
        });
        names.collect::<Vec<_>>()
    };
    let profile = atom(*b"colr", b"profsome profile");
    let half = atom(*b"clap", &words(&[151, 1, 90, 1, 0, 1, 0, 1]));
    let both = [
        &profile[..],
        &half,
        &atom(*b"fiel", &[2, 9]),
        &atom(*b"what", &[]),
    ]
    .concat();
    assert_eq!(lost(&both), ["colr", "clap", "fiel", "what"]);
    // Only what is said twice, or by the frames, needs no word.
    let said = [atom(*b"btrt", &[0; 12]), atom(*b"fiel", &[1, 0])].concat();
    assert_eq!(lost(&said), [""; 0]);
    let twice = [
        atom(*b"pasp", &words(&[1, 1])),
        atom(*b"pasp", &words(&[2, 1])),
    ]
    .concat();
    assert_eq!(lost(&twice), ["pasp"]);
}
