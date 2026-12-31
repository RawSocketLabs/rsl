//! What a file is said to hold.

use media::media_types::{Clock, Packing, Span};
use media::{Codec, Coverage, Format, FrameRate, Kind, Length, Moment, Source, Stored, Track};

use crate::clip::{Clip, TABLES, atom, words};

/// Ticks per second of the clock that the edits of `talk.mp4` use.
const MOVIE: u32 = 240_000;

fn open(name: &str) -> Source {
    media::open(Clip::path(name)).expect("it opens")
}

fn span(ticks: u64, rate: u32) -> Span {
    Span::new(ticks, Clock::per_second(rate))
}

fn moment(ticks: i64, rate: u32) -> Moment {
    Moment::new(ticks, Clock::per_second(rate))
}

/// What every version of the clip has in common.
#[track_caller]
fn check_talk(source: &Source) {
    let [video, audio] = source.tracks() else {
        panic!("two tracks, not {:?}", source.tracks());
    };
    assert_eq!((video.index, video.kind), (0, Kind::Video));
    let picture = video.setups[0].picture.expect("picture size");
    assert_eq!((picture.width, picture.height), (160, 90));
    assert_eq!(video.setups[0].codec, Codec::H264);
    assert_eq!((video.setups.len(), video.setups[0].sound), (1, None));
    let rate = video.frame_rate.and_then(FrameRate::per_second);
    let rate = rate.expect("frame rate");
    assert!((rate - 30_000.0 / 1001.0).abs() < 1e-4, "{rate}");

    assert_eq!((audio.index, audio.kind), (1, Kind::Audio));
    let sound = audio.setups[0].sound.expect("sample rate");
    assert_eq!(
        (sound.rate, sound.channels, sound.bits),
        (Some(48_000.0), 1, None)
    );
    assert_eq!(audio.setups[0].codec, Codec::Aac);
    assert_eq!((audio.setups[0].picture, audio.frame_rate), (None, None));
    assert_eq!(audio.language.as_deref(), Some("eng"));
    assert_eq!(video.language, None);
}

#[test]
fn an_mp4_file() {
    let talk = open("talk.mp4");
    check_talk(&talk);
    assert_eq!(talk.format(), Format::Mp4 { fragmented: false });
    assert_eq!(talk.coverage(), &Coverage::Whole);
    let [video, audio] = talk.tracks() else {
        unreachable!()
    };
    assert_eq!(video.setups[0].stored_name, "avc1");
    assert_eq!(
        video.frame_rate,
        Some(FrameRate::Constant(span(1001, 30_000)))
    );
    assert_eq!(video.length, Some(Length::Declared(span(480_480, MOVIE))));
    assert_eq!(audio.length, Some(Length::Declared(span(480_000, MOVIE))));
    assert_eq!(video.start, Some(moment(0, 30_000)));
    assert_eq!(audio.start, Some(moment(0, 48_000)));
    assert_eq!(talk.length(), video.length, "the longest track");
}

#[test]
fn a_fragmented_mp4_file() {
    let talk = open("talk.frag.mp4");
    check_talk(&talk);
    assert_eq!(talk.format(), Format::Mp4 { fragmented: true });
    let [video, _] = talk.tracks() else {
        unreachable!()
    };
    assert_eq!(
        video.frame_rate,
        Some(FrameRate::Constant(span(1001, 30_000)))
    );
    // The first frame is delayed by two, which no edit takes back.
    assert_eq!(video.start, Some(moment(2002, 30_000)));
    assert_eq!(video.length, Some(Length::Counted(span(60 * 1001, 30_000))));
    let length = Length::Counted(Span::new(2_068_733_333, Clock::NANOSECONDS));
    assert_eq!(talk.length(), Some(length), "from the start of the sound");
}

#[test]
fn a_matroska_file() {
    let talk = open("talk.mkv");
    check_talk(&talk);
    assert_eq!(talk.format(), Format::Matroska);
    assert!(matches!(talk.coverage(), Coverage::UpTo { .. }));
    let [video, audio] = talk.tracks() else {
        unreachable!()
    };
    assert_eq!(video.setups[0].stored_name, "V_MPEG4/ISO/AVC");
    assert!(matches!(video.frame_rate, Some(FrameRate::Declared(_))));
    assert_eq!((video.length, audio.length), (None, None));
    assert_eq!((video.start, audio.start), (None, None));
    let length = Length::Declared(Span::new(2_021_000_000, Clock::NANOSECONDS));
    assert_eq!(talk.length(), Some(length));
}

#[test]
fn an_encrypted_file() {
    let talk = open("talk.enc.mp4");
    check_talk(&talk);
    for (track, name) in talk.tracks().iter().zip(["encv", "enca"]) {
        assert_eq!(track.setups[0].packing, Packing::Encrypted);
        assert_eq!(track.setups[0].stored_name, name);
    }
}

