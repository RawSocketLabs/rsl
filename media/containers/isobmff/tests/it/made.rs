//! Tracks that were not in an MP4 file before.

use std::num::NonZeroU32;

use media_isobmff::{
    Code, Event, Index, Language, NewEntry, NewTrack, Plan, Preface, Track, TrackPreface,
    WriteError,
};
use media_types::{Clock, Edit, Packet, Payload, Span};

use crate::build::*;
use crate::read::{Pick, Read};

const MP4A: Code = Code(*b"mp4a");

pub(crate) fn id(id: u32) -> NonZeroU32 {
    NonZeroU32::new(id).expect("not 0")
}

/// Puts these in a file, if they can be stored.
pub(crate) fn plan_or_error(tracks: &[NewTrack], packets: &[Packet]) -> Result<Plan, WriteError> {
    let tracks = tracks.iter().map(TrackPreface::new);
    let preface = Preface::new(Code::ISOM, &[Code::ISOM, code("mp41")]);
    let mut index = Index::new(preface, tracks.collect::<Result<_, _>>()?)?;
    for packet in packets {
        index.add(packet.track, packet)?;
    }
    index.finish()
}

fn plan(tracks: &[NewTrack], packets: &[Packet]) -> Plan {
    plan_or_error(tracks, packets).expect("it can be stored")
}

/// The whole new file, from a source in which every byte is the lowest of its place.
pub(crate) fn assembled(plan: &Plan) -> Bytes {
    let mut file = Bytes::new();
    let mut bytes = &plan.bytes[..];
    for piece in &plan.pieces {
        let new = bytes.split_off(..piece.new);
        file.extend(new.expect("no more than there are"));
        file.extend((piece.range.start..piece.range.end).map(|at| at.to_le_bytes()[0]));
    }
    file.extend(bytes);
    file
}

/// Reads a new file, in which nothing may be wrong.
pub(crate) fn read(plan: &Plan) -> Vec<Event> {
    let events = Read::all(&assembled(plan));
    assert_eq!(events.fault_kinds(), []);
    events
}

pub(crate) fn packet(track: u32, [pts, dts, duration]: [u32; 3], at: u64, size: u64) -> Packet {
    let payload = Payload::contiguous(at, size).expect("it ends");
    let mut packet = Packet::new(track, payload);
    packet.pts = Some(pts.into());
    packet.dts = Some(dts.into());
    packet.duration = Some(duration.into());
    packet.key = true;
    packet
}

/// What a new track would have to be given to be this one.
fn given(track: &Track) -> NewTrack {
    let [entry] = &track.entries[..] else {
        panic!("{} entries", track.entries.len())
    };
    let mut new = match (entry.video, entry.audio) {
        (Some(video), None) => NewEntry::picture(entry.codec, video.width, video.height),
        (None, Some(audio)) => {
            let channels = u16::try_from(audio.channels).expect("few");
            NewEntry::sound(entry.codec, channels, 48_000)
        }
        _ => panic!("neither pictures nor sound"),
    };
    for atom in &entry.atoms {
        new.push(atom.code, entry.get(atom.code).expect("it is there"));
    }
    let mut new = NewTrack::new(id(track.id), track.timing.clock, new);
    new.edits.clone_from(&track.timing.edits);
    new.language = track.language.clone();
    new.enabled = track.enabled;
    new.width = track.width;
    new.height = track.height;
    new.matrix = track.matrix;
    new.name.clone_from(&track.handler_name);
    new
}

/// Contents of all atoms with this code in hexadecimal, in the order they come in.
pub(crate) fn contents(mut bytes: &[u8], wanted: &str) -> Vec<String> {
    let mut found = Vec::new();
    while let Some((size, rest)) = bytes.split_first_chunk() {
        // The last atom is `mdat`, whose contents are not here.
        let size = u32::from_be_bytes(*size) as usize - 4;
        let (body, after) = rest.split_at(size.min(rest.len()));
        let (code, body) = body.split_at(4);
        if code == wanted.as_bytes() {
            let digits: Vec<_> = body.iter().map(|byte| format!("{byte:02x}")).collect();
            found.push(digits.concat());
        } else if [
            "moov", "trak", "edts", "mdia", "minf", "dinf", "stbl", "mvex", "moof", "traf",
        ]
        .iter()
        .any(|holds| code == holds.as_bytes())
        {
            found.extend(contents(body, wanted));
        }
        bytes = after;
    }
    found
}

