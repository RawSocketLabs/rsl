//! On-demand delivery through the regular media copy plans.

mod transport;

use std::fs;
use std::time::Duration;

use media::{Action, Container, ErrorKind, Kind, Stored};

use crate::clip::Clip;
use crate::cut::millis;
use crate::movie::{Movie, Strip};
use crate::plan::Folder;

/// Packet data in decode order, without the MP4 boxes.
fn payloads(bytes: &[u8]) -> Vec<Vec<Vec<u8>>> {
    let movie = media::spool(bytes).unwrap();
    let Stored::Mp4(stored) = movie.stored() else {
        panic!()
    };
    let mut tracks = vec![Vec::new(); movie.tracks().len()];
    for samples in &stored.samples {
        for packet in samples.packets() {
            let mut data = Vec::new();
            for range in packet.payload.ranges() {
                let at = usize::try_from(range.start).unwrap();
                let end = usize::try_from(range.end).unwrap();
                data.extend_from_slice(&bytes[at..end]);
            }
            tracks[samples.track as usize].push(data);
        }
    }
    tracks
}

#[test]
fn copies_the_same_packets_as_fragmented_mp4_and_addresses_them_all() {
    for name in [
        "talk.mp4",
        "talk.frag.mp4",
        "talk.mkv",
        "talk.webm",
        "turn.mp4",
        "x264.mp4",
        "av1.webm",
        "tone.mp3.mp4",
    ] {
        let source = media::open(Clip::path(name)).unwrap();
        let copy = source
            .plan_as(Container::Mp4 {
                fragments: Some(Duration::ZERO),
            })
            .unwrap();
        let mut ordinary = Vec::new();
        copy.write(&mut ordinary).unwrap();

        let plan = source
            .hls()
            .segment_duration(Duration::ZERO)
            .prepare()
            .unwrap();
        let mut media = Vec::new();
        plan.media().write(&mut media).unwrap();
        assert_eq!(payloads(&media), payloads(&ordinary), "{name}");
        assert_eq!(plan.media().tracks(), copy.tracks());
        assert_eq!(plan.media().range(), copy.range());
        assert_eq!(plan.media_name(), "media.mp4");
        let playlist = plan.playlist();
        let layout = plan.segments();
        assert_eq!(layout.initialization.start, 0);
        let mut at = layout.initialization.end;
        assert!(playlist.contains(&format!("URI=\"media.mp4\",BYTERANGE=\"{at}@0\"\n")));
        assert!(!playlist.contains("INDEPENDENT-SEGMENTS"));
        assert_eq!(playlist.matches("#EXTINF:").count(), layout.media.len());
        let mut previous = Duration::ZERO;
        for segment in &layout.media {
            assert_eq!(segment.bytes.start, at);
            let offset = usize::try_from(at).unwrap();
            assert_eq!(&media[offset + 4..offset + 8], b"moof");
            let end = segment.end.to_duration();
            let length = segment.bytes.end - at;
            let elapsed = end.checked_sub(previous).unwrap();
            let expected = format!(
                "#EXTINF:{}.{:09},\n#EXT-X-BYTERANGE:{length}@{at}\nmedia.mp4\n",
                elapsed.as_secs(),
                elapsed.subsec_nanos()
            );
            assert!(playlist.contains(&expected), "{name} {playlist}");
            previous = end;
            at = segment.bytes.end;
        }
        assert_eq!(at, media.len() as u64);
        assert!(playlist.ends_with("#EXT-X-ENDLIST\n"));
    }
}

