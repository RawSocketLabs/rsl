//! Exact media playlist bytes and declared segment boundaries.

use core::time::Duration;
use hls::{Segment, Vod};

#[test]
fn initialization_excludes_the_index_and_each_segment_has_its_own_offset() {
    let segments = [
        Segment {
            bytes: 820..1020,
            duration: Duration::from_millis(6006),
        },
        Segment {
            bytes: 1020..1032,
            duration: Duration::from_nanos(41),
        },
    ];
    let vod = Vod::new("a-1_~.mp4", 0..762, &segments).unwrap();
    assert_eq!(
        vod.to_string(),
        concat!(
            "#EXTM3U\n",
            "#EXT-X-VERSION:6\n",
            "#EXT-X-TARGETDURATION:7\n",
            "#EXT-X-PLAYLIST-TYPE:VOD\n",
            "#EXT-X-MAP:URI=\"a-1_~.mp4\",BYTERANGE=\"762@0\"\n",
            "#EXTINF:6.006000000,\n",
            "#EXT-X-BYTERANGE:200@820\n",
            "a-1_~.mp4\n",
            "#EXTINF:0.000000041,\n",
            "#EXT-X-BYTERANGE:12@1020\n",
            "a-1_~.mp4\n",
            "#EXT-X-ENDLIST\n"
        )
    );
}

#[test]
fn explicit_independence_and_large_file_offsets() {
    let end = u64::MAX;
    let segments = [Segment {
        bytes: end - 7..end,
        duration: Duration::from_secs(3),
    }];
    let mut vod = Vod::new("v.mp4", 20..55, &segments).unwrap();
    assert_eq!(vod.target_duration, 3);
    vod.independent = true;
    let text = vod.to_string();
    assert!(text.contains("#EXT-X-INDEPENDENT-SEGMENTS\n"));
    assert!(text.contains("BYTERANGE=\"35@20\""));
    assert!(text.contains("#EXT-X-BYTERANGE:7@18446744073709551608\n"));
}

#[test]
fn largest_segment_sets_the_target_even_when_it_is_last() {
    let segments = [
        Segment {
            bytes: 10..20,
            duration: Duration::from_millis(5),
        },
        Segment {
            bytes: 20..30,
            duration: Duration::from_nanos(9_000_000_001),
        },
    ];
    let vod = Vod::new("v", 0..10, &segments).unwrap();
    assert_eq!(vod.target_duration, 10);
    assert_eq!(
        Vod::new("v", 0..10, &segments[..1])
            .unwrap()
            .target_duration,
        1
    );
}

#[test]
fn transport_segments_carry_their_own_tables() {
    let segments = [
        Segment {
            bytes: 0..1880,
            duration: Duration::from_millis(2002),
        },
        Segment {
            bytes: 1880..2444,
            duration: Duration::from_secs(1),
        },
    ];
    let mut vod = Vod::mpeg_ts("media.ts", &segments).unwrap();
    assert_eq!(vod.target_duration, 3);
    assert_eq!(
        vod.to_string(),
        concat!(
            "#EXTM3U\n",
            "#EXT-X-VERSION:4\n",
            "#EXT-X-TARGETDURATION:3\n",
            "#EXT-X-PLAYLIST-TYPE:VOD\n",
            "#EXTINF:2.002000000,\n",
            "#EXT-X-BYTERANGE:1880@0\n",
            "media.ts\n",
            "#EXTINF:1.000000000,\n",
            "#EXT-X-BYTERANGE:564@1880\n",
            "media.ts\n",
            "#EXT-X-ENDLIST\n",
        )
    );
    vod.independent = true;
    assert!(vod.to_string().contains("#EXT-X-INDEPENDENT-SEGMENTS\n"));
}