/// The bytes that a [`Reader`](media_isobmff::Reader) does not look at matter to other programs.
///
/// Those expected are from a file that ffmpeg 9.0.3 made on 2026-12-28 of its `testsrc` and `sine`, in
/// MPEG-4 and AAC. Only what it need not say was changed: times, names, stream IDs, bit rates, and that
/// `pasp` and `btrt` are left out.
#[test]
fn every_byte_is_as_ffmpeg_writes_it() {
    let setup = [
        0, 0, 1, 0xB0, 1, 0, 0, 1, 0xB5, 0x89, 0x13, 0, 0, 1, 0, 0, 0, 1, 0x20, 0, 0xC4, 0x8D,
        0x88, 0, 0xCD, 2, 4, 6, 0x14, 0x43,
    ];
    let mut entry = NewEntry::picture(code("mp4v"), 64, 48);
    entry.push_esds(0x20, Some(&setup));
    let picture = NewTrack::new(id(1), Clock::per_second(12_800), entry);
    let mut entry = NewEntry::sound(MP4A, 2, 48_000);
    entry.push_esds(0x40, Some(&[0x11, 0x90, 0x56, 0xE5, 0]));
    let mut sound = NewTrack::new(id(2), Clock::per_second(48_000), entry);
    sound.preroll = 1;
    let packets = [
        packet(0, [0, 0, 12_800], 0, 5),
        packet(1, [0, 0, 24_000], 5, 6),
        packet(1, [24_000, 24_000, 24_000], 11, 6),
    ];
    let head = plan(&[picture, sound], &packets).bytes;

    let upright = "000100000000000000000000000000000001000000000000000000000000000040000000";
    let times = "0000000000000000";
    let expected = |code: &str| match code {
        "mvhd" => vec![format!(
            "00000000{times}000003e8000003e8000100000100{}{upright}{}00000003",
            "00".repeat(10),
            "00".repeat(24)
        )],
        "tkhd" => vec![
            format!(
                "00000003{times}0000000100000000000003e8{}0000000000000000{upright}0040000000300000",
                "00".repeat(8)
            ),
            format!(
                "00000003{times}0000000200000000000003e8{}0000000101000000{upright}0000000000000000",
                "00".repeat(8)
            ),
        ],
        "mdhd" => vec![
            format!("00000000{times}000032000000320055c40000"),
            format!("00000000{times}0000bb800000bb8055c40000"),
        ],
        "hdlr" => vec![
            format!("000000000000000076696465{}00", "00".repeat(12)),
            format!("0000000000000000736f756e{}00", "00".repeat(12)),
        ],
        "vmhd" => vec!["000000010000000000000000".into()],
        "smhd" => vec!["0000000000000000".into()],
        "dref" => vec!["00000000000000010000000c75726c2000000001".into(); 2],
        "stsd" => vec![
            [
                "0000000000000001",
                "000000a56d703476000000000000000100000000000000000000000000000000",
                "004000300048000000480000000000000001",
                &"00".repeat(32),
                "0018ffff",
                "0000004f6573647300000000",
                "038080803e000000",
                "048080803020110000000000000000000000",
                "058080801e000001b001000001b58913000001000000012000c48d8800cd0204061443",
                "068080800102",
            ]
            .concat(),
            [
                "0000000000000001",
                "0000005a6d7034610000000000000001",
                "00000000000000000002001000000000bb800000",
                "0000003665736473000000000380808025000000",
                "0480808017401500000000000000000000000580808005119056e50006808080",
                "0102",
            ]
            .concat(),
        ],
        "sgpd" => vec!["01000000726f6c6c0000000200000001ffff".into()],
        "sbgp" => vec!["00000000726f6c6c000000010000000200000001".into()],
        code => panic!("{code}"),
    };
    for code in [
        "mvhd", "tkhd", "mdhd", "hdlr", "vmhd", "smhd", "dref", "stsd", "sgpd", "sbgp",
    ] {
        assert_eq!(contents(&head, code), expected(code), "{code}");
    }
}

/// There are 16 bits for it.
#[test]
fn the_rate_of_sound() {
    for (codec, rate, stored) in [
        (MP4A, 65_535, 65_535.0),
        (MP4A, 65_536, 0.0),
        (code("fLaC"), 65_535, 65_535.0),
        (code("fLaC"), 96_000, 48_000.0),
        (code("fLaC"), 192_000, 48_000.0),
        (code("fLaC"), 65_537, 65_535.0),
        (code("sowt"), 65_535, 65_535.0),
    ] {
        let entry = NewEntry::sound(codec, 2, rate);
        let track = NewTrack::new(id(1), Clock::per_second(rate), entry);
        let events = read(&plan(&[track], &[packet(0, [0, 0, 1], 0, 4)]));
        let audio = events.tracks()[0].entries[0].audio.expect("sound");
        assert_eq!(audio.rate, stored, "{codec} at {rate}");
    }
}

