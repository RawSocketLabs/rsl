//! Sources that come through a pipe, and new files that go into one.

use std::io::{self, ErrorKind as IoErrorKind, Read, Write};
use std::{fs, thread};

use media::media_isobmff::Samples;
use media::{Action, Caveat, Container, Coverage, Error, ErrorKind, Note, Source, Stored};

use crate::clip::Clip;
use crate::cut::millis;
use crate::plan::Folder;

/// Gives a few bytes at a time, and is interrupted before each time. Then it ends, or fails.
struct Pipe<'a> {
    left: &'a [u8],
    is_ready: bool,
    fails: bool,
}

impl<'a> Pipe<'a> {
    const fn new(left: &'a [u8]) -> Self {
        Self {
            left,
            is_ready: false,
            fails: false,
        }
    }
}

impl Read for Pipe<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.is_ready = !self.is_ready;
        if self.is_ready {
            return Err(IoErrorKind::Interrupted.into());
        }
        if self.left.is_empty() && self.fails {
            return Err(IoErrorKind::ConnectionReset.into());
        }
        let len = buffer.len().min(997);
        self.left.read(&mut buffer[..len])
    }
}

/// Takes some bytes, and then goes away as `head` does.
struct Closing(usize);

impl Write for Closing {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.0.min(bytes.len());
        self.0 -= count;
        if count == 0 {
            return Err(IoErrorKind::BrokenPipe.into());
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn spool(clip: &Clip) -> Source {
    media::spool(Pipe::new(&clip.0)).expect("it opens")
}

/// The bytes of a new file.
#[track_caller]
fn written(source: &Source, range: Option<(u64, u64)>, container: Container) -> Vec<u8> {
    let part = match range {
        Some((from, to)) => source.range(millis(from)..millis(to)),
        None => source.range(..),
    };
    let plan = part.plan_as(container).expect("planned");
    let mut out = Vec::new();
    plan.write(&mut out).expect("written");
    assert_eq!(out.len() as u64, plan.result().size());
    out
}

fn is_io(error: &Error, action: Action, kind: IoErrorKind) -> bool {
    error.action == action && matches!(&error.kind, ErrorKind::Io(cause) if cause.kind() == kind)
}

#[test]
fn a_pipe_is_as_good_as_a_file() {
    const MP4: Container = Container::Mp4 { fragments: None };
    let made = [
        ("talk.mp4", MP4),
        ("talk.mp4", Container::Matroska),
        ("talk.frag.mp4", MP4),
        ("talk.mkv", MP4),
        ("talk.mkv", Container::Matroska),
    ];
    for (name, container) in made {
        let clip = Clip::load(name);
        let folder = Folder::with(name, &clip);
        let (file, piped) = (folder.open(name), spool(&clip));
        assert_eq!(piped.stored(), file.stored());
        assert_eq!(piped.path(), None);
        let text = file.to_string();
        let path = folder.path(name);
        let expected = text.replace(path.to_str().expect("text"), "piped input");
        assert_eq!(piped.to_string(), expected);
        for range in [None, Some((400, 1400))] {
            let expected = written(&file, range, container);
            assert_eq!(written(&piped, range, container), expected, "{name}");
        }
    }
}

/// So nothing is waited for in vain.
#[test]
fn a_new_name_is_checked_before_there_is_a_source() {
    let folder = Folder::with_clip("talk.mp4");
    let of_new = |name| Container::of_new(folder.path(name));
    let mp4 = Container::Mp4 { fragments: None };
    assert_eq!(of_new("new.m4a").expect("it is free"), mp4);
    let error = of_new("talk.mp4").expect_err("it is there");
    assert!(matches!(error.kind, ErrorKind::Exists), "{error:?}");
    let error = of_new("new.txt").expect_err("no kind");
    assert!(matches!(error.kind, ErrorKind::UnknownName), "{error:?}");
    assert_eq!(error.action, Action::Write);
}

#[test]
fn every_kind_of_file_can_be_made_again() {
    for (name, expected) in [
        ("talk.frag.mp4", Container::Mp4 { fragments: None }),
        ("talk.mkv", Container::Matroska),
    ] {
        let source = spool(&Clip::load(name));
        let same = Container::of_source(&source).expect("it can be made");
        assert_eq!(same, expected, "{name}");
        written(&source, None, expected);
    }
}

/// What goes into a pipe is what would be in the file.
#[test]
fn a_new_file_is_the_same_in_a_pipe() {
    let folder = Folder::with_clip("talk.mp4");
    let plan = folder.open("talk.mp4").plan_as(Container::Matroska);
    let plan = plan.expect("planned");
    let mut out = Vec::new();
    plan.write(&mut out).expect("written");
    let new = folder.path("new.mkv");
    plan.named(&new).expect("free").run().expect("written");
    assert_eq!(fs::read(&new).expect("there"), out);
}

/// The copy has one place where the system reads next, so readers that move it must not disturb each other.
#[test]
fn many_can_read_what_was_piped() {
    let source = spool(&Clip::load("talk.mp4"));
    let expected = written(&source, None, Container::Matroska);
    thread::scope(|scope| {
        let all = [(); 8].map(|()| scope.spawn(|| written(&source, None, Container::Matroska)));
        for one in all {
            assert_eq!(one.join().expect("it ends"), expected);
        }
    });
}

#[cfg(unix)]
#[test]
fn the_copy_has_no_name_and_outlives_the_source() {
    let folder = Folder::with_clip("talk.mp4");
    let clip = Clip::load("talk.mp4");
    let place = folder.path("place");
    fs::create_dir(&place).expect("made");
    let source = media::spool_in(&clip.0[..], &place).expect("it opens");
    assert_eq!(fs::read_dir(&place).expect("there").count(), 0);

    let plan = source.plan(folder.path("new.mp4")).expect("planned");
    drop(source);
    plan.run().expect("written");
    assert!(plan.to_string().contains("copies piped input\n"), "{plan}");
}

/// Nothing tells a program that failed from one that is done, other than what is missing.
#[test]
fn a_pipe_that_ends_early() {
    for name in ["talk.frag.mp4", "talk.mkv"] {
        let clip = Clip::load(name);
        let source = media::spool(&clip.0[..clip.0.len() / 2]).expect("its tracks are there");
        let plan = source.plan_as(Container::Matroska).expect("planned");
        assert_eq!(plan.caveats().first(), Some(&Caveat::Damaged), "{name}");
    }
}

/// The last fragment is listed, and its frames are not there. No atom is cut off by that.
#[test]
fn a_pipe_that_ends_before_the_frames_of_a_fragment() {
    let clip = Clip::load("talk.frag.mp4");
    let Stored::Mp4(stored) = spool(&clip).stored().clone() else {
        panic!("it is MP4");
    };
    let last = stored.samples.last().expect("a fragment").atom.at;
    let moof = clip.0[..usize::try_from(last).expect("small")]
        .windows(4)
        .rposition(|code| code == b"moof")
        .expect("it is in one")
        - 4;
    let len = u32::from_be_bytes(clip.0[moof..moof + 4].try_into().expect("four"));
    let there = &clip.0[..moof + len as usize];
    let ends = stored.samples.iter().filter_map(Samples::data_end);
    let missing = ends.max().expect("frames") - there.len() as u64;

    let source = media::spool(there).expect("its tracks are there");
    assert_eq!(source.coverage(), &Coverage::Whole);
    assert_eq!(source.notes().first(), Some(&Note::CutShort { missing }));
    for container in [Container::Mp4 { fragments: None }, Container::Matroska] {
        let plan = source.plan_as(container).expect("planned");
        assert_eq!(plan.caveats().first(), Some(&Caveat::Damaged), "{plan}");
    }
}

#[test]
fn what_follows_the_end_is_named() {
    let mut clip = Clip::load("talk.mp4");
    let at = clip.0.len() as u64;
    clip.0.extend([0; 7]);
    let source = spool(&clip);
    for container in [Container::Mp4 { fragments: None }, Container::Matroska] {
        let plan = source.plan_as(container).expect("planned");
        assert!(plan.caveats().contains(&Caveat::Trailing { at }), "{plan}");
    }
}

/// So this ends, and does not fill the disk.
#[test]
fn what_can_not_be_media_is_not_stored() {
    let error = media::spool(io::repeat(b'y')).expect_err("it is no file");
    assert!(matches!(error.kind, ErrorKind::UnknownFormat), "{error:?}");
    assert_eq!(error.to_string(), "can't open piped input");
}

#[test]
fn what_can_go_wrong_with_what_is_piped() {
    let clip = Clip::load("talk.mp4");
    let mut pipe = Pipe::new(&clip.0);
    pipe.fails = true;
    let error = media::spool(pipe).expect_err("it breaks off");
    assert!(
        is_io(&error, Action::Open, IoErrorKind::ConnectionReset),
        "{error:?}"
    );
    assert_eq!(error.to_string(), "can't open piped input");

    let folder = Folder::with_clip("talk.mp4");
    let place = folder.path("absent");
    let error = media::spool_in(&clip.0[..], &place).expect_err("there is no folder");
    assert!(
        is_io(&error, Action::Store, IoErrorKind::NotFound),
        "{error:?}"
    );
    let expected = format!("can't store piped input in {}", place.display());
    assert_eq!(error.to_string(), expected);

    let error = media::spool(io::empty()).expect_err("it is empty");
    assert!(matches!(error.kind, ErrorKind::Empty));
    let error = media::spool(&b"no media at all"[..]).expect_err("it is text");
    assert!(matches!(error.kind, ErrorKind::UnknownFormat));
}

#[test]
fn what_can_go_wrong_with_what_goes_into_a_pipe() {
    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    let plan = source.plan_as(Container::Matroska).expect("planned");
    for taken in [0, 1000] {
        let error = plan.write(Closing(taken)).expect_err("nobody reads it");
        assert!(
            is_io(&error, Action::Write, IoErrorKind::BrokenPipe),
            "{error:?}"
        );
        assert_eq!(error.to_string(), "can't write new file");
    }

    let clip = Clip::load("talk.mkv");
    fs::write(folder.path("talk.mp4"), &clip.0).expect("written");
    let error = plan.write(io::sink()).expect_err("it is another file");
    assert!(matches!(error.kind, ErrorKind::Changed), "{error:?}");
    assert_eq!(
        (error.action, error.path),
        (Action::Copy, folder.path("talk.mp4"))
    );
}

#[test]
fn the_original_includes_every_byte_regardless_of_inspection() {
    let folder = Folder::with_clip("talk.mp4");
    let path = folder.path("talk.mp4");
    let mut bytes = fs::read(&path).unwrap();
    // Cross two 256 KiB boundaries with distinct bytes in each chunk.
    bytes.extend((0_u32..131_073).flat_map(u32::to_be_bytes));
    fs::write(&path, &bytes).unwrap();
    let opened = folder.open("talk.mp4");
    let spooled = media::spool(Pipe::new(&bytes)).unwrap();
    for source in [&opened, &spooled, &spooled] {
        let mut out = Vec::new();
        source.write_original(&mut out).unwrap();
        assert_eq!(out, bytes);
        let error = source.write_original(Closing(100)).unwrap_err();
        assert!(is_io(&error, Action::Write, IoErrorKind::BrokenPipe));
    }
    fs::write(&path, b"changed").unwrap();
    let mut sink = Vec::new();
    let error = opened.write_original(&mut sink).unwrap_err();
    assert!(matches!(error.kind, ErrorKind::Changed));
    assert_eq!(sink, [] as [u8; 0]);
    spooled.write_original(&mut sink).unwrap();
    assert_eq!(sink, bytes);
}

#[test]
fn check_the_original_after_the_last_write_too() {
    /// Change the source when the caller flushes this sink.
    struct Replace(std::path::PathBuf);

    impl Write for Replace {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            fs::write(&self.0, b"changed")
        }
    }

    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    let planned = source.plan(folder.path("other.mkv")).unwrap();
    fs::write(folder.path("other.mkv"), b"unrelated").unwrap();
    let error = planned.result().write_original(io::sink()).unwrap_err();
    assert!(is_io(&error, Action::Copy, IoErrorKind::NotFound));
    let error = source
        .write_original(Replace(folder.path("talk.mp4")))
        .unwrap_err();
    assert!(matches!(error.kind, ErrorKind::Changed));
}

#[test]
fn a_buffered_copy_stops_after_the_first_write_error() {
    /// Short first write, then a one-off failure. A retry would succeed.
    #[derive(Default)]
    struct FailOnce {
        calls: usize,
        written: usize,
    }

    impl Write for FailOnce {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.calls += 1;
            let n = match self.calls {
                1 => bytes.len().min(7),
                2 => return Err(IoErrorKind::BrokenPipe.into()),
                _ => bytes.len(),
            };
            self.written += n;
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let source = media::open(Clip::path("talk.mp4")).unwrap();
    let plan = source.plan_as(Container::Matroska).unwrap();
    for original in [false, true] {
        let mut sink = FailOnce::default();
        let result = if original {
            source.write_original(&mut sink)
        } else {
            plan.write(&mut sink)
        };
        assert!(is_io(
            &result.unwrap_err(),
            Action::Write,
            IoErrorKind::BrokenPipe
        ));
        assert_eq!((sink.calls, sink.written), (2, 7));
    }
}
