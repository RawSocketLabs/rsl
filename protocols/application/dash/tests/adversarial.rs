//! Invalid descriptions, peak rates and the edges of the sample clock.

use core::time::Duration;

use dash::{Avc, Error, Segment, Vod};

const VIDEO: Avc = Avc {
    profile: [66, 0xC0, 31],
    width: 480,
    height: 270,
    frame_ticks: 1,
};
const ONE: Segment = Segment {
    duration: 1,
    bytes: 1,
};

#[test]
fn empty_and_partial_pictures() {
    assert_eq!(Vod::new(VIDEO, 1, 0, &[]), Err(Error::Empty));
    for video in [
        Avc { width: 0, ..VIDEO },
        Avc { height: 0, ..VIDEO },
        Avc {
            frame_ticks: 0,
            ..VIDEO
        },
    ] {
        assert_eq!(Vod::new(video, 1, 0, &[ONE]), Err(Error::Video));
    }
    for part in [Segment { bytes: 0, ..ONE }, Segment { duration: 0, ..ONE }] {
        assert_eq!(Vod::new(VIDEO, 1, 0, &[ONE, part]), Err(Error::Segment(1)));
    }
    let video = Avc {
        frame_ticks: 2,
        ..VIDEO
    };
    assert_eq!(Vod::new(video, 2, 0, &[ONE]), Err(Error::Segment(0)));
}

#[test]
fn the_offset_and_the_last_interval_must_fit_together() {
    assert_eq!(Vod::new(VIDEO, 0, 0, &[ONE]), Err(Error::Timeline));
    assert_eq!(
        Vod::new(VIDEO, 1, u64::MAX - 1, &[ONE, ONE]),
        Err(Error::Timeline)
    );
    let last = (1_u64 << 53) - 1;
    let mut vod = Vod::new(VIDEO, 1, last - 1, &[ONE]).unwrap();
    assert_eq!(vod.duration, Duration::from_secs(1));
    assert_eq!(Vod::new(VIDEO, 1, last, &[ONE]), Err(Error::Timeline));
    assert_eq!(
        Vod::new(VIDEO, 1, last - 1, &[ONE, ONE]),
        Err(Error::Timeline)
    );
    let long = [Segment {
        duration: 1 << 53,
        bytes: 1,
    }];
    assert_eq!(Vod::new(VIDEO, 1, 0, &long), Err(Error::Timeline));

    // The raw path can exercise a client's 64-bit parser.
    vod.presentation_time_offset = u64::MAX - 1;
    assert!(
        vod.to_string()
            .contains(r#"<S t="18446744073709551614" d="1"/>"#)
    );
}

#[test]
fn bit_rate_is_rounded_up_before_checking_the_limit() {
    let bytes = u64::from(u32::MAX);
    let limit = [Segment { duration: 8, bytes }];
    assert_eq!(Vod::new(VIDEO, 1, 0, &limit).unwrap().bandwidth, u32::MAX);
    let too_fast = [Segment {
        duration: 16,
        bytes: 2 * bytes + 1,
    }];
    assert_eq!(Vod::new(VIDEO, 1, 0, &too_fast), Err(Error::Bandwidth));
    let huge = [Segment {
        duration: 1,
        bytes: u64::MAX,
    }];
    assert_eq!(Vod::new(VIDEO, u32::MAX, 0, &huge), Err(Error::Bandwidth));
}

#[test]
fn fractional_seconds_can_round_up_to_a_whole_buffer_second() {
    let parts = [Segment {
        duration: u64::from(u32::MAX) - 1,
        ..ONE
    }];
    let vod = Vod::new(VIDEO, u32::MAX, 0, &parts).unwrap();
    assert_eq!(vod.min_buffer_time, Duration::from_secs(1));
    assert_eq!(vod.duration, Duration::from_nanos(999_999_999));
    assert_eq!(vod.bandwidth, 9);
}

#[test]
fn raw_invalid_fields_can_be_rendered_for_player_tests() {
    let mut vod = Vod::new(VIDEO, 1, 0, &[ONE]).unwrap();
    vod.timescale = 0;
    vod.video.frame_ticks = 0;
    vod.video.width = 0;
    vod.video.height = 0;
    vod.bandwidth = 0;
    vod.segments = &[];
    let text = vod.to_string();
    assert!(text.contains(r#"frameRate="0/0""#));
    assert!(text.contains(r#"par="0:0""#));
    assert!(!text.contains("<S "));
}