#[test]
fn plan_matches_the_files_and_will_not_replace_them() {
    let folder = Folder::with_clip("talk.mp4");
    let input = folder.open("talk.mp4");
    let directory = folder.path("stream");
    let plan = input
        .hls()
        .segment_duration(millis(700))
        .plan(&directory)
        .unwrap();
    assert_eq!(folder.names(), ["talk.mp4"]);
    assert_eq!(plan.segments().media.len(), 2);
    assert!(plan.to_string().contains("2 segments in media.mp4"));
    if !media::HlsPlan::DIRECTORY_OUTPUT {
        let error = plan.run().unwrap_err();
        assert!(
            matches!(error.kind, ErrorKind::Io(e) if e.kind() == std::io::ErrorKind::Unsupported)
        );
        assert_eq!(folder.names(), ["talk.mp4"]);
        return;
    }
    plan.run().unwrap();

    let output = media::open(directory.join("media.mp4")).unwrap();
    assert_eq!(output.tracks(), plan.media().result().tracks());
    assert_eq!(output.size(), plan.media().result().size());
    assert_eq!(output.length().unwrap().span().to_duration(), millis(2002));
    assert_eq!(
        fs::read_to_string(directory.join("index.m3u8")).unwrap(),
        plan.playlist()
    );
    assert!(matches!(plan.run().unwrap_err().kind, ErrorKind::Exists));
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 2);
    assert_eq!(folder.names(), ["stream", "talk.mp4"]);
}

#[test]
fn cuts_and_track_selection_follow_the_copy_plan() {
    let source = media::open(Clip::path("talk.mp4")).unwrap();
    let selection = source.only(Kind::Video).range(millis(700)..millis(1700));
    let copy = selection
        .plan_as(Container::Mp4 {
            fragments: Some(Duration::from_secs(6)),
        })
        .unwrap();
    let plan = selection.hls().prepare().unwrap();
    assert_eq!(plan.media().tracks(), [0]);
    assert_eq!(plan.media().range(), copy.range());
    assert_eq!(plan.media().caveats(), copy.caveats());
    assert!(plan.media().range().unwrap().start < millis(700));
    assert_eq!(plan.segments().media.len(), 1);

    let audio = source
        .only(Kind::Audio)
        .hls()
        .segment_duration(Duration::ZERO)
        .prepare()
        .unwrap();
    assert_eq!(audio.media().tracks(), [1]);
    assert_eq!(audio.segments().media.len(), 2);
    assert_eq!(audio.segments().media[1].end.to_duration(), millis(2000));
}

#[test]
fn refuses_ambiguous_and_non_media_tracks_until_selected() {
    let track = || Strip::video(1000, [100; 10]);
    for other in [track(), track().with_handler(*b"text")] {
        let clip = Movie::new(1000, [track(), other]).clip();
        let source = media::spool(&clip.0[..]).unwrap();
        let error = source.hls().prepare().unwrap_err();
        match source.tracks()[1].kind {
            Kind::Video => assert!(matches!(error.kind, ErrorKind::HlsVideos(v) if v == [0,1])),
            _ => assert!(matches!(error.kind, ErrorKind::HlsTrack(1))),
        }
        let plan = source.keep([0]).hls().prepare().unwrap();
        assert_eq!(plan.media().tracks(), [0]);
    }
}

#[test]
fn auxiliary_video_is_not_a_standalone_picture_track() {
    let auxiliary = Strip::video(1000, [100; 5])
        .with_handler(*b"auxv")
        .with_keys(&[]);
    let clip = Movie::new(1000, [auxiliary]).clip();
    let source = media::spool(&clip.0[..]).unwrap();
    assert!(matches!(
        source.hls().prepare().unwrap_err().kind,
        ErrorKind::HlsTrack(0)
    ));
}

#[test]
fn stale_source_leaves_no_directory_or_playlist() {
    if !media::HlsPlan::DIRECTORY_OUTPUT {
        return;
    }
    let folder = Folder::with_clip("talk.mp4");
    let plan = folder
        .open("talk.mp4")
        .hls()
        .plan(folder.path("out"))
        .unwrap();
    fs::write(folder.path("talk.mp4"), b"changed").unwrap();
    assert!(matches!(plan.run().unwrap_err().kind, ErrorKind::Changed));
    assert_eq!(folder.names(), ["talk.mp4"]);
}