#[test]
fn mp3_that_mp4_files_name_like_aac() {
    let tone = open("tone.mp3.mp4");
    let setup = &tone.tracks()[0].setups[0];
    assert_eq!(
        (setup.codec, setup.stored_name.as_str()),
        (Codec::MpegAudio, "mp4a")
    );
}

#[test]
fn the_name_of_a_file_does_not_matter() {
    for name in ["talk.mp4", "talk.mkv"] {
        let renamed = Clip::load(name).open().expect("it opens");
        assert_eq!(renamed.format(), open(name).format());
        assert_eq!(renamed.tracks(), open(name).tracks());
    }
}

#[test]
fn quicktime_is_told_from_mp4() {
    let clip = Clip::load("talk.mp4");
    let quicktime = Format::QuickTime { fragmented: false };
    let branded = clip
        .patch(b"ftypisom", b"ftypqt  ")
        .open()
        .expect("it opens");
    assert_eq!(branded.format(), quicktime);
    // Files from before 2001 say nothing.
    let bare = Clip::load("talk.mp4").patch(b"ftypisom", b"freeisom");
    assert_eq!(bare.open().expect("it opens").format(), quicktime);
}

#[test]
fn webm_is_told_from_matroska() {
    // The type of the document, and Void over what is left of the longer name.
    let clip =
        Clip::load("talk.mkv").patch(b"\x42\x82\x88matroska", b"\x42\x82\x84webm\xEC\x82\0\0");
    assert_eq!(clip.open().expect("it opens").format(), Format::WebM);
}

#[test]
fn a_video_can_declare_transparency_without_decoding_any_frames() {
    let mode = |clip: &Clip| {
        let source = clip.open().unwrap();
        source.tracks()[0].setups[0].picture.unwrap().alpha_mode
    };
    assert_eq!(mode(&Clip::load("talk.mp4")), None);
    assert_eq!(mode(&Clip::load("talk.webm")), Some(0));
    let badge = Clip::load("badge.webm");
    assert_eq!(mode(&badge), Some(1));
    assert!(
        badge
            .open()
            .unwrap()
            .to_string()
            .contains("64x36, alpha, 10 fps")
    );
    let unknown = badge.patch(b"\x53\xc0\x81\x01", b"\x53\xc0\x81\x07");
    assert_eq!(mode(&unknown), Some(7));
    assert!(
        unknown
            .open()
            .unwrap()
            .to_string()
            .contains("unknown alpha mode 7")
    );
}

#[test]
fn a_track_can_change_its_setup() {
    let path = [&TABLES[..], &[b"stsd"]].concat();
    let clip = Clip::load("talk.mp4").rewrite(&path, |table| {
        // One entry follows eight bytes. The copy is made 320 pixels wide.
        let mut entry = table[8..].to_vec();
        entry[32..34].copy_from_slice(&320u16.to_be_bytes());
        table[7] = 2;
        table.extend(entry);
    });
    let clip = clip.open().expect("it opens");
    let widths = clip.tracks()[0].setups.iter();
    let widths: Vec<_> = widths
        .filter_map(|setup| setup.picture.map(|picture| picture.width))
        .collect();
    assert_eq!(widths, [160, 320]);
    let text = clip.to_string();
    let mut lines = text.lines().skip(1);
    assert_eq!(
        lines.next(),
        Some("  0  video  H.264  160x90, 29.97 fps    0:02.002")
    );
    assert_eq!(lines.next(), Some("            H.264  320x90"));
}

/// Gives the first track of `talk.mp4` these edits, each as its length on the clock of the movie and its start.
fn with_edits(edits: &[(u32, u32)]) -> Track {
    let clip = Clip::load("talk.mp4").rewrite(&[b"moov", b"trak", b"edts", b"elst"], |table| {
        *table = words(&[0, u32::try_from(edits.len()).expect("few")]);
        for &(length, start) in edits {
            table.extend(words(&[length, start, 0x1_0000]));
        }
    });
    let source = clip.open().expect("it opens");
    source.tracks()[0].clone()
}

#[test]
fn edits_say_how_long_a_track_plays() {
    let empty = u32::MAX;
    let cut = with_edits(&[(120_000, 2002), (60_000, 32_032)]);
    assert_eq!(cut.length, Some(Length::Declared(span(180_000, MOVIE))));
    let late = with_edits(&[(MOVIE, empty), (480_480, 2002)]);
    assert_eq!(late.length, Some(Length::Declared(span(480_480, MOVIE))));
    assert_eq!(late.start, Some(moment(MOVIE.into(), MOVIE)));
    let never = with_edits(&[(MOVIE, empty)]);
    assert_eq!(
        (never.start, never.length),
        (None, Some(Length::Declared(span(0, 30_000))))
    );
}

