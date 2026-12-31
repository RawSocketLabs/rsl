//! Files whose tracks were not in a Matroska file before.

use media_matroska::{
    Audio, Color, ColorRange, Crop, Display, DocType, Entry, Event, Gamut, Id, Index, Kind,
    Language, Luminance, NewTrack, Preface, Projection, Shape, Siting, Unit, Video, WriteError,
};
use media_types::{Discard, Packet, Payload};
use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;

use crate::build::*;
use crate::copy::{MS, segment};
use crate::index::{build, copy_all};
use crate::read::{Pick, Read};

/// A track for each of these kinds, whose frames all last 20 ms.
fn tracks(kinds: &[Kind]) -> Vec<Entry> {
    let made = (1..).zip(kinds).map(|(uid, &kind)| {
        let mut track = NewTrack::new(uid, kind, "TEST");
        track.frame = Some(20_000_000);
        Entry::new(&track).unwrap()
    });
    made.collect()
}

fn start(kinds: &[Kind]) -> Index {
    Index::new(Preface::new(DocType::Matroska, "test 1"), tracks(kinds)).unwrap()
}

fn packet(track: u32, pts: i64, key: bool, bytes: std::ops::Range<u64>) -> Packet {
    let payload = Payload::contiguous(bytes.start, bytes.end - bytes.start).unwrap();
    let mut packet = Packet::new(track, payload);
    packet.pts = Some(pts * MS);
    packet.key = key;
    packet
}

/// Everything that can be said of a track.
fn everything() -> NewTrack {
    let mut video = Video::new(1920, 1088);
    video.crop = Crop {
        top: 1,
        bottom: 7,
        left: 2,
        right: 3,
    };
    video.display = Some(Display {
        width: 4,
        height: 3,
        unit: Unit::AspectRatio,
    });
    let mut color = Color::new(9, 16, 0, ColorRange::Full);
    (color.across, color.down) = (Siting::First, Siting::Half);
    color.max_light = Some(1000);
    color.max_average_light = Some(400);
    color.gamut = Some(Gamut {
        red: [0.1, 0.2],
        green: [0.3, 0.4],
        blue: [0.5, 0.6],
        white: [0.7, 0.8],
    });
    color.luminance = Some(Luminance { min: 0.0, max: 1e3 });
    video.color = Some(color);
    let mut projection = Projection::default();
    projection.yaw = 180.0;
    projection.pitch = 45.0;
    projection.roll = -90.0;
    video.projection = Some(projection);
    let mut audio = Audio::new(24_000.0, 6);
    audio.output_rate = 48_000.0;
    audio.bit_depth = Some(24);

    let mut track = NewTrack::new(u64::MAX, Kind::Other(200), "V_TEST/Aa ~");
    track.setup = Some(vec![0, 1, 2]);
    track.name = Some("Näme".into());
    track.language = Language::Bcp47("pt-BR".into());
    track.enabled = false;
    track.default = false;
    track.forced = true;
    track.frame = Some(41_708_333);
    track.delay = 6_500_000;
    track.preroll = 80_000_000;
    track.video = Some(video);
    track.audio = Some(audio);
    track
}

#[test]
fn a_track_is_read_back_as_it_was_given() {
    let bare = NewTrack::new(7, Kind::Subtitle, "S_TEXT/UTF8");
    let given = [everything(), bare];
    let entries = given.iter().map(|track| Entry::new(track).unwrap());
    let preface = Preface::new(DocType::WebM, "test 1");
    let index = Index::new(preface, entries.collect()).unwrap();
    let file = build(&index.finish(), &[]);
    let events = Read::all(&file);
    assert_eq!(events.faults().len(), 0);
    let Event::Header(header) = &events[0] else {
        panic!("{:?} comes first", events[0])
    };
    let versions = (header.version, header.read_version);
    assert_eq!((header.doc_type.as_str(), versions), ("webm", (4, 2)));
    let info = events.info();
    assert_eq!((info.timestamp_scale, info.duration), (1_000_000, None));
    assert_eq!(info.writing_app.as_deref(), Some("test 1"));
    let read = events.tracks().into_iter().map(|track| {
        assert_eq!(track.other, []);
        let mut read = NewTrack::new(track.uid.unwrap(), track.kind, track.codec.as_str());
        read.setup = track.setup().map(std::borrow::Cow::into_owned);
        read.name.clone_from(&track.name);
        read.language = track.language.clone();
        read.enabled = track.enabled;
        read.default = track.default;
        read.forced = track.forced;
        read.frame = track.timing.frame;
        read.delay = track.timing.delay;
        read.preroll = track.timing.preroll;
        read.video = track.video;
        read.audio = track.audio;
        read
    });
    assert_eq!(read.collect::<Vec<_>>(), given);
}

