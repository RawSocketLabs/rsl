//! Rejection on the checked path and formatting of raw fields.

use core::time::Duration;
use hls::{Error, Segment, Vod};

fn first() -> Segment {
    Segment {
        bytes: 10..20,
        duration: Duration::from_secs(1),
    }
}

#[test]
fn a_file_name_cannot_introduce_a_tag_or_attribute() {
    for file in [
        "",
        ".",
        "..",
        "/v",
        "#EXTM3U",
        "a/b",
        "a\\b",
        "a?b",
        "file:clip.mp4",
        "a%b",
        "a b",
        "a\"b",
        "a\r",
        "a\n#EXT-X-ENDLIST",
        "\0",
        "é",
    ] {
        assert_eq!(
            Vod::new(file, 0..10, &[first()]),
            Err(Error::FileName),
            "{file:?}"
        );
    }
}

#[test]
fn every_range_is_nonempty_and_follows_the_previous_one() {
    assert_eq!(Vod::new("v", 0..10, &[]), Err(Error::Empty));
    assert_eq!(Vod::new("v", 5..5, &[first()]), Err(Error::Initialization));
    assert_eq!(Vod::new("v", 0..11, &[first()]), Err(Error::ByteRange(0)));
    for (start, end) in [(20, 20), (22, 21), (19, 25), (0, 5)] {
        let next = Segment {
            bytes: start..end,
            ..first()
        };
        assert_eq!(
            Vod::new("v", 0..10, &[first(), next]),
            Err(Error::ByteRange(1))
        );
    }
}

#[test]
fn rounding_up_cannot_wrap() {
    for duration in [Duration::ZERO, Duration::MAX] {
        let segment = Segment {
            duration,
            ..first()
        };
        assert_eq!(Vod::new("v", 0..10, &[segment]), Err(Error::Duration(0)));
    }
    let segment = Segment {
        duration: Duration::from_secs(u64::MAX),
        ..first()
    };
    assert_eq!(
        Vod::new("v", 0..10, &[segment]).unwrap().target_duration,
        u64::MAX
    );
}

#[test]
fn raw_fields_do_not_underflow_when_edited() {
    let segments = [first()];
    let mut vod = Vod::new("v", 0..10, &segments).unwrap();
    vod.initialization.start = 100;
    assert!(vod.to_string().contains("BYTERANGE=\"0@100\""));
}

#[test]
fn whole_transport_packets_and_per_segment_table_space_are_required() {
    let good = Segment {
        bytes: 0..564,
        ..first()
    };
    let check = |segments: &[Segment]| Vod::mpeg_ts("v.ts", segments).unwrap_err();
    assert_eq!(check(&[]), Error::Empty);
    for end in [188, 376, 563, 565, 751] {
        let bad = Segment {
            bytes: 564..564 + end,
            ..first()
        };
        assert_eq!(check(&[good.clone(), bad]), Error::TransportSize(1));
    }
    assert_eq!(check(&[good.clone(), good.clone()]), Error::ByteRange(1));
    assert_eq!(
        Vod::mpeg_ts("#v", core::slice::from_ref(&good)),
        Err(Error::FileName)
    );
    for duration in [Duration::ZERO, Duration::MAX] {
        assert_eq!(
            check(&[Segment {
                duration,
                ..good.clone()
            }]),
            Error::Duration(0)
        );
    }
    let high = Segment {
        bytes: u64::MAX - 564..u64::MAX,
        ..first()
    };
    let both = [good, high];
    let text = Vod::mpeg_ts("v.ts", &both).unwrap().to_string();
    assert!(text.contains("#EXT-X-BYTERANGE:564@18446744073709551051\n"));
}
