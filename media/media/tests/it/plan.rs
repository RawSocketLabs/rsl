//! What can't be planned or written, and what is said about what can.

use std::fs::{self, File};
use std::io::ErrorKind as IoErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use media::media_isobmff::WriteError;
use media::{Action, Error, ErrorKind, Format, Kind, Refusal, Source};
use tempfile::TempDir;

use crate::clip::{Clip, TABLES, atom, words};
use crate::movie::{Movie, Strip};
use crate::remux::webm;

/// A folder with a source in it.
pub(crate) struct Folder(TempDir);

impl Folder {
    pub(crate) fn with(name: &str, clip: &Clip) -> Self {
        let folder = tempfile::tempdir().expect("temporary folder");
        fs::write(folder.path().join(name), &clip.0).expect("written");
        Self(folder)
    }

    /// One with a clip in it, under its own name.
    pub(crate) fn with_clip(name: &str) -> Self {
        Self::with(name, &Clip::load(name))
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    pub(crate) fn open(&self, name: &str) -> Source {
        media::open(self.path(name)).expect("it opens")
    }

    pub(crate) fn names(&self) -> Vec<String> {
        let files = fs::read_dir(self.0.path()).expect("a folder");
        let names = files.map(|file| file.expect("a file").file_name());
        let mut names: Vec<_> = names
            .map(|name| name.into_string().expect("text"))
            .collect();
        names.sort();
        names
    }
}

/// What it says, and what it says about why.
#[track_caller]
fn message<T>(result: Result<T, Error>) -> (Action, String) {
    let error = result.err().expect("it is refused");
    (error.action, error.kind.to_string())
}

#[test]
fn the_name_says_what_kind_of_file_to_make() {
    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    for name in ["new.mp4", "new.M4A", "new.m4b", "new.m4v"] {
        assert!(source.plan(folder.path(name)).is_ok(), "{name}");
    }
    for name in ["new", "mp4", ".mp4", "new.avi", "new.mp4.part"] {
        let error = source.plan(folder.path(name)).expect_err(name);
        assert!(matches!(error.kind, ErrorKind::UnknownName), "{name}");
        assert_eq!(
            (error.action, error.path),
            (Action::Write, folder.path(name))
        );
    }
    let error = source.plan(folder.path("new.mov")).expect_err("QuickTime");
    assert!(matches!(
        error.kind,
        ErrorKind::OtherFormat(Format::Mp4 { fragmented: false })
    ));

    let quicktime = Clip::load("talk.mp4").rewrite(&[b"ftyp"], |brands| {
        *brands = b"qt  \0\0\x02\0qt  ".to_vec();
    });
    // Its samples are found by offset, and have moved.
    let folder = Folder::with("talk.mov", &quicktime);
    let source = folder.open("talk.mov");
    assert!(source.plan(folder.path("new.mov")).is_ok());
    let error = source.plan(folder.path("new.mp4")).expect_err("MP4");
    assert!(matches!(
        error.kind,
        ErrorKind::OtherFormat(Format::QuickTime { .. })
    ));

    let folder = Folder::with_clip("talk.mkv");
    let source = folder.open("talk.mkv");
    for name in [
        "new.mkv", "new.MKA", "new.mks", "new.mk3d", "new.mp4", "new.m4v",
    ] {
        assert!(source.plan(folder.path(name)).is_ok(), "{name}");
    }
    for name in ["new.webm", "new.mov"] {
        let error = source.plan(folder.path(name)).expect_err(name);
        assert!(matches!(
            error.kind,
            ErrorKind::OtherFormat(Format::Matroska)
        ));
    }

    let folder = Folder::with("talk.webm", &webm());
    let source = folder.open("talk.webm");
    for name in ["new.webm", "new.weba", "new.mkv"] {
        assert!(source.plan(folder.path(name)).is_ok(), "{name}");
    }
    let error = source.plan(folder.path("new.mov"));
    let error = error.expect_err("QuickTime");
    assert!(matches!(error.kind, ErrorKind::OtherFormat(Format::WebM)));
}

#[test]
fn tracks_that_are_not_there() {
    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    let new = folder.path("new.mp4");
    let refused = |kind| (Action::Copy, String::from(kind));
    let wrong = source.keep([0, 7]).plan(&new);
    assert_eq!(message(wrong), refused("it has no track 7"));
    let wrong = source.only(Kind::Subtitle).plan(&new);
    assert_eq!(message(wrong), refused("it has no subtitle track"));
    let none = refused("no track is all that was asked for");
    assert_eq!(message(source.keep([0]).only(Kind::Audio).plan(&new)), none);
    assert_eq!(message(source.keep([]).plan(&new)), none);
}

#[test]
fn times_that_make_no_sense() {
    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    let new = folder.path("new.mp4");
    let second = Duration::from_secs(1);
    let nothing = [
        source.range(second..second),
        source.range(2 * second..second),
        source.range(..Duration::ZERO),
        source.range(5 * second..),
        source.range(..second).range(second..),
    ];
    for part in nothing {
        let kind = part.plan(&new).expect_err("nothing plays").kind;
        assert!(matches!(kind, ErrorKind::NothingPlays), "{part:?}");
    }
    for part in [
        source.range(Duration::MAX..),
        source.range(second..Duration::MAX),
    ] {
        let kind = part.plan(&new).expect_err("too far").kind;
        assert!(matches!(kind, ErrorKind::TimeRange), "{kind:?}");
    }
    // Ten years after the end is still the end.
    let plan = source.range(second..315_360_000 * second).plan(&new);
    let range = plan.expect("planned").range().cloned().expect("it was cut");
    assert!(range.end < 3 * second, "{range:?}");
}

#[test]
fn no_file_is_replaced() {
    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    let (old, new) = (folder.path("talk.mp4"), folder.path("new.mp4"));
    let exists = (Action::Write, String::from("it exists already"));
    assert_eq!(message(source.plan(&old)), exists);

    // It may also turn up later.
    let plan = source.plan(&new).expect("planned");
    fs::write(&new, "mine").expect("written");
    assert_eq!(message(plan.run()), exists);
    assert_eq!(fs::read(&new).expect("read"), b"mine");
    assert_eq!(folder.names(), ["new.mp4", "talk.mp4"]);

    fs::remove_file(&new).expect("removed");
    plan.run().expect("written");
    assert_eq!(message(plan.run()), exists);
}

/// Writing to it would make a file somewhere else.
#[cfg(unix)]
#[test]
fn no_link_is_followed_to_a_new_file() {
    let folder = Folder::with_clip("talk.mp4");
    let link = folder.path("link.mp4");
    std::os::unix::fs::symlink(folder.path("nowhere"), &link).expect("a link");
    let refused = folder.open("talk.mp4").plan(&link);
    assert!(matches!(
        refused.expect_err("it is there").kind,
        ErrorKind::Exists
    ));
}

/// What was planned is where bytes are in the file, so others must not be copied from there.
#[test]
fn a_source_that_was_changed() {
    let folder = Folder::with_clip("talk.mp4");
    let [old, new] = ["talk.mp4", "new.mp4"].map(|name| folder.path(name));
    let source = folder.open("talk.mp4");
    let plan = source.plan(&new).expect("planned");
    let touch = |by: u64| {
        let file = File::options().append(true).open(&old).expect("opened");
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(by);
        file.set_modified(time).expect("set");
    };
    let changed = (
        Action::Copy,
        String::from("it was changed after it was opened"),
    );
    touch(1_000_000);
    assert_eq!(message(plan.run()), changed);
    assert_eq!(message(source.plan(&new)), changed);
    assert_eq!(folder.names(), ["talk.mp4"]);

    // Opened anew, it is as good as any other.
    folder
        .open("talk.mp4")
        .plan(&new)
        .expect("planned")
        .run()
        .expect("written");

    fs::remove_file(&old).expect("removed");
    let error = source.plan(folder.path("other.mp4")).expect_err("gone");
    let ErrorKind::Io(cause) = &error.kind else {
        panic!("{error:?}");
    };
    assert_eq!(
        (error.action, cause.kind()),
        (Action::Copy, IoErrorKind::NotFound)
    );
}

/// The folder is only needed to write.
#[cfg(unix)]
#[test]
fn a_folder_that_is_not_there() {
    let folder = Folder::with_clip("talk.mp4");
    let new = folder.path("absent").join("new.mp4");
    let plan = folder.open("talk.mp4").plan(&new).expect("planned");
    let error = plan.run().expect_err("there is no folder");
    assert_eq!((error.action, &error.path), (Action::Write, &new));
    // Nothing is said of the temporary file.
    let expected = std::io::Error::from_raw_os_error(2).to_string();
    assert_eq!(error.kind.to_string(), expected);
}

/// Files that are only for their owner would surprise whoever puts them on a server.
#[cfg(unix)]
#[test]
fn it_has_the_permissions_of_any_new_file() {
    use std::os::unix::fs::PermissionsExt;

    let folder = Folder::with_clip("tone.pcm.mp4");
    let [new, other] = ["new.mp4", "other"].map(|name| folder.path(name));
    let source = folder.open("tone.pcm.mp4");
    source.plan(&new).expect("planned").run().expect("written");
    fs::write(&other, "").expect("written");
    let mode = |path: &Path| fs::metadata(path).expect("there").permissions().mode();
    assert_eq!(mode(&new), mode(&other));
}

#[test]
fn tracks_that_can_not_be_stored() {
    let refused = |clip: &Clip| {
        let folder = Folder::with("source", clip);
        let error = folder.open("source").plan(folder.path("new.mp4"));
        match error.expect_err("it is refused").kind {
            ErrorKind::Refused { track, reason } => (track, reason),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        refused(&Clip::load("talk.enc.mp4")),
        (Some(0), Refusal::Mp4(WriteError::Packed))
    );
}

/// The lines about a plan after the ones that show the new file, with only the names of files.
fn notes(clip: &Clip, from: u64) -> Vec<String> {
    let folder = Folder::with("source.mp4", clip);
    let source = folder.open("source.mp4");
    let new = folder.path("new.mp4");
    let plan = if from == 0 {
        source.plan(new)
    } else {
        source.range(Duration::from_millis(from)..).plan(new)
    };
    let text = plan.expect("planned").to_string();
    let lines = text.lines().skip_while(|line| !line.starts_with("copies "));
    let start = format!("{}/", folder.0.path().display());
    lines.map(|line| line.replace(&start, "")).collect()
}

/// `characterization`: what people read, reviewed by eye. Change it on purpose only.
#[test]
fn a_plan_as_text() {
    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    let part = source.range(Duration::from_millis(700)..Duration::from_millis(1700));
    let plan = part.plan(folder.path("new.mp4")).expect("planned");
    let expected = "\
new.mp4  MP4  0:00.999  9.3 kB  75 kb/s
  0  video  H.264  160x90, 29.97 fps    0:00.999
  1  audio  AAC    48000 Hz, 1 channel  0:00.999  eng
copies talk.mp4 from 0:00.701 to 0:01.700
hidden in track 0: 0:00.200 before the start, 0:00.035 after the end, 1.1 kB
hidden in track 1: 0:00.253 before the start, 0:00.007 after the end, 535 bytes
not copied: sbgp, sgpd
";
    let start = format!("{}/", folder.0.path().display());
    assert_eq!(plan.to_string().replace(&start, ""), expected);

    // Nothing is new about what a whole copy hides.
    let whole = notes(&Clip::load("talk.mp4"), 0);
    assert_eq!(whole, ["copies source.mp4"]);
}

#[test]
fn caveats_as_text() {
    let mut movie = Movie::new(
        1000,
        [
            Strip::video(12_800, [512; 50]),
            Strip::pcm(9600),
            Strip::pcm(96_000),
        ],
    );
    movie.tracks[2].is_enabled = false;
    movie.extra = atom(*b"udta", &atom(*b"chpl", &[0; 9]));
    let expected = [
        "copies tracks 0 and 2 of source.mp4 from 0:01.000 to its end at 0:02.000",
        "left out: track 1, which has nothing to copy then",
        "not enabled: track 2, which players may leave out",
        "outdated: the list of chapters (chpl) is copied and still about the source",
    ];
    assert_eq!(notes(&movie.clip(), 1000), expected);
    // Chapters are still right if nothing was cut.
    assert_eq!(
        notes(&movie.clip(), 0),
        [
            "copies source.mp4",
            "not enabled: track 2, which players may leave out"
        ]
    );

    // A tag of one track, as iTunes writes it.
    movie.extra = atom(
        *b"udta",
        &atom(
            *b"meta",
            &[&[0; 4][..], &atom(*b"ilst", b"iTunSMPB")].concat(),
        ),
    );
    let last = notes(&movie.clip(), 1000).pop();
    let expected = "outdated: a tag on where sound starts and ends (iTunSMPB) is copied and still about \
                    the source";
    assert_eq!(last.as_deref(), Some(expected));
}

/// Only a fragment can say that nothing was there for a while.
#[test]
fn gaps_between_fragments_are_reported() {
    let mut clip = Clip::load("talk.frag.mp4");
    // When each of the two tracks starts in each of the four fragments.
    let starts: Vec<_> = clip.0.windows(4).enumerate().collect();
    let starts = starts.into_iter().filter(|(_, name)| *name == b"tfdt");
    let starts: Vec<_> = starts.map(|(at, _)| at + 8).collect();
    let last = clip.0[starts[6]..].first_chunk_mut().expect("eight bytes");
    *last = (u64::from_be_bytes(*last) + 15_000).to_be_bytes();
    let expected = [
        "copies source.mp4",
        "gaps: 1 in track 0 of up to 0:00.500, filled by the frames before",
    ];
    assert_eq!(notes(&clip, 0), expected);
}

/// The text names what is not copied, but not all of it if that is much.
#[test]
fn many_things_that_are_not_copied() {
    let clip = Movie::new(1000, [Strip::pcm(480)]).clip();
    let others =
        (0..30_u8).flat_map(|name| atom([b'x', b'x', b'a' + name / 10, b'0' + name % 10], &[]));
    let clip = Clip([clip.0, others.collect()].concat());
    let line = notes(&clip, 0).pop().expect("a line");
    let expected = "not copied: xxa0, xxa1, xxa2, xxa3, xxa4, xxa5, xxa6, xxa7, xxa8, xxa9, and 20 other names";
    assert_eq!(line, expected);
}

/// What is in the index is copied even if something else has the same name.
#[test]
fn only_what_is_not_copied_is_counted() {
    for (inside, outside) in [(1, 0), (0, 2), (1, 2), (2, 1)] {
        let mut movie = Movie::new(1000, [Strip::pcm(480)]);
        movie.extra = atom(*b"xxxx", &[1; 16]).repeat(inside);
        let mut clip = movie.clip();
        clip.0.extend(atom(*b"xxxx", &[2; 100]).repeat(outside));
        let expected = match outside {
            0 => "copies source.mp4",
            1 => "not copied: xxxx",
            _ => "not copied: xxxx (2 times)",
        };
        let line = notes(&clip, 0).pop();
        assert_eq!(line.as_deref(), Some(expected), "{inside} and {outside}");
    }
}

/// The name of the temporary file must not be longer than what was asked for.
#[test]
fn the_longest_name() {
    let folder = Folder::with_clip("tone.pcm.mp4");
    let new = folder.path(&format!("{}.mp4", "n".repeat(251)));
    let plan = folder.open("tone.pcm.mp4").plan(&new).expect("planned");
    plan.run().expect("written");
}

/// Most of what is taken of one track is small, and some of it is larger than what is copied at once.
#[test]
fn pieces_of_all_sizes() {
    let mut video = Strip::video(1000, [40; 60]);
    for (sample, size) in video
        .samples
        .iter_mut()
        .zip([90_000, 300, 1_100_000].into_iter().cycle())
    {
        sample.body.resize(size, 7);
    }
    let bodies: Vec<_> = video
        .samples
        .iter()
        .map(|sample| sample.body.clone())
        .collect();
    let folder = Folder::with(
        "source.mp4",
        &Movie::new(1000, [video, Strip::pcm(120_000)]).clip(),
    );
    let new = folder.path("new.mp4");
    let source = folder.open("source.mp4");
    source
        .keep([0])
        .plan(&new)
        .expect("planned")
        .run()
        .expect("written");
    let bytes = fs::read(&new).expect("read");
    assert!(bytes.ends_with(&bodies.concat()));
}

/// Damaged tables can say that a frame starts within the one before it.
#[test]
fn pieces_that_overlap() {
    const LARGE: usize = 1 << 20;

    let path = |table| TABLES.into_iter().chain([table]).collect::<Vec<_>>();
    let mut video = Strip::video(1000, [40; 3]);
    let count = (0..LARGE).zip((0..=250_u8).cycle());
    video.samples[1].body = count.map(|(_, byte)| byte).collect();
    let clip = Movie::new(1000, [video]).clip();
    let mut starts = Vec::new();
    // The first ends early, and the last starts 100 bytes before the end of the second.
    let clip = clip.rewrite(&path(b"stsz"), |table| {
        table[12..16].copy_from_slice(&words(&[10]));
    });
    let clip = clip.rewrite(&path(b"stco"), |table| {
        let offsets = table[8..].as_chunks::<4>().0.iter();
        starts = offsets.map(|&at| u32::from_be_bytes(at) as usize).collect();
        starts[2] = starts[1] + LARGE - 100;
        let last = u32::try_from(starts[2]).expect("small");
        table[16..].copy_from_slice(&words(&[last]));
    });
    let folder = Folder::with("source.mp4", &clip);
    let new = folder.path("new.mp4");
    let plan = folder.open("source.mp4").plan(&new).expect("planned");
    plan.run().expect("written");
    let sizes = [10, LARGE, 22];
    let frames = starts.iter().zip(sizes);
    let frames: Vec<_> = frames.map(|(&at, size)| &clip.0[at..at + size]).collect();
    assert!(fs::read(&new).expect("read").ends_with(&frames.concat()));
}

/// A table can claim billions of samples in a few bytes, all in one chunk that goes on past the end.
#[test]
fn a_claim_of_billions_of_samples() {
    let movie = Movie::new(1000, [Strip::pcm(480)]);
    let path = |table| TABLES.into_iter().chain([table]).collect::<Vec<_>>();
    let clip = movie.clip();
    let clip = clip.rewrite(&path(b"stsz"), |table| *table = words(&[0, 4, u32::MAX]));
    let clip = clip.rewrite(&path(b"stts"), |table| *table = words(&[0, 1, u32::MAX, 1]));
    let clip = clip.rewrite(&path(b"stsc"), |table| {
        *table = words(&[0, 1, 1, u32::MAX, 1]);
    });
    let folder = Folder::with("source.mp4", &clip);
    let source = folder.open("source.mp4");
    let new = folder.path("new.mp4");
    let kind = source.plan(&new).expect_err("it is not there").kind;
    assert!(matches!(kind, ErrorKind::NoFrames), "{kind:?}");
    let part = source.range(Duration::from_millis(1)..);
    let kind = part.plan(&new).expect_err("it is not there").kind;
    assert!(matches!(kind, ErrorKind::NothingPlays), "{kind:?}");
}
