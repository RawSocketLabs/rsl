//! MPD times and byte-for-byte verification of the numbered files.

use std::fs;
use std::time::Duration;

use media::{DashPlan, ErrorKind, Kind};

use crate::clip::Clip;
use crate::movie::Movie;
use crate::mpegts::avc_track;

#[test]
fn the_manifest_alone_removes_the_picture_reordering_delay() {
    for file in ["talk.mp4", "talk.frag.mp4"] {
        let source = media::open(Clip::path(file)).unwrap();
        let plan = source
            .only(Kind::Video)
            .dash()
            .segment_duration(Duration::from_secs(1))
            .prepare()
            .unwrap();
        let offset = 2002;
        assert_eq!(plan.presentation_time_offset(), offset);
        let media::Stored::Mp4(stored) = plan.media().result().stored() else {
            panic!()
        };
        assert_eq!(stored.tracks[0].timing.edits, []);
        let first = stored.samples[0].packets().next().unwrap();
        assert_eq!((first.dts, first.pts), (Some(0), Some(2002)));
        assert_eq!(plan.media().tracks(), [0]);
        assert_eq!(plan.bandwidth(), 25_887);
        assert_eq!(plan.segments().media.len(), 2);
        let text = plan.manifest();
        for expected in [
            r#"duration="PT2.002000000S""#.to_owned(),
            r#"frameRate="30000/1001""#.to_owned(),
            r#"codecs="avc1.640015""#.to_owned(),
            format!(r#"timescale="30000" presentationTimeOffset="{offset}""#),
            format!(r#"<S t="{offset}" d="30030" r="1"/>"#),
        ] {
            assert!(text.contains(&expected), "{expected}: {text}");
        }
        let mut whole = Vec::new();
        plan.media().write(&mut whole).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let out = folder.path().join("program");
        let plan = plan.named(&out).unwrap();
        assert_eq!(plan.directory(), out);
        assert!(!out.exists());
        if !DashPlan::DIRECTORY_OUTPUT {
            continue;
        }
        plan.run().unwrap();
        assert_eq!(fs::read_dir(&out).unwrap().count(), 4);
        assert_eq!(
            fs::read_to_string(out.join("index.mpd")).unwrap(),
            plan.manifest()
        );
        let mut bytes = fs::read(out.join("init.mp4")).unwrap();
        assert_eq!(plan.segments().initialization, 0..bytes.len() as u64);
        for (i, part) in plan.segments().media.iter().enumerate() {
            assert_eq!(part.bytes.start, bytes.len() as u64);
            bytes.extend(fs::read(out.join(format!("{}.m4s", i + 1))).unwrap());
            assert_eq!(part.bytes.end, bytes.len() as u64);
            assert_eq!(part.end.clock.ticks_per_second(), 30_000);
            assert_eq!(part.end.ticks, 30_030 * (i as u64 + 1));
        }
        assert_eq!(bytes, whole);
        assert!(matches!(plan.run().unwrap_err().kind, ErrorKind::Exists));
    }
}

#[test]
fn original_clock_survives_when_90_khz_would_require_rounding() {
    let mut track = avc_track();
    track.clock = 24_000;
    let source = media::spool(&Movie::new(24_000, [track]).clip().0[..]).unwrap();
    let plan = source.dash().prepare().unwrap();
    assert_eq!(plan.segments().media[0].end.ticks, 2002);
    assert!(plan.manifest().contains(r#"frameRate="24000/1001""#));
    assert!(plan.manifest().contains(r#"timescale="24000""#));
}

#[test]
fn selection_must_be_one_complete_clear_primary_video() {
    let movie = media::open(Clip::path("talk.mp4")).unwrap();
    for selection in [
        movie.keep([0, 1]),
        movie.only(Kind::Audio),
        movie.only(Kind::Video).range(..Duration::from_secs(1)),
    ] {
        assert!(matches!(
            selection.dash().prepare().unwrap_err().kind,
            ErrorKind::DashInput
        ));
    }
    for name in ["talk.mkv", "talk.enc.mp4", "turn.mp4"] {
        let movie = media::open(Clip::path(name)).unwrap();
        assert!(movie.only(Kind::Video).dash().prepare().is_err(), "{name}");
    }
}

#[test]
fn a_false_sync_sample_cannot_start_an_independent_file() {
    let track = avc_track().with_keys(&[0, 1]);
    let source = media::spool(&Movie::new(30_000, [track]).clip().0[..]).unwrap();
    let result = source.dash().segment_duration(Duration::ZERO).prepare();
    assert!(matches!(
        result.unwrap_err().kind,
        ErrorKind::Refused {
            track: Some(0),
            reason: media::Refusal::DashAccess
        }
    ));
}

#[test]
fn reject_gaps_variable_durations_duplicate_slots_and_trimming() {
    let mut variable = avc_track();
    variable.samples[1].duration = 1000;
    for track in [
        variable,
        avc_track().shifted([0, 1]),
        avc_track().shifted([1001, 0]),
        avc_track().with_edits(&[[1001, 0, 1 << 16]]),
    ] {
        let source = media::spool(&Movie::new(30_000, [track]).clip().0[..]).unwrap();
        assert!(source.dash().prepare().is_err());
    }
}

#[test]
fn an_existing_name_a_late_arrival_and_a_changed_source_are_safe() {
    let folder = crate::plan::Folder::with_clip("talk.mp4");
    let movie = folder.open("talk.mp4");
    let out = folder.path("out");
    let plan = movie.only(Kind::Video).dash().plan(&out).unwrap();
    let other = folder.path("other");
    let stale = movie.only(Kind::Video).dash().plan(&other).unwrap();
    fs::create_dir(&out).unwrap();
    assert!(matches!(
        DashPlan::check_directory(&out).unwrap_err().kind,
        ErrorKind::Exists
    ));
    assert!(matches!(plan.run().unwrap_err().kind, ErrorKind::Exists));
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    if DashPlan::DIRECTORY_OUTPUT {
        fs::write(folder.path("talk.mp4"), b"changed").unwrap();
        assert!(matches!(stale.run().unwrap_err().kind, ErrorKind::Changed));
        assert_eq!(folder.names(), ["out", "talk.mp4"]);
    }
}

#[test]
fn do_not_retry_a_failed_file_or_publish_the_manifest() {
    let movie = media::open(Clip::path("talk.mp4")).unwrap();
    let plan = movie
        .only(Kind::Video)
        .dash()
        .segment_duration(Duration::ZERO)
        .prepare()
        .unwrap();
    let mut names = Vec::new();
    let error = plan
        .write(|name| {
            names.push(name.to_owned());
            if names.len() == 2 {
                return Err(std::io::Error::other("cannot open the first segment"));
            }
            Ok(std::io::sink())
        })
        .unwrap_err();
    assert!(matches!(error.kind, ErrorKind::Io(_)));
    assert_eq!(error.path, std::path::Path::new("1.m4s"));
    assert_eq!(names, ["init.mp4", "1.m4s"]);
}

#[test]
fn each_output_accepts_short_writes_and_closes_before_the_next() {
    use std::cell::{Cell, RefCell};
    use std::io::{self, Write};

    /// One open object in storage that consumes no more than 37 bytes at once.
    struct Object<'a> {
        open: &'a Cell<bool>,
        bytes: &'a RefCell<Vec<u8>>,
        flushed: bool,
    }

    impl Write for Object<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let count = bytes.len().min(37);
            self.bytes.borrow_mut().extend_from_slice(&bytes[..count]);
            self.flushed = false;
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushed = true;
            Ok(())
        }
    }

    impl Drop for Object<'_> {
        fn drop(&mut self) {
            assert!(self.flushed);
            self.open.set(false);
        }
    }

    let movie = media::spool(&Clip::load("talk.mp4").0[..]).unwrap();
    let plan = movie
        .only(Kind::Video)
        .dash()
        .segment_duration(Duration::from_secs(1))
        .prepare()
        .unwrap();
    let mut expected = Vec::new();
    plan.media().write(&mut expected).unwrap();
    expected.extend_from_slice(plan.manifest().as_bytes());

    let open = Cell::new(false);
    let bytes = RefCell::new(Vec::new());
    let mut names = Vec::new();
    plan.write(|name| {
        assert!(!open.replace(true));
        names.push(name.to_owned());
        Ok(Object {
            open: &open,
            bytes: &bytes,
            flushed: false,
        })
    })
    .unwrap();
    assert!(!open.get());
    assert_eq!(names, ["init.mp4", "1.m4s", "2.m4s", "index.mpd"]);
    assert_eq!(bytes.into_inner(), expected);
}

#[test]
fn failed_media_flush_never_opens_the_next_writer() {
    use std::io::{self, Write};

    /// A writer that reports storage failure only on flush.
    struct Full(Option<io::ErrorKind>);
    impl Write for Full {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.take().map_or(Ok(()), |kind| Err(kind.into()))
        }
    }

    let movie = media::open(Clip::path("talk.mp4")).unwrap();
    let plan = movie.only(Kind::Video).dash().prepare().unwrap();
    for why in [io::ErrorKind::StorageFull, io::ErrorKind::Interrupted] {
        let mut names = Vec::new();
        let error = plan
            .write(|name| {
                names.push(name.to_owned());
                Ok(Full(Some(why)))
            })
            .unwrap_err();
        assert!(matches!(error.kind, ErrorKind::Io(e) if e.kind() == why));
        assert_eq!(error.path, std::path::Path::new("init.mp4"));
        assert_eq!(names, ["init.mp4"]);
    }
}

#[test]
fn an_edit_hiding_the_first_idr_cannot_widen_on_copy() {
    let track = avc_track().with_edits(&[[1001, 1001, 1 << 16]]);
    let source = media::spool(&Movie::new(30_000, [track]).clip().0[..]).unwrap();
    assert!(matches!(
        source.dash().prepare().unwrap_err().kind,
        ErrorKind::Refused {
            track: Some(0),
            reason: media::Refusal::Edits,
        }
    ));
}

/// Use the four distinct IDRs with no intervening predictive frames.
fn independent_pictures() -> crate::movie::Strip {
    let original = Clip::load("talk.mp4");
    let movie = original.open().unwrap();
    let media::Stored::Mp4(stored) = movie.stored() else {
        panic!()
    };
    let mut track = avc_track();
    let first = track.samples[0].clone();
    track.samples = stored.samples[0]
        .packets()
        .filter(|p| p.key)
        .map(|p| {
            let bytes = p.payload.ranges().next().unwrap();
            let mut sample = first.clone();
            sample.body = original.0
                [usize::try_from(bytes.start).unwrap()..usize::try_from(bytes.end).unwrap()]
                .to_vec();
            sample
        })
        .collect();
    assert_eq!(track.samples.len(), 4);
    track
}

#[test]
fn a_minimum_just_longer_than_one_picture_always_needs_two() {
    let source = media::spool(&Movie::new(30_000, [independent_pictures()]).clip().0[..]).unwrap();
    for (nanos, ends) in [
        (33_366_666, vec![1001, 2002, 3003, 4004]),
        (33_366_667, vec![2002, 4004]),
    ] {
        let plan = source
            .dash()
            .segment_duration(Duration::from_nanos(nanos))
            .prepare()
            .unwrap();
        let actual: Vec<_> = plan.segments().media.iter().map(|s| s.end.ticks).collect();
        assert_eq!(actual, ends, "{nanos}");
    }
}

#[test]
fn the_remux_cannot_fill_a_gap_to_restore_a_constant_frame_rate() {
    use crate::clip::{atom, words};

    let mut track = independent_pictures();
    track.samples.truncate(2);
    track.samples[0].duration = 1000;
    let source = media::spool(&Movie::new(30_000, [track]).clip().0[..]).unwrap();
    let mut bytes = Vec::new();
    source
        .only(Kind::Video)
        .plan_as(media::Container::Mp4 {
            fragments: Some(Duration::ZERO),
        })
        .unwrap()
        .write(&mut bytes)
        .unwrap();

    // Leave one tick empty after the first picture. Ordinary remuxing
    // covers that tick by extending the first sample to match the second.
    let tfdt = |at| atom(*b"tfdt", &words(&[1 << 24, 0, at]));
    let clip = Clip(bytes).patch(&tfdt(1000), &tfdt(1001));
    let source = media::spool(&clip.0[..]).unwrap();
    let error = source.dash().prepare().unwrap_err();
    assert!(
        matches!(
            error.kind,
            ErrorKind::Refused {
                track: Some(0),
                reason: media::Refusal::DashTiming,
            }
        ),
        "{error:?}"
    );
}

#[test]
fn recheck_the_source_after_closing_the_last_segment_and_the_manifest() {
    use std::io::{self, Write};

    struct Sink(Option<std::path::PathBuf>);

    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for Sink {
        fn drop(&mut self) {
            if let Some(path) = &self.0 {
                fs::write(path, b"changed").unwrap();
            }
        }
    }

    for change_at in ["1.m4s", "index.mpd"] {
        let folder = crate::plan::Folder::with_clip("talk.mp4");
        let movie = folder.open("talk.mp4");
        let plan = movie.only(Kind::Video).dash().prepare().unwrap();
        let mut names = Vec::new();
        let result = plan.write(|name| {
            names.push(name.to_owned());
            Ok(Sink((name == change_at).then(|| folder.path("talk.mp4"))))
        });
        assert!(matches!(result.unwrap_err().kind, ErrorKind::Changed));
        assert_eq!(names.last().unwrap(), change_at);
    }
}

#[test]
fn interrupted_file_creation_is_not_a_retryable_payload_write() {
    let movie = media::open(Clip::path("talk.mp4")).unwrap();
    let plan = movie.only(Kind::Video).dash().prepare().unwrap();
    let mut names = Vec::new();
    let result = plan.write(|name| {
        names.push(name.to_owned());
        if names.len() == 2 {
            Err(std::io::ErrorKind::Interrupted.into())
        } else {
            Ok(std::io::sink())
        }
    });
    let error = result.unwrap_err();
    assert!(matches!(error.kind, ErrorKind::Io(e) if e.kind() == std::io::ErrorKind::Interrupted));
    assert_eq!(error.path, std::path::Path::new("1.m4s"));
    assert_eq!(names, ["init.mp4", "1.m4s"]);
}