/// Edits and atoms count together, over all tracks.
#[test]
fn no_more_than_is_read() {
    let made = |edits: usize| {
        let tracks = [1, 2].map(|number| {
            let entry = NewEntry::picture(code("avc1"), 640, 360);
            let mut track = NewTrack::new(id(number), Clock::per_second(1000), entry);
            let once = Edit::Play {
                start: 0,
                length: Some(Span::new(1, Clock::per_second(1000))),
            };
            track.edits = vec![once; edits];
            TrackPreface::new(&track).expect("edits are checked later")
        });
        let preface = Preface::new(Code::ISOM, &[Code::ISOM]);
        let mut index = Index::new(preface, tracks.into()).expect("tracks that differ");
        for track in 0..2 {
            let packet = packet(track, [0, 0, 1], track.into(), 1);
            index.add(track, &packet).expect("it can be stored");
        }
        index.finish()
    };
    let most = 32_760;
    let events = read(&made(most).expect("a file"));
    for track in events.tracks() {
        assert_eq!(track.timing.edits.len(), most);
    }
    let error = made(33_000).expect_err("the second track would lose its edits");
    assert_eq!(error, WriteError::TooMany(Code::ELST));
}

/// Each would come back as an edit of another kind.
#[test]
fn a_speed_that_means_something_else() {
    for rate in [0, 0x1_0000] {
        let entry = NewEntry::picture(code("avc1"), 640, 360);
        let mut track = NewTrack::new(id(1), Clock::per_second(1000), entry);
        track.edits = vec![Edit::Scaled {
            start: 0,
            length: Some(Span::new(1, Clock::per_second(1000))),
            rate,
        }];
        let preface = Preface::new(Code::ISOM, &[Code::ISOM]);
        let track = TrackPreface::new(&track).expect("edits are checked later");
        let mut index = Index::new(preface, vec![track]).expect("one track");
        index
            .add(0, &packet(0, [0, 0, 1], 0, 1))
            .expect("it can be stored");
        assert_eq!(index.finish().expect_err("no such edit"), WriteError::Edit);
    }
}

#[test]
fn a_new_track_does_not_go_in_a_quicktime_file() {
    let entry = NewEntry::picture(code("avc1"), 640, 360);
    let track = NewTrack::new(id(1), Clock::per_second(1000), entry);
    let track = TrackPreface::new(&track).expect("it can be stored");
    let error = Index::new(Preface::new(Code::QT, &[Code::QT]), vec![track]);
    let error = error.expect_err("its atoms have another form");
    assert_eq!(error, WriteError::Unstorable(Code::HDLR));
}

/// Such sound is described nowhere but in the entry.
#[test]
fn uncompressed_sound_that_is_not_clear() {
    let refused = |entry: NewEntry| {
        let track = NewTrack::new(id(1), Clock::per_second(48_000), entry);
        let error = TrackPreface::new(&track).expect_err("it would be read as something else");
        assert_eq!(error, WriteError::Unstorable(Code::STSD));
    };
    let sowt = |channels, rate| NewEntry::sound(code("sowt"), channels, rate);
    refused(sowt(2, 0));
    refused(sowt(2, 96_000));
    refused(sowt(0, 48_000));
    refused(sowt(2, 48_000).with_bits(0));
    let mut other_size = NewEntry::sound(code("ipcm"), 2, 48_000).with_bits(32);
    refused(other_size.clone());
    other_size.push(code("pcmC"), &[0, 0, 0, 0, 1, 24]);
    refused(other_size);
    refused(NewEntry::sound(code("ima4"), 2, 48_000));
    refused(NewEntry::sound(code("mlpa"), 2, 48_000));
}

