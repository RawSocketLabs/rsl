# HLS media playlists

Write a video-on-demand playlist for one fragmented MP4 or MPEG transport stream. Each segment
identifies a range in that file, so a web server can deliver it with
HTTP byte-range requests.

```rust
use core::time::Duration;
use hls::{Segment, Vod};

let segments = [
    Segment { bytes: 900..2700, duration: Duration::from_millis(6006) },
    Segment { bytes: 2700..4000, duration: Duration::from_millis(2100) },
];
let playlist = Vod::new("media.mp4", 0..820, &segments).unwrap();
let text = playlist.to_string();
```

This produces the following text for `index.m3u8` next to `media.mp4`.

```m3u8
#EXTM3U
#EXT-X-VERSION:6
#EXT-X-TARGETDURATION:7
#EXT-X-PLAYLIST-TYPE:VOD
#EXT-X-MAP:URI="media.mp4",BYTERANGE="820@0"
#EXTINF:6.006000000,
#EXT-X-BYTERANGE:1800@900
media.mp4
#EXTINF:2.100000000,
#EXT-X-BYTERANGE:1300@2700
media.mp4
#EXT-X-ENDLIST
```

The initialization section contains the file type and movie boxes.
The gap before the first segment can hold a segment index. Use absolute
offsets with exclusive ends. Round the times of the boundaries once and
subtract adjacent values for each duration. Set `playlist.independent`
only when every segment can be decoded on its own with the initialization
section.

## MPEG transport stream

Use `Vod::mpeg_ts` when every range contains a PAT and PMT for one program.
Place both tables first and keep timestamps and packet counters continuous
across segment boundaries. Use complete 188-byte packets throughout.

```rust
use core::time::Duration;
use hls::{Segment, Vod};

let segments = [
    Segment { bytes: 0..18_800, duration: Duration::from_millis(2002) },
    Segment { bytes: 18_800..37_600, duration: Duration::from_secs(2) },
];
let playlist = Vod::mpeg_ts("media.ts", &segments).unwrap();
let text = playlist.to_string();
```

The playlist uses version 4 and explicit offsets. There is no separate
`EXT-X-MAP`. The writer checks the byte counts. Because a resource may start
with a prefix, the caller checks that each range begins on a packet boundary
and verifies
[table contents and continuity](https://www.rfc-editor.org/rfc/rfc8216#section-3.2).

For MP4, the caller supplies the media and checks the [fragmented MP4 requirements](https://www.rfc-editor.org/rfc/rfc8216#section-3.3).
The writer uses only Rust's `core` library. It can format directly into a
`core::fmt::Write` sink. To retrieve the pinned RFC outside the checkout,
run `uv run scripts/standards.py fetch rfc8216` from the workspace root.