/// `talk.frag.mp4` with every fragment this many seconds later.
fn later(seconds: u64) -> Clip {
    let mut clip = Clip::load("talk.frag.mp4");
    let is_time = |at: &usize| clip.0[*at..].starts_with(b"tfdt");
    let times: Vec<_> = (0..clip.0.len()).filter(is_time).collect();
    // Each fragment has one of video and then one of audio.
    for (at, rate) in times.into_iter().zip([30_000, 48_000].into_iter().cycle()) {
        let time = &mut clip.0[at + 8..at + 16];
        let old = u64::from_be_bytes(time.try_into().expect("eight bytes"));
        time.copy_from_slice(&(old + seconds * rate).to_be_bytes());
    }
    clip
}

/// Cameras and streams often count from 1970.
#[test]
fn a_recording_that_starts_late() {
    let seconds = 1_700_000_000;
    let source = later(seconds).open().expect("it opens");
    let [video, audio] = source.tracks() else {
        panic!("two tracks");
    };
    let start = seconds.cast_signed();
    assert_eq!(video.start, Some(moment(start * 30_000 + 2002, 30_000)));
    assert_eq!(audio.start, Some(moment(start * 48_000, 48_000)));
    let as_made = open("talk.frag.mp4");
    let lengths = |source: &Source| source.tracks().iter().map(|track| track.length).collect();
    let (ours, made): (Vec<_>, Vec<_>) = (lengths(&source), lengths(&as_made));
    assert_eq!((ours, source.length()), (made, as_made.length()));
    let text = source.to_string();
    let first = text.lines().nth(1).expect("a track");
    assert!(
        first.ends_with("  0:02.002 from 472222:13:20.067"),
        "{first}"
    );
}

/// When the first track of a clip that has no edits plays with these, and for how long.
fn edited(clip: Clip, edits: &[u32]) -> (Option<Moment>, Option<Length>) {
    let count = u32::try_from(edits.len() / 3).expect("few");
    let elst = atom(*b"elst", &words(&[&[0, count], edits].concat()));
    let table = atom(*b"edts", &elst);
    let clip = clip.rewrite(&[b"moov", b"trak"], |track| track.extend(table));
    let source = clip.open().expect("it opens");
    (source.tracks()[0].start, source.tracks()[0].length)
}

/// An edit that takes back the delay of the first frame, and runs as long as fragments follow.
#[test]
fn an_edit_without_an_end() {
    let whole = Some(Length::Counted(span(60 * 1001, 30_000)));
    let play = [0, 2002, 0x1_0000];
    assert_eq!(edited(later(0), &play), (Some(moment(0, 30_000)), whole));
    assert_eq!(
        edited(later(9), &play),
        (Some(moment(270_000, 30_000)), whole)
    );
    // It starts within the third frame, after a second of nothing.
    let cut = [&[MOVIE, u32::MAX, 0x1_0000][..], &[0, 4504, 0x1_0000]].concat();
    let rest = Some(Length::Counted(span(62 * 1001 - 4504, 30_000)));
    assert_eq!(
        edited(later(0), &cut),
        (Some(moment(MOVIE.into(), MOVIE)), rest)
    );
}

/// Nothing is shown until the first frame, and an edit's length says when it ends, not for how long
/// there are frames.
#[test]
fn an_edit_that_starts_before_the_first_frame() {
    let declared = |ticks| Some(Length::Declared(span(ticks, MOVIE)));
    // 2002 ticks of 1/30,000 s are 16,016 of the movie's.
    assert_eq!(
        edited(later(0), &[480_480, 0, 0x1_0000]),
        (Some(moment(2002, 30_000)), declared(480_480 - 16_016))
    );
    // The first frame comes 9 s into an edit of 10 s.
    assert_eq!(
        edited(later(9), &[10 * MOVIE, 2002, 0x1_0000]),
        (Some(moment(270_000, 30_000)), declared(MOVIE.into()))
    );
    // It ends long before the first frame.
    let nothing = Some(Length::Declared(span(0, 30_000)));
    let unix = 1_700_000_000;
    let short = [480_480, 2002, 0x1_0000];
    assert_eq!(edited(later(unix), &short), (None, nothing));
    // One of a second goes by before the other, which waits another 8 s.
    let two = [MOVIE, 2002, 0x1_0000, 10 * MOVIE, 32_002, 0x1_0000];
    assert_eq!(
        edited(later(9), &two),
        (
            Some(moment(9 * i64::from(MOVIE), MOVIE)),
            declared((2 * MOVIE).into())
        )
    );
}

