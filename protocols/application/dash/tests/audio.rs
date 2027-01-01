//! Audio starts, rate signaling and the exact overlap of two representations.

use core::time::Duration;

use dash::{Aac, Avc, Error, Segment, Vod};
use xml::Document;

const NS: &str = "urn:mpeg:dash:schema:mpd:2011";
const AUDIO: [Segment; 2] = [
    Segment {
        duration: 49_152,
        bytes: 2749,
    },
    Segment {
        duration: 47_872,
        bytes: 2723,
    },
];
const VIDEO: Avc = Avc {
    profile: [100, 0, 21],
    width: 160,
    height: 90,
    frame_ticks: 1001,
};
const MOVIE: [Segment; 2] = [
    Segment {
        duration: 30_030,
        bytes: 3203,
    },
    Segment {
        duration: 30_030,
        bytes: 3239,
    },
];

#[test]
fn priming_brings_the_second_download_deadline_forward() {
    let files = [Segment {
        duration: 1024,
        bytes: 256,
    }; 2];
    let audio = Aac::new(48_000, 1, 0, 1023, 1025, &files).unwrap();

    // Two complete files must arrive within the initial buffer plus
    // the one audible tick before the second file starts.
    assert_eq!(audio.bandwidth, 191_813);
    assert_eq!(audio.min_buffer_time, Duration::from_nanos(21_333_334));
    assert!(audio.to_string().contains(r#"d="1024" r="1""#));

    let plain = Aac::new(48_000, 1, 0, 0, 2048, &files).unwrap();
    assert_eq!(plain.bandwidth, 96_000);

    // The tightest deadline can come after the second download.
    let mut varied = [files[0]; 3];
    varied[2].duration = 2048;
    varied[2].bytes = 512;
    let later = Aac::new(48_000, 1, 0, 1023, 3073, &varied).unwrap();
    assert_eq!(later.bandwidth, 127_959);

    let large = [Segment {
        duration: 1024,
        bytes: 8_000_000,
    }; 2];
    assert_eq!(
        Aac::new(48_000, 1, 0, 1023, 1025, &large),
        Err(Error::Bandwidth)
    );
}

#[test]
fn the_first_audio_file_contains_the_priming_sample() {
    let audio = Aac::new(48_000, 1, 2184, 3208, 96_000, &AUDIO).unwrap();
    assert_eq!(audio.duration, Duration::from_secs(2));
    assert_eq!(audio.min_buffer_time, Duration::from_millis(1024));
    assert_eq!(audio.bandwidth, 21_843);
    let text = audio.to_string();
    let doc = Document::parse(text.as_bytes()).unwrap();
    let root = doc.root();
    assert_eq!(root.attribute("mediaPresentationDuration").unwrap(), "PT2S");
    assert_eq!(root.attribute("minBufferTime").unwrap(), "PT1.024000000S");
    let period = root.child((NS, "Period")).unwrap();
    let mut sets = period.children_named((NS, "AdaptationSet"));
    let set = sets.next().unwrap();
    assert!(sets.next().is_none());
    for (attribute, value) in [
        ("audioSamplingRate", "48000"),
        ("mimeType", "audio/mp4"),
        ("contentType", "audio"),
        ("startWithSAP", "1"),
    ] {
        assert_eq!(set.attribute(attribute).unwrap(), value);
    }
    let channels = set.child((NS, "AudioChannelConfiguration")).unwrap();
    assert_eq!(
        channels.attribute("schemeIdUri").unwrap(),
        "urn:mpeg:mpegB:cicp:ChannelConfiguration"
    );
    assert_eq!(channels.attribute("value").unwrap(), "1");
    let rep = set.child((NS, "Representation")).unwrap();
    assert_eq!(rep.attribute("codecs").unwrap(), "mp4a.40.2");
    assert_eq!(rep.attribute("id").unwrap(), "a");
    assert_eq!(rep.attribute("bandwidth").unwrap(), "21843");
    let template = rep.child((NS, "SegmentTemplate")).unwrap();
    for (attribute, value) in [
        ("timescale", "48000"),
        ("presentationTimeOffset", "3208"),
        ("initialization", "audio-init.mp4"),
        ("media", "audio-$Number$.m4s"),
        ("startNumber", "1"),
    ] {
        assert_eq!(template.attribute(attribute).unwrap(), value);
    }
    let timeline = template.child((NS, "SegmentTimeline")).unwrap();
    let steps: Vec<_> = timeline
        .children_named((NS, "S"))
        .map(|s| (s.find_attribute("t"), s.attribute("d").unwrap()))
        .collect();
    assert_eq!(steps, [(Some("2184"), "49152"), (None, "47872")]);
}

#[test]
fn combined_period_covers_both_timelines_through_their_last_frames() {
    let video = Vod::new(VIDEO, 30_000, 2005, &MOVIE).unwrap();
    let audio = Aac::new(48_000, 1, 2184, 3208, 96_000, &AUDIO).unwrap();
    let pair = video.with_audio(&audio).unwrap();
    assert_eq!(pair.duration(), Duration::from_secs(2));
    assert_eq!(pair.video.duration, Duration::from_millis(2002));
    assert_eq!(pair.min_buffer_time(), Duration::from_millis(1024));
    let text = pair.to_string();
    let doc = Document::parse(text.as_bytes()).unwrap();
    let root = doc.root();
    let period = root.child((NS, "Period")).unwrap();
    assert_eq!(period.attribute("duration").unwrap(), "PT2S");
    assert_eq!(root.attribute("mediaPresentationDuration").unwrap(), "PT2S");
    let reps: Vec<_> = period
        .children_named((NS, "AdaptationSet"))
        .map(|set| {
            let rep = set.child((NS, "Representation")).unwrap();
            let template = rep.child((NS, "SegmentTemplate")).unwrap();
            (
                rep.attribute("id").unwrap(),
                rep.attribute("bandwidth").unwrap(),
                template.attribute("media").unwrap(),
                template.attribute("timescale").unwrap(),
                template.attribute("presentationTimeOffset").unwrap(),
            )
        })
        .collect();
    assert_eq!(
        reps,
        [
            ("v", "25887", "$Number$.m4s", "30000", "2005"),
            ("a", "21843", "audio-$Number$.m4s", "48000", "3208"),
        ]
    );
    assert!(text.contains(r#"<S t="2005" d="30030" r="1"/>"#));
    assert!(text.contains(r#"<S t="2184" d="49152"/>"#));
}

#[test]
fn a_partial_last_audio_frame_and_an_edit_can_coincide() {
    let pair = Segment {
        duration: 22_528,
        bytes: 2400,
    };
    let files = [
        pair,
        pair,
        Segment {
            duration: 68,
            bytes: 140,
        },
    ];
    let audio = Aac::new(44_100, 2, 0, 1024, 44_100, &files).unwrap();
    let text = audio.to_string();
    assert_eq!(audio.duration, Duration::from_secs(1));
    assert!(text.contains(r#"audioSamplingRate="44100""#));
    assert!(text.contains(r#"value="2""#));
    assert!(text.contains(r#"<S t="0" d="22528" r="1"/>"#));
    assert!(text.contains(r#"<S d="68"/>"#));

    // The last 68 ticks may be trimmed down to one audible sample.
    let partial = Aac::new(44_100, 2, 0, 1024, 44_033, &files).unwrap();
    assert_eq!(partial.duration.as_nanos(), 44_033_000_000_000 / 44_100);
    assert_eq!(
        Aac::new(44_100, 2, 0, 1024, 44_032, &files),
        Err(Error::Audio)
    );
}

#[test]
fn no_file_can_be_entirely_outside_the_period() {
    let one = Segment {
        duration: 1024,
        bytes: 60,
    };
    let files = [one, one];
    let invalid = [
        (48_000, 1, 1, 0, 2048),
        (48_000, 1, 0, 1024, 1024),
        (48_000, 1, 0, 0, 1024),
        (48_000, 1, 0, 0, 2049),
        (48_000, 1, 0, 0, 0),
        (48_000, 1, 0, u64::MAX, 2),
        (32_000, 2, 0, 0, 2048),
        (44_100, 3, 0, 0, 2048),
        (44_100, 0, 0, 0, 2048),
    ];
    for (rate, count, first, offset, samples) in invalid {
        assert_eq!(
            Aac::new(rate, count, first, offset, samples, &files),
            Err(Error::Audio)
        );
    }
    assert!(Aac::new(48_000, 1, 0, 1, 2047, &files).is_ok());
    let two = Segment {
        duration: 2048,
        ..one
    };
    assert_eq!(
        Aac::new(48_000, 1, 0, 1025, 1023, &[two]),
        Err(Error::Audio)
    );
    assert_eq!(Aac::new(48_000, 1, 0, 0, 1, &[]), Err(Error::Empty));
    let short = Segment { duration: 1, ..one };
    assert_eq!(
        Aac::new(48_000, 1, 0, 0, 1025, &[short, one]),
        Err(Error::Segment(0))
    );
    let huge = Segment {
        bytes: u64::MAX,
        ..one
    };
    assert_eq!(
        Aac::new(48_000, 1, 0, 0, 1024, &[huge]),
        Err(Error::Bandwidth)
    );
    for at in [(1 << 53) - 1024, u64::MAX] {
        assert_eq!(
            Aac::new(48_000, 1, at, at, 1024, &[one]),
            Err(Error::Timeline)
        );
    }
}

#[test]
fn a_single_tick_of_overlap_is_enough_but_an_omitted_frame_is_not() {
    let clip = Segment {
        duration: 2048,
        bytes: 320,
    };
    let files = [clip];
    let shorter = [Segment {
        duration: 1024,
        bytes: 200,
    }];
    let longer = [Segment {
        duration: 3072,
        bytes: 200,
    }];
    let shorter = Vod::new(
        Avc {
            frame_ticks: 512,
            ..VIDEO
        },
        48_000,
        0,
        &shorter,
    )
    .unwrap();
    let longer = Vod::new(
        Avc {
            frame_ticks: 1024,
            ..VIDEO
        },
        48_000,
        0,
        &longer,
    )
    .unwrap();
    let audio = Aac::new(48_000, 2, 0, 0, 2048, &files).unwrap();
    assert_eq!(longer.with_audio(&audio), Err(Error::Alignment));
    assert_eq!(shorter.with_audio(&audio), Err(Error::Alignment));
    let primed = Aac::new(48_000, 2, 0, 1, 2047, &files).unwrap();
    let pair = shorter.with_audio(&primed).unwrap();
    assert_eq!(pair.duration(), Duration::from_nanos(21_333_333));
    let final_file = [Segment {
        duration: 2049,
        ..clip
    }];
    let last_tick = Aac::new(48_000, 1, 0, 0, 2049, &final_file).unwrap();
    assert!(longer.with_audio(&last_tick).is_ok());

    // Pairing recomputes derived fields and revalidates raw descriptions.
    let mut edited = audio;
    edited.duration = Duration::ZERO;
    edited.channels = 9;
    assert_eq!(shorter.with_audio(&edited), Err(Error::Audio));
}