#[test]
fn a_track_is_read_back_as_it_was_given() {
    let mut entry = NewEntry::picture(code("avc1"), 1920, 1088);
    entry.push(Code::AVCC, &[1, 2, 3]);
    entry.push(code("pasp"), &[0, 0, 0, 4, 0, 0, 0, 3]);
    let mut picture = NewTrack::new(id(9), Clock::per_second(90_000), entry);
    picture.edits = vec![
        Edit::Empty(Span::new(1, Clock::per_second(9000))),
        Edit::Play {
            start: 20,
            length: Some(Span::new(10, Clock::per_second(9000))),
        },
    ];
    picture.language = Language::Bcp47("pt-BR".into());
    picture.enabled = false;
    picture.width = 2560.5;
    picture.height = 1080.0;
    picture.matrix = [0, 0x1_0000, 0, -0x1_0000, 0, 0, 1080 << 16, 0, 0x4000_0000];
    picture.name = "Näme".into();
    let mut entry = NewEntry::sound(MP4A, 6, 48_000);
    entry.push_esds(0x40, Some(&[0x11, 0x90]));
    let mut sound = NewTrack::new(id(2), Clock::per_second(48_000), entry);
    sound.language = Language::Iso639("por".into());

    let tracks = [picture, sound];
    let packets = [
        packet(0, [20, 20, 100], 0, 5),
        packet(1, [0, 0, 1024], 5, 6),
    ];
    let events = read(&plan(&tracks, &packets));
    let Event::FileType(file_type) = &events[0] else {
        panic!("{:?} comes first", events[0])
    };
    assert_eq!(file_type.major, Code::ISOM);
    assert_eq!(file_type.compatible, [Code::ISOM, code("mp41")]);
    assert_eq!(events.movie().matrix, Track::UPRIGHT);

    let read = events.tracks();
    let mut tracks = tracks;
    // The first sample now decodes at 0.
    if let Edit::Play { start, .. } = &mut tracks[0].edits[1] {
        *start = 0;
    }
    for ((read, expected), header) in read.iter().zip(&tracks).zip(["vmhd", "smhd"]) {
        assert_eq!(&given(read), expected);
        let other: Vec<_> = read.other.iter().map(|atom| atom.code).collect();
        assert_eq!(other, [code(header)]);
    }
    assert_eq!(read[1].entries[0].object_type(), Some(0x40));
    assert_eq!(read[1].entries[0].audio.expect("sound").rate, 48_000.0);
}

#[test]
fn a_setup_of_any_length() {
    for length in [0, 1, 127, 128, 70_000] {
        let setup: Vec<_> = (0..length).map(|at: u32| at.to_le_bytes()[0]).collect();
        let mut entry = NewEntry::sound(MP4A, 2, 96_000);
        entry.push_esds(0x6B, Some(&setup));
        let track = NewTrack::new(id(1), Clock::per_second(1000), entry);
        let events = read(&plan(&[track], &[packet(0, [0, 0, 24], 0, 9)]));
        let entry = &events.tracks()[0].entries[0];
        assert_eq!(entry.decoder_setup(), Some(&setup[..]), "{length} bytes");
        assert_eq!(entry.audio.expect("sound").rate, 0.0, "no room for it");
    }
    let mut entry = NewEntry::sound(MP4A, 2, 48_000);
    entry.push_esds(0x6B, None);
    let track = NewTrack::new(id(1), Clock::per_second(1000), entry);
    let events = read(&plan(&[track], &[]));
    let entry = &events.tracks()[0].entries[0];
    assert_eq!(
        (entry.object_type(), entry.decoder_setup()),
        (Some(0x6B), None)
    );
}

/// Many programs, ffmpeg among them, only read the three letters in `mdhd`.
#[test]
fn a_tag_also_has_its_language_in_three_letters() {
    // Five bits for each letter, counted from 1.
    let packed = |code: &str| {
        let letters = code.bytes().map(|letter| u16::from(letter - b'a' + 1));
        letters.fold(0, |packed, letter| packed * 32 + letter)
    };
    for (tag, code) in [
        ("de", "deu"),
        ("pt-BR", "por"),
        ("ZH-Hant-TW", "zho"),
        ("aa", "aar"),
        ("zu", "zul"),
        ("gsw-CH", "gsw"),
        ("xx", "und"),
        ("i-klingon", "und"),
        ("12", "und"),
        ("123", "und"),
    ] {
        let mut entry = NewEntry::sound(MP4A, 2, 48_000);
        entry.push_esds(0x6B, None);
        let mut track = NewTrack::new(id(1), Clock::per_second(48_000), entry);
        track.language = Language::Bcp47(tag.into());
        let plan = plan(&[track], &[]);
        let mdhd = plan.bytes.windows(4).position(|name| name == b"mdhd");
        // After the version, two dates, the clock and the length.
        let at = mdhd.expect("one") + 4 + 20;
        let stored = u16::from_be_bytes([plan.bytes[at], plan.bytes[at + 1]]);
        assert_eq!(stored, packed(code), "{tag}");
        let read = read(&plan).tracks()[0].language.clone();
        assert_eq!(read, Language::Bcp47(tag.into()));
    }
}