/// RFC 9559 sections 10.1 and 10.2, 10.4 for the reference of 0, and 5.1.3.5.3 for the duration of every group
/// on a track that says how long its frames last.
#[test]
fn a_block_says_no_more_than_it_has_to() {
    let mut lasting = packet(0, 7, true, 0..2);
    lasting.duration = Some(3_000_000);
    let mut lasting_delta = packet(0, 8, false, 2..3);
    lasting_delta.duration = Some(0);
    let mut late = packet(0, 9, true, 0..1);
    late.discard.start = 1;
    let mut early = packet(0, 10, true, 0..1);
    early.discard.end = 256;
    let mut index = start(&[Kind::Audio]);
    for packet in [
        packet(0, 5, true, 0..2),
        packet(0, 6, false, 1..3),
        lasting,
        lasting_delta,
        late,
        early,
    ] {
        index.add_packet(&packet).unwrap();
    }
    let file = build(&index.finish(), b"abc");
    let (_, children) = segment(&file);
    let cluster = children.iter().find(|child| child.is(Id::CLUSTER)).unwrap();
    let group = |block: Bytes, extra: &[u8]| el(Id::BLOCK_GROUP, bytes![block, extra]);
    let block = |time, frame: &str| el(Id::BLOCK, block(1, time, 0, frame));
    let expected = bytes![
        el(Id::TIMESTAMP, [5]),
        simple(1, 0, 0x80, "ab"),
        simple(1, 1, 0, "bc"),
        group(block(2, "ab"), &el(Id::BLOCK_DURATION, [3])),
        group(
            block(3, "c"),
            &bytes![el(Id::BLOCK_DURATION, [0]), el(Id::REFERENCE_BLOCK, [0])]
        ),
        group(
            block(4, "a"),
            &bytes![
                el(Id::BLOCK_DURATION, [20]),
                el(Id::DISCARD_PADDING, [0xFF])
            ]
        ),
        group(
            block(5, "a"),
            &bytes![
                el(Id::BLOCK_DURATION, [20]),
                el(Id::DISCARD_PADDING, [1, 0])
            ]
        ),
    ];
    assert_eq!(file[cluster.body.clone()], expected);
}

/// The frames of a track may last something that is not a whole number of ticks, but a block may not.
#[test]
fn a_duration_that_a_group_must_have_is_in_whole_ticks() {
    let start = |frame| {
        let mut track = NewTrack::new(1, Kind::Audio, "TEST");
        track.frame = frame;
        let entries = vec![Entry::new(&track).unwrap()];
        Index::new(Preface::new(DocType::Matroska, "test 1"), entries).unwrap()
    };
    let mut last = packet(0, 0, true, 0..1);
    last.discard.end = 5;
    let mut index = start(Some(21_333_333));
    assert_eq!(index.add_packet(&last), Err(WriteError::BetweenTicks));
    // Without that number, a group needs none.
    assert_eq!(start(None).add_packet(&last), Ok(()));
    last.duration = Some(21_000_000);
    assert_eq!(index.add_packet(&last), Ok(()));
}

