# DASH on demand

Write a static MPEG-DASH manifest for AVC video, AAC-LC audio or both.
For a single progressive H.264 track, put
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
assert!(text.contains("avc1.640015"));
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

## Add audio

Write an AAC-LC presentation by itself with `audio.to_string()`, or combine
it with the video above. The audio files are `audio-init.mp4`, `audio-1.m4s`,
`audio-2.m4s` and so on. Each track keeps its own segment boundaries.

```rust
use dash::Aac;

let sound = [
    Segment { duration: 49_152, bytes: 2749 },
    Segment { duration: 47_872, bytes: 2723 },
];
let audio = Aac::new(48_000, 1, 0, 1024, 96_000, &sound).unwrap();
let both = mpd.with_audio(&audio).unwrap();
assert_eq!(both.duration(), std::time::Duration::from_secs(2));
let text = both.to_string();
assert!(text.contains("audio-$Number$.m4s"));
```

Pass the sample rate, channel count, first coded timestamp, first audible
timestamp, number of audible samples per channel and files, in that order.
Here the first audio file starts at zero and includes 1,024 priming samples.
The player presents tick 1,024 at the start of the Period. The last audio
frame has only 768 ticks in the file. The two files contain 97,024 ticks
in total and play for exactly two seconds. Priming moves the deadline for
the second download forward by 1,024 ticks. The advertised bandwidth
covers both the peak file rate and the cumulative bytes due by each file's
first audible sample, given one longest file of initial buffering.

For combined output, the shorter track sets the Period duration. The player
shows the last picture for 2 ms less in this example. Both final frames
must still overlap the Period. To keep readers that ignore manifest offsets
in sync, place the first audible sample and the first picture at the same
instant on their raw clocks too. For example, video tick 2,005 at 30 kHz
and audible tick 3,208 at 48 kHz both start at 401/6000 seconds. The first
coded audio timestamp in that case is 2,184.

Use a single clear `mp4a.40.2` configuration at 44.1 or 48 kHz, with one
or two channels. Keep complete 1,024-sample access units. Start each
file at a type 1 stream access point and include all the priming in the
first file. The first file must also play some audio. Omit MP4 edits and
use the MPD for playback timing. See [DASH-IF IOP 4.3](https://dashif.org/docs/DASH-IF-IOP-v4.3.pdf)
§6.3.3.2 and the audio examples in [ETSI TS 103 285](https://www.etsi.org/deliver/etsi_ts/103200_103299/103285/01.04.01_60/ts_103285v010401p.pdf)
Annex B.

## What to supply for video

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