/// Taking the wait off it leaves more than can be counted, which is not the same as nothing.
#[test]
fn an_edit_of_millions_of_years() {
    let elst = |length: u64| {
        let length = length.to_be_bytes();
        let row = [&length[..], &[0; 8], &words(&[0x1_0000])].concat();
        atom(
            *b"edts",
            &atom(*b"elst", &[words(&[1 << 24, 1]), row].concat()),
        )
    };
    // In milliseconds, so that a common clock with the video's needs more than 64 bits.
    let clip = later(0)
        .rewrite(&[b"moov", b"mvhd"], |movie| {
            movie[12..16].copy_from_slice(&words(&[1000]));
        })
        .rewrite(&[b"moov", b"trak"], |track| track.extend(elst(1 << 63)));
    let track = clip.open().expect("it opens").tracks()[0].clone();
    assert_eq!(
        (track.start, track.length),
        (Some(moment(2002, 30_000)), None)
    );
}

/// No clock of 32 bits counts both 1/10,000,001 s and 1/30,000 s.
#[test]
fn a_length_on_clocks_that_have_nothing_in_common() {
    let clip = later(0).rewrite(&[b"moov", b"mvhd"], |header| {
        header[12..16].copy_from_slice(&10_000_001_u32.to_be_bytes());
    });
    let (start, length) = edited(clip, &[20_000_002, 0, 0x1_0000]);
    assert_eq!(start, Some(moment(2002, 30_000)));
    let left = span(2_000_000_000 - 66_733_333, 1_000_000_000);
    assert_eq!(length, Some(Length::Declared(left)));
}

/// Reading its samples one by one would take hours.
#[test]
fn a_small_file_that_claims_billions_of_samples() {
    let most = u32::MAX;
    let table = |clip: Clip, name, content: &[u32]| {
        let path = [&TABLES[..], &[name]].concat();
        clip.rewrite(&path, |table| *table = words(content))
    };
    let clip = Clip::load("talk.mp4").patch(b"ctts\0\0\0\0", b"free\0\0\0\0");
    let clip = table(clip, b"stts", &[0, 1, most, 1001]);
    let clip = table(clip, b"stsz", &[0, 1, most]);
    let clip = table(clip, b"stsc", &[0, 1, 1, most, 1]);
    let clip = table(clip, b"stco", &[0, 1, 48]);
    let clip = table(clip, b"stss", &[0, 0]);
    let source = clip.open().expect("it opens");
    let Stored::Mp4(stored) = source.stored() else {
        panic!("it is MP4");
    };
    assert_eq!(stored.samples[0].sample_count(), u64::from(most));
    let rate = source.tracks()[0].frame_rate;
    assert_eq!(rate, Some(FrameRate::Constant(span(1001, 30_000))));
}

#[test]
fn a_sample_rate_that_the_file_does_not_say() {
    // Rate 48000 in 16.16, then the size of `esds`.
    let clip =
        Clip::load("talk.mp4").patch(b"\xBB\x80\0\0\0\0\0\x36esds", b"\0\0\0\0\0\0\0\x36esds");
    let source = clip.open().expect("it opens");
    let sound = source.tracks()[1].setups[0].sound.expect("sound");
    assert_eq!((sound.rate, sound.channels), (None, 1));
    assert!(
        source.to_string().contains("  AAC    1 channel "),
        "{source}"
    );
}

#[test]
fn frames_that_do_not_last_as_long() {
    let path = [&TABLES[..], &[b"stts"]].concat();
    let clip = |counts: &[u32]| {
        let table = [&[0, u32::try_from(counts.len() / 2).expect("few")], counts].concat();
        let clip = Clip::load("talk.mp4").rewrite(&path, |content| *content = words(&table));
        clip.open().expect("it opens").tracks()[0].frame_rate
    };
    let over = span(59 * 1001 + 2002, 30_000);
    let varying = FrameRate::Varying { frames: 60, over };
    assert_eq!(clip(&[1, 2002, 59, 1001]), Some(varying));
    // How long the last frame lasts is often made up.
    assert_eq!(
        clip(&[59, 1001, 1, 7]),
        Some(FrameRate::Constant(span(1001, 30_000)))
    );
    assert_eq!(clip(&[60, 0]), None, "they take no time");
}

#[test]
fn everything_stored_can_be_had() {
    let talk = open("talk.mp4");
    let Stored::Mp4(stored) = talk.stored() else {
        panic!("it is MP4");
    };
    let count = |track| {
        let samples = stored
            .samples
            .iter()
            .filter(|samples| samples.track == track);
        samples
            .map(|samples| samples.packets().count())
            .sum::<usize>()
    };
    assert_eq!((count(0), count(1)), (60, 95));
    let talk = open("talk.mkv");
    let Stored::Matroska(stored) = talk.stored() else {
        panic!("it is Matroska");
    };
    assert_eq!(
        (stored.header.doc_type.as_str(), stored.tracks.len()),
        ("matroska", 2)
    );
}