/// Its samples are single values for each channel, not packets.
#[test]
fn uncompressed_sound() {
    for (codec, size) in [("sowt", 4), ("in24", 6), ("ulaw", 2)] {
        let entry = NewEntry::sound(code(codec), 2, 8000);
        let track = NewTrack::new(id(1), Clock::per_second(8000), entry);
        let packets = [
            packet(0, [0, 0, 10], 0, 10 * size),
            packet(0, [10, 10, 5], 10 * size, 5 * size),
        ];
        let events = read(&plan(&[track], &packets));
        let samples = events.samples();
        assert_eq!(samples[0].sample_count(), 15, "{codec}");
        let sizes = samples[0]
            .packets()
            .map(|packet| packet.payload.stored_len());
        assert_eq!(sizes.sum::<u64>(), 15 * size, "{codec}");
    }
}

/// How large a value is, which `ipcm` says a second time in an atom of its own.
#[test]
fn sound_of_more_than_16_bits() {
    let mut entry = NewEntry::sound(code("ipcm"), 2, 48_000).with_bits(24);
    entry.push(code("pcmC"), &[0, 0, 0, 0, 1, 24]);
    let track = NewTrack::new(id(1), Clock::per_second(48_000), entry);
    let events = read(&plan(&[track], &[packet(0, [0, 0, 10], 0, 60)]));
    let entry = &events.tracks()[0].entries[0];
    assert_eq!(entry.audio.expect("sound").bit_depth, 24);
    assert_eq!(entry.value_bits(), Some(24));

    let entry = NewEntry::picture(code("avc1"), 640, 360);
    assert_eq!(entry.clone().with_bits(24), entry);
}

#[test]
fn what_can_not_be_stored() {
    let picture = || {
        let entry = NewEntry::picture(code("avc1"), 640, 360);
        NewTrack::new(id(1), Clock::per_second(1000), entry)
    };
    let refused = |change: fn(&mut NewTrack)| {
        let mut track = picture();
        change(&mut track);
        TrackPreface::new(&track).expect_err("it would be read as something else")
    };
    let unstorable = WriteError::Unstorable;
    assert!(TrackPreface::new(&picture()).is_ok());
    assert_eq!(
        refused(|track| track.width = 65_536.0),
        unstorable(Code::TKHD)
    );
    assert_eq!(refused(|track| track.height = -1.0), unstorable(Code::TKHD));
    assert_eq!(
        refused(|track| track.width = f64::NAN),
        unstorable(Code::TKHD)
    );
    assert_eq!(
        refused(|track| track.name = "a\0b".into()),
        unstorable(Code::HDLR)
    );
    for language in ["POR", "pt", "por1", "p r", ""] {
        let mut track = picture();
        track.language = Language::Iso639(language.into());
        let error = TrackPreface::new(&track).expect_err("no code");
        assert_eq!(error, unstorable(Code::MDHD), "{language:?}");
    }
    for language in ["", "pt BR", "pt\0", "ü"] {
        let mut track = picture();
        track.language = Language::Bcp47(language.into());
        let error = TrackPreface::new(&track).expect_err("no tag");
        assert_eq!(error, unstorable(Code::ELNG), "{language:?}");
    }
    assert_eq!(
        refused(|track| track.language = Language::Macintosh(0x400)),
        unstorable(Code::MDHD)
    );
    assert_eq!(
        refused(|track| track.clock = Clock::per_second(1 << 31)),
        unstorable(Code::MDHD)
    );
    assert_eq!(
        refused(|track| track.preroll = 32_769),
        unstorable(Code::SGPD)
    );
    // Atoms that are read are read whole, and only so many are listed.
    assert_eq!(
        refused(|track| track.entry.push(Code::RINF, &[1])),
        unstorable(Code::STSD)
    );
    let many = |track: &mut NewTrack| (0..1 << 16).for_each(|_| track.entry.push(Code::FREE, &[]));
    assert_eq!(refused(many), unstorable(Code::STSD));
    assert_eq!(
        refused(|track| track.entry.push(Code::SINF, &[])),
        WriteError::Packed
    );
    assert_eq!(
        refused(|track| track.entry.push(Code::AVCC, &vec![0; 256 << 20])),
        WriteError::TooLarge(Code::MOOV)
    );
}