#[test]
fn what_a_block_cannot_store_is_refused() {
    let mut index = start(&[Kind::Video]);
    let good = || packet(0, 0, true, 0..1);
    let refused = |change: fn(&mut Packet)| {
        let mut packet = good();
        change(&mut packet);
        packet
    };
    let huge = |packet: &mut Packet| {
        packet.payload = Payload::contiguous(0, u64::MAX).unwrap();
    };
    for (packet, error) in [
        (
            refused(|packet| packet.track = 1),
            WriteError::UnknownTrack(1),
        ),
        (refused(|packet| packet.pts = None), WriteError::Untimed),
        (
            refused(|packet| packet.pts = Some(1)),
            WriteError::BetweenTicks,
        ),
        (
            refused(|packet| packet.pts = Some(-32_769 * MS)),
            WriteError::TimeRange,
        ),
        (
            refused(|packet| packet.duration = Some(1)),
            WriteError::BetweenTicks,
        ),
        (refused(|packet| packet.setup = 1), WriteError::Setups),
        (
            refused(|packet| (packet.discard.start, packet.discard.end) = (1, 1)),
            WriteError::Discard,
        ),
        (
            refused(|packet| packet.discard.end = u64::MAX),
            WriteError::Discard,
        ),
        (refused(huge), WriteError::TooLarge(Id::BLOCK)),
    ] {
        assert_eq!(index.add_packet(&packet), Err(error));
    }
    index.add_packet(&good()).unwrap();
    let read = Read::all(&build(&index.finish(), b"a"));
    assert_eq!(read.blocks().len(), 1, "what was refused left nothing");
}

#[test]
fn a_track_that_could_not_be_read_back_is_refused() {
    type Change = fn(&mut NewTrack);
    fn video(track: &mut NewTrack) -> &mut Video {
        track.video.as_mut().unwrap()
    }
    fn projection(track: &mut NewTrack) -> &mut Projection {
        video(track).projection.as_mut().unwrap()
    }
    let cases: [(Id, Change); 21] = [
        (Id::TRACK_UID, |track| track.uid = 0),
        (Id::TRACK_TYPE, |track| track.kind = Kind::Other(0)),
        (Id::DEFAULT_DURATION, |track| track.frame = Some(0)),
        (Id::PIXEL_WIDTH, |track| video(track).width = 0),
        (Id::ALPHA_MODE, |track| video(track).alpha_mode = 1),
        (Id::SAMPLING_FREQUENCY, |track| {
            track.audio.as_mut().unwrap().rate = 0.0;
        }),
        (Id::PROJECTION_POSE_ROLL, |track| {
            projection(track).roll = 270.0;
        }),
        (Id::PROJECTION_PRIVATE, |track| {
            projection(track).shape = Shape::Equirectangular;
        }),
        // These would come back as the value that has a name.
        (Id::TRACK_TYPE, |track| track.kind = Kind::Other(1)),
        (Id::VIDEO, |track| {
            video(track).display.as_mut().unwrap().unit = Unit::Other(1);
        }),
        (Id::VIDEO, |track| {
            video(track).color.as_mut().unwrap().range = ColorRange::Other(2);
        }),
        (Id::VIDEO, |track| {
            video(track).color.as_mut().unwrap().down = Siting::Other(0);
        }),
        // Text ends at a zero, and only text for people may have more than ASCII.
        (Id::NAME, |track| track.name = Some("a\0b".into())),
        (Id::CODEC_ID, |track| track.codec = "A_\0".into()),
        (Id::CODEC_ID, |track| track.codec = "A_\u{7F}".into()),
        (Id::CODEC_ID, |track| track.codec = "A_Ä".into()),
        (Id::CODEC_ID, |track| track.codec = String::new()),
        (Id::LANGUAGE, |track| {
            track.language = Language::Matroska("dä".into());
        }),
        (Id::LANGUAGE, |track| {
            track.language = Language::Bcp47("d\n".into());
        }),
        // An empty one means English.
        (Id::LANGUAGE, |track| {
            track.language = Language::Matroska(String::new());
        }),
        (Id::LANGUAGE, |track| {
            track.language = Language::Bcp47(String::new());
        }),
    ];
    for (id, change) in cases {
        let mut track = everything();
        change(&mut track);
        let made = Entry::new(&track).map(|_| ());
        assert_eq!(made, Err(WriteError::Unstorable(id)), "{track:?}");
    }
}

