# DASH video on demand

Write a static MPEG-DASH manifest for one progressive H.264 track. Put
`index.mpd` beside `init.mp4`, `1.m4s`, `2.m4s` and the remaining numbered
files. An ordinary web server can serve each file in full.

```rust
use dash::{Avc, Segment, Vod};

let video = Avc { profile: [100, 0, 21], width: 160, height: 90, frame_ticks: 1001 };
let parts = [
    Segment { duration: 30_030, bytes: 3203 },
    Segment { duration: 30_030, bytes: 3239 },
];
let mpd = Vod::new(video, 30_000, 2002, &parts).unwrap();
let text = mpd.to_string();
```

The example describes 60 frames at 30000/1001 fps. The first frame decodes
at tick zero and is displayed at tick 2,002 on a 30 kHz clock. The manifest
maps that tick to playback time zero with `presentationTimeOffset="2002"`.
Each segment lasts 30,030 ticks, so one entry describes both.

```xml
<SegmentTimeline>
  <S t="2002" d="30030" r="1"/>
</SegmentTimeline>
```

The 3,239-byte second file sets the peak rate of 25,887 bits/s. With a
1.001-second buffer, a receiver starting at either segment can download
the whole file before its first picture is due. Fetch the initialization
file before playing the media.

## What to supply

- Use one unencrypted `avc1` sample description with square pixels, a
  constant picture duration and a single configuration in `init.mp4`.
  Copy the three bytes after `configurationVersion` in `avcC` to `profile`.
- Each media file starts with an IDR picture that comes first in both
  decode and presentation order. Include one or more complete movie
  fragments with continuous timestamps and no gaps between files.
- Pass the first presentation timestamp on the unedited track clock.
  Add the first sample's composition offset to its decode time. Omit
  the MP4 edit list so the same picture appears after a seek even if
  a player ignores edits. For a source with hidden pictures or gaps,
  resolve them before packaging. A single offset cannot represent cuts.
- All sample times, including the final endpoint, must be less than 2⁵³
  ticks to stay exact in JavaScript players.
- The writer checks arithmetic. It never opens the files. Its public
  fields also let callers format deliberately inconsistent descriptions.

The presentation uses the ISO BMFF live profile's numbered segment template
with `type="static"`. The ISO BMFF on-demand profile uses a single indexed
file instead. See [DASH-IF IOP 4.3](https://dashif.org/docs/DASH-IF-IOP-v4.3.pdf)
§§3.2.2.2, 3.2.4, 3.2.8 and 3.2.11, the [DASH-IF timing model](https://dashif.org/Guidelines-TimingModel/)
on explicit addressing, and [RFC 6381 §3.3](https://www.rfc-editor.org/rfc/rfc6381#section-3.3).
The [catalog](../../../standards.toml) records editions and access.