#[test]
fn refuses_even_empty_directories_and_late_arrivals() {
    let error = media::HlsPlan::check_directory("").unwrap_err();
    assert!(matches!(error.kind, ErrorKind::Io(e) if e.kind() == std::io::ErrorKind::InvalidInput));
    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    let dir = folder.path("out");
    let plan = source.hls().plan(&dir).unwrap();
    media::HlsPlan::check_directory(&dir).unwrap();
    let nested = dir.join("no-parent");
    let error = media::HlsPlan::check_directory(&nested).unwrap_err();
    assert!(matches!(error.kind, ErrorKind::Io(e) if e.kind() == std::io::ErrorKind::NotFound));
    fs::create_dir(&dir).unwrap();
    let error = source.hls().plan(&dir).unwrap_err();
    assert_eq!(error.action, Action::Write);
    assert!(matches!(error.kind, ErrorKind::Exists));
    assert!(matches!(plan.run().unwrap_err().kind, ErrorKind::Exists));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    let file = folder.path("also");
    let plan = source.hls().prepare().unwrap().named(&file).unwrap();
    fs::write(&file, b"keep").unwrap();
    assert!(matches!(plan.run().unwrap_err().kind, ErrorKind::Exists));
    assert_eq!(fs::read(&file).unwrap(), b"keep");
}

#[cfg(unix)]
#[test]
fn refuses_a_dangling_symlink() {
    let folder = Folder::with_clip("talk.mp4");
    let dir = folder.path("out");
    std::os::unix::fs::symlink("missing", &dir).unwrap();
    let error = media::HlsPlan::check_directory(folder.path("out/")).unwrap_err();
    assert!(matches!(error.kind, ErrorKind::Exists));
    let source = folder.open("talk.mp4");
    assert!(matches!(
        source.hls().plan(&dir).unwrap_err().kind,
        ErrorKind::Exists
    ));
}

#[test]
fn video_cuts_preserve_the_whole_audio_tail() {
    let video = Strip::video(1000, [100; 20]);
    let movie = Movie::new(1000, [video, crate::convert::opus(500)]).clip();
    let source = media::spool(&movie.0[..]).unwrap();
    let plan = source
        .hls()
        .segment_duration(millis(700))
        .prepare()
        .unwrap();
    let ends: Vec<_> = plan
        .segments()
        .media
        .iter()
        .map(|s| s.end.to_duration())
        .collect();
    assert_eq!(ends, [millis(1000), millis(5000)]);
    assert!(plan.playlist().contains("#EXT-X-TARGETDURATION:4\n"));
    assert!(plan.playlist().contains("#EXTINF:4.000000000,\n"));
}

#[test]
fn every_third_of_a_second_adds_up_without_drift() {
    let video = Strip::video(3, [1; 3]).with_keys(&[0, 1, 2]);
    let movie = Movie::new(3, [video]).clip();
    let source = media::spool(&movie.0[..]).unwrap();
    let plan = source
        .hls()
        .segment_duration(Duration::ZERO)
        .prepare()
        .unwrap();
    let times: Vec<_> = plan
        .playlist()
        .lines()
        .filter_map(|line| line.strip_prefix("#EXTINF:"))
        .collect();
    assert_eq!(times, ["0.333333333,", "0.333333334,", "0.333333333,"]);
}

#[test]
fn alternate_sound_needs_an_explicit_choice_in_a_single_media_playlist() {
    let source = media::open(Clip::path("voices.mkv")).unwrap();
    let error = source.hls().prepare().unwrap_err();
    assert!(matches!(error.kind, ErrorKind::SeveralTracks(v) if v == [1,2]));
    for sound in [1, 2] {
        let plan = source.keep([0, sound]).hls().prepare().unwrap();
        assert_eq!(plan.media().tracks(), [0, sound]);
    }
}
