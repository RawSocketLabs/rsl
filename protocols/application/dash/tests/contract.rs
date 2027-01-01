//! Namespace, addressing, timing and buffering of one static MPD.

use core::time::Duration;

use dash::{Avc, Segment, Vod};
use xml::{Document, Name};

const NS: &str = "urn:mpeg:dash:schema:mpd:2011";
const VIDEO: Avc = Avc {
    profile: [100, 0, 31],
    width: 1280,
    height: 720,
    frame_ticks: 1001,
};

#[test]
fn numbered_segments_start_at_the_first_media_pts() {
    let parts = [
        Segment {
            duration: 30_030,
            bytes: 301_000,
        },
        Segment {
            duration: 30_030,
            bytes: 250_000,
        },
        Segment {
            duration: 2002,
            bytes: 25_000,
        },
        Segment {
            duration: 30_030,
            bytes: 120_000,
        },
    ];
    let vod = Vod::new(VIDEO, 30_000, 2002, &parts).unwrap();
    assert_eq!(vod.duration, Duration::from_nanos(3_069_733_333));
    assert_eq!(vod.min_buffer_time, Duration::from_millis(1001));

    // The shortest segment sets the rate. At 25 kB in 2002/30000 s,
    // 2,997,002 bit/s is just too slow.
    assert_eq!(vod.bandwidth, 2_997_003);
    let text = vod.to_string();
    assert!(text.starts_with(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" ",
    )));
    let document = Document::parse(text.as_bytes()).unwrap();
    let root = document.root();
    assert_eq!(root.name(), Name::new(NS, "MPD"));
    assert_eq!(root.attribute("type").unwrap(), "static");
    assert_eq!(
        root.attribute("profiles").unwrap(),
        "urn:mpeg:dash:profile:isoff-live:2011"
    );
    assert_eq!(
        root.attribute("mediaPresentationDuration").unwrap(),
        "PT3.069733333S"
    );
    assert_eq!(root.attribute("minBufferTime").unwrap(), "PT1.001000000S");
    let period = root.child((NS, "Period")).unwrap();
    assert_eq!(period.attribute("start").unwrap(), "PT0S");
    assert_eq!(
        period.attribute("duration").unwrap(),
        root.attribute("mediaPresentationDuration").unwrap()
    );
    let set = period.child((NS, "AdaptationSet")).unwrap();
    for (key, value) in [
        ("mimeType", "video/mp4"),
        ("contentType", "video"),
        ("segmentAlignment", "true"),
        ("startWithSAP", "1"),
        ("width", "1280"),
        ("height", "720"),
        ("frameRate", "30000/1001"),
        ("par", "16:9"),
        ("scanType", "progressive"),
    ] {
        assert_eq!(set.attribute(key).unwrap(), value);
    }
    let video = set.child((NS, "Representation")).unwrap();
    assert_eq!(video.attribute("codecs").unwrap(), "avc1.64001F");
    assert_eq!(video.attribute("bandwidth").unwrap(), "2997003");
    assert_eq!(video.attribute("sar").unwrap(), "1:1");
    let template = video.child((NS, "SegmentTemplate")).unwrap();
    for (key, value) in [
        ("initialization", "init.mp4"),
        ("media", "$Number$.m4s"),
        ("startNumber", "1"),
        ("timescale", "30000"),
        ("presentationTimeOffset", "2002"),
    ] {
        assert_eq!(template.attribute(key).unwrap(), value);
    }
    let timeline = template.child((NS, "SegmentTimeline")).unwrap();
    let runs: Vec<_> = timeline
        .children_named((NS, "S"))
        .map(|s| {
            (
                s.find_attribute("t"),
                s.attribute("d").unwrap(),
                s.find_attribute("r"),
            )
        })
        .collect();
    assert_eq!(
        runs,
        [
            (Some("2002"), "30030", Some("1")),
            (None, "2002", None),
            (None, "30030", None),
        ]
    );
}

#[test]
fn repeating_thirds_leave_no_rounding_error_in_the_timeline() {
    let video = Avc {
        frame_ticks: 1,
        ..VIDEO
    };
    let segments = vec![
        Segment {
            bytes: 2,
            duration: 1,
        };
        3000
    ];
    let vod = Vod::new(video, 3, 0, &segments).unwrap();
    assert_eq!(vod.duration, Duration::from_secs(1000));
    assert_eq!(vod.min_buffer_time, Duration::from_nanos(333_333_334));
    assert_eq!(vod.bandwidth, 48);
    let text = vod.to_string();
    assert!(text.contains(r#"mediaPresentationDuration="PT1000S""#));
    assert!(text.contains(r#"<S t="0" d="1" r="2999"/>"#));
    assert_eq!(text.matches("<S ").count(), 1);
}

#[test]
fn exact_integral_rates_and_single_frame_files() {
    let video = Avc {
        frame_ticks: 3750,
        ..VIDEO
    };
    let parts = [Segment {
        duration: 3750,
        bytes: 81,
    }];
    let vod = Vod::new(video, 90_000, 0, &parts).unwrap();
    assert_eq!(vod.bandwidth, 15_552);
    let text = vod.to_string();
    assert!(text.contains(r#"frameRate="24/1""#));
    assert!(text.contains(r#"<S t="0" d="3750"/>"#));
}