/// A reader holds no more than this at once.
#[test]
fn more_setup_than_can_be_read_back_is_refused() {
    let with = |lens: &[usize]| {
        let entries = (1..).zip(lens).map(|(uid, &len)| {
            let mut track = NewTrack::new(uid, Kind::Audio, "TEST");
            track.setup = Some(vec![0; len]);
            Entry::new(&track).unwrap()
        });
        Index::new(Preface::new(DocType::Matroska, "test 1"), entries.collect())
    };
    let too_large = || WriteError::TooLarge(Id::TRACKS);
    assert_eq!(with(&[4 << 20]).map(|_| ()), Err(too_large()));
    assert_eq!(with(&[2 << 20, 2 << 20]).map(|_| ()), Err(too_large()));
    let most = with(&[(4 << 20) - 100]).unwrap().finish();
    let read = Read::all(&build(&most, &[]));
    assert_eq!((read.tracks().len(), read.faults().len()), (1, 0));
}

#[test]
fn webm_becomes_matroska() {
    let source = bytes![
        el(Id::EBML, el(Id::DOC_TYPE, "webm")),
        el(Id::SEGMENT, bytes![info(), crate::build::tracks(track(1))])
    ];
    let (preface, entries, _) = crate::copy::front(&source).unwrap();
    let index = Index::new(preface.into_type(DocType::Matroska), entries).unwrap();
    let made = build(&index.finish(), &source);
    let events = Read::all(&made);
    let Event::Header(header) = &events[0] else {
        panic!("{:?} comes first", events[0])
    };
    assert_eq!(header.doc_type, "matroska");
    assert_eq!(events.tracks().len(), 1);
}

/// A packet of some track: how long after the last one it is shown, and the rest.
fn any_packet(tracks: u32) -> impl Strategy<Value = (i64, Packet)> {
    let discard = prop_oneof![
        4 => Just((0, 0)),
        1 => (1..100_000_000_u64).prop_map(|start| (start, 0)),
        1 => (1..100_000_000_u64).prop_map(|end| (0, end)),
    ];
    (
        (0..tracks, -100..900_i64, any::<bool>()),
        option::weighted(0.3, 0..500_u64),
        discard,
        (0..64_u64, 0..64_u64),
    )
        .prop_map(|((track, after, key), duration, (start, end), (at, len))| {
            let mut packet = packet(track, 0, key, at..at + len);
            packet.duration = duration.map(|ms| ms * 1_000_000);
            packet.discard.start = start;
            packet.discard.end = end;
            (after, packet)
        })
}

proptest! {
    /// Every packet comes back as it was given. Copying the file's blocks, which another path does and is
    /// tested against files this crate did not write, then changes nothing.
    #[test]
    fn packets_come_back(packets in vec(any_packet(3), 0..80)) {
        let source: Bytes = (0..128).collect();
        let mut index = start(&[Kind::Video, Kind::Audio, Kind::Subtitle]);
        let mut time = 0;
        let mut given = Vec::new();
        for (after, mut packet) in packets {
            time += after * MS;
            packet.pts = Some(time);
            if index.add_packet(&packet).is_ok() {
                given.push(packet);
            } else {
                prop_assert!(time < -32_768 * MS, "refused at {time}");
            }
        }
        let made = build(&index.finish(), &source);
        let read = Read::all(&made);
        prop_assert_eq!(read.faults().len(), 0);
        let bytes = |file: &[u8], packet: &Packet| {
            let ranges = packet.payload.ranges();
            ranges.map(|range| crate::copy::slice(file, range).to_vec()).collect::<Vec<_>>().concat()
        };
        let mut found = read.packets();
        prop_assert_eq!(found.len(), given.len());
        for (found, given) in found.iter_mut().zip(&given) {
            prop_assert_eq!(bytes(&made, found), bytes(&source, given));
            found.payload = given.payload.clone();
            let mut given = given.clone();
            if given.discard != Discard::default() {
                // These go into groups, which say it.
                given.duration = given.duration.or(Some(20_000_000));
            }
            prop_assert_eq!(&*found, &given);
        }
        if given.is_empty() {
            return Ok(());
        }
        prop_assert!(copy_all(&made, 0).unwrap() == made, "a copy is another file");
    }
}
