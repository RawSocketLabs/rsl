//! A byte-range playlist over exactly one continuous transport program.

use std::fs;
use std::time::Duration;

use media::{Container, ErrorKind, HlsPlan, Kind};
use media_mpegts::{AvcMuxer, Packet};
use media_types::{Clock, Span};

use crate::clip::Clip;
use crate::plan::Folder;

fn starts_with_program_and_idr(bytes: &[u8]) {
    let mut packets = bytes
        .as_chunks::<{ Packet::SIZE }>()
        .0
        .iter()
        .map(|part| Packet::read(part).unwrap());
    assert_eq!(packets.next().unwrap().pid(), Packet::PAT);
    assert_eq!(packets.next().unwrap().pid(), AvcMuxer::MAP_PID);
    let first = packets.next().unwrap();
    assert_eq!(first.pid(), AvcMuxer::VIDEO_PID);
    assert!(first.adaptation().unwrap().random_access());

    // Each range must also open on its own with working program tables.
    let source = media::spool(bytes).unwrap();
    source
        .elementary(0)
        .unwrap()
        .write(std::io::sink())
        .unwrap();
}

#[test]
fn segments_do_not_change_the_transport_bytes_or_clock() {
    for name in ["talk.mp4", "talk.frag.mp4"] {
        let input = media::open(Clip::path(name)).unwrap();
        let selection = input.only(Kind::Video);
        let copy = selection.plan_as(Container::MpegTs).unwrap();
        let mut expected = Vec::new();
        copy.write(&mut expected).unwrap();

        // The two-second fixture has an IDR every 15 pictures (500.5 ms).
        for (ms, groups) in [
            (0, &[1_u64, 1, 1, 1][..]),
            (1_001, &[2, 2]),
            (1_002, &[3, 1]),
            (1_502, &[4]),
        ] {
            let count = groups.len();
            let plan = selection
                .hls()
                .mpeg_ts()
                .segment_duration(Duration::from_millis(ms))
                .prepare()
                .unwrap();
            assert_eq!(plan.media_name(), "media.ts");
            assert_eq!(plan.media().tracks(), [0]);
            assert_eq!(plan.media().caveats(), copy.caveats());
            let mut bytes = Vec::new();
            plan.media().write(&mut bytes).unwrap();
            assert_eq!(bytes, expected);
            let text = plan.playlist();
            assert!(text.starts_with("#EXTM3U\n#EXT-X-VERSION:4\n"));
            assert!(!text.contains("#EXT-X-MAP"));
            assert!(!text.contains("INDEPENDENT-SEGMENTS"));
            assert!(text.ends_with("#EXT-X-ENDLIST\n"));
            assert_eq!(text.matches("#EXTINF:").count(), count);

            let layout = plan.segments();
            assert_eq!(layout.initialization, 0..0);
            assert_eq!(layout.media.len(), count);
            let mut offset = 0;
            let mut ticks = 0;
            for (part, &gops) in layout.media.iter().zip(groups) {
                let length = part.bytes.end - part.bytes.start;
                assert_eq!(length % 188, 0);
                assert_eq!(part.bytes.start, offset);
                ticks += gops * 45_045;
                assert_eq!(part.end, Span::new(ticks, Clock::per_second(90_000)));
                let time = Duration::from_micros(gops * 500_500);
                assert!(text.contains(&format!(
                    "#EXTINF:{}.{:09},\n#EXT-X-BYTERANGE:{length}@{offset}\nmedia.ts\n",
                    time.as_secs(),
                    time.subsec_nanos()
                )));
                let start = usize::try_from(offset).unwrap();
                offset = part.bytes.end;
                starts_with_program_and_idr(&bytes[start..usize::try_from(offset).unwrap()]);
            }
            assert_eq!(offset, expected.len() as u64);
        }
    }
}

#[test]
fn round_cumulative_boundaries_only_once() {
    let mut bytes = Vec::new();
    media::open(Clip::path("talk.mp4"))
        .unwrap()
        .h264()
        .key_interval(7)
        .plan_as(Container::Mp4 { fragments: None })
        .unwrap()
        .write(&mut bytes)
        .unwrap();
    let input = media::spool(&bytes[..]).unwrap();
    let plan = input
        .hls()
        .segment_duration(Duration::ZERO)
        .mpeg_ts()
        .prepare()
        .unwrap();
    let parts = &plan.segments().media;
    assert_eq!(parts.len(), 9);
    let mut total = Duration::ZERO;
    let mut intervals = plan
        .playlist()
        .lines()
        .filter_map(|s| s.strip_prefix("#EXTINF:"));
    for (index, segment) in parts.iter().enumerate() {
        let frames = ((index as u64 + 1) * 7).min(60);
        assert_eq!(segment.end.ticks, frames * 3_003);
        let text = intervals
            .next()
            .unwrap()
            .strip_prefix("0.")
            .unwrap()
            .strip_suffix(',')
            .unwrap();
        total += Duration::from_nanos(text.parse().unwrap());
        assert_eq!(total, segment.end.to_duration());
    }
    assert_eq!(intervals.next(), None);
    assert_eq!(total, Duration::from_millis(2002));
}

#[test]
fn no_silent_track_loss_or_cut() {
    let input = media::open(Clip::path("talk.mp4")).unwrap();
    for plan in [input.hls(), input.only(Kind::Audio).hls()] {
        assert!(matches!(
            plan.mpeg_ts().prepare().unwrap_err().kind,
            ErrorKind::TransportInput
        ));
    }
    let cut = input
        .keep([0])
        .range(Duration::ZERO..Duration::from_secs(1));
    assert!(matches!(
        cut.hls().mpeg_ts().prepare().unwrap_err().kind,
        ErrorKind::TransportRange
    ));
}

#[test]
fn publish_the_named_pair_or_nothing() {
    if !HlsPlan::DIRECTORY_OUTPUT {
        return;
    }
    let folder = Folder::with_clip("talk.mp4");
    let input = folder.open("talk.mp4");
    let plan = input.keep([0]).hls().mpeg_ts().prepare().unwrap();
    let late = plan.clone().named(folder.path("taken")).unwrap();
    let output = folder.path("out");
    let named = plan.clone().named(&output).unwrap();
    assert!(named.to_string().contains("1 segment in media.ts"));
    assert_eq!(folder.names(), ["talk.mp4"]);
    named.run().unwrap();
    assert_eq!(
        fs::read_to_string(output.join("index.m3u8")).unwrap(),
        plan.playlist()
    );
    let mut expected = Vec::new();
    plan.media().write(&mut expected).unwrap();
    assert_eq!(fs::read(output.join(plan.media_name())).unwrap(), expected);
    assert_eq!(fs::read_dir(output).unwrap().count(), 2);

    fs::create_dir(folder.path("taken")).unwrap();
    assert!(matches!(late.run().unwrap_err().kind, ErrorKind::Exists));
    assert_eq!(fs::read_dir(folder.path("taken")).unwrap().count(), 0);
    let stale = plan.named(folder.path("stale")).unwrap();
    fs::write(folder.path("talk.mp4"), b"changed").unwrap();
    assert!(matches!(stale.run().unwrap_err().kind, ErrorKind::Changed));
    assert_eq!(folder.names(), ["out", "taken", "talk.mp4"]);
}
