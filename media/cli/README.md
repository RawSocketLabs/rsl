# rmedia

Works with media files from the command line. It says what is in MP4, QuickTime, Matroska, WebM, MPEG-TS, Ogg, FLAC,
WAV, JPEG, PNG, AVIF and HEIC files, makes new files from parts of them without coding anything anew, turns FLAC, Opus and WAV into
WAV, FLAC and Ogg Opus, encodes H.264 or AV1 video, packages HLS and DASH, sends RTP and SRT, serves RTSP and makes thumbnails.

```sh
cargo install --path media/cli
```

Try the examples with the [sample files](../media/tests/clips/README.md). For commands that
write media, add `--plan` to see the selected tracks, timing and warnings before creating the
destination. Some plans encode or copy to temporary storage to get the exact result.

| Task | Example |
| --- | --- |
| [Find track numbers](#look-into-a-file) | `rmedia inspect talk.mp4 --json` |
| [Copy a time range](#cut-out-a-part) | `rmedia cut talk.mp4 clip.mp4 --from 0.7 --to 1.7` |
| [Save a plan as JSON](#save-a-plan-as-json) | `rmedia cut talk.mp4 clip.mp4 --from 1 --plan --json > cut.json` |
| [Check and run a plan](#run-a-saved-plan) | `rmedia run cut.json --plan` then `rmedia run cut.json` |
| [Export subtitles](#export-subtitles) | `rmedia extract lecture.mkv notes.srt --subtitles` |
| [Save a frame](#make-a-picture-of-a-video) | `rmedia thumbnail talk.mp4 cover.png --at 1.2 --width 100` |
| [Resize a video](#resize-a-video) | `rmedia convert talk.mp4 small.mp4 --video h264 --audio copy --width 128` |
| [Encode AV1 and keep the audio](#convert-video-to-av1) | `rmedia convert talk.mp4 av1.mp4 --video av1 --audio copy` |
| [Compress audio](#make-a-small-ogg-opus-file) | `rmedia convert talk.flac voice.opus` |
| [Package HLS](#serve-a-video-on-demand-with-hls) | `rmedia hls talk.mp4 stream --segment-duration 1` |
| [Package DASH](#serve-a-video-on-demand-with-dash) | `rmedia dash talk.mp4 show --segment-duration 1` |
| [Serve a track over RTSP](#serve-a-track-over-rtsp) | `rmedia rtsp talk.mp4 --video --plan` |
| [Send video over SRT](#send-video-over-srt) | `rmedia srt talk.mp4 127.0.0.1:9000 --video --plan` |
| [Send video over RTP](#send-video-over-rtp) | `rmedia rtp talk.mp4 127.0.0.1:5004 --video --plan` |
| [Send AAC over RTP](#send-aac-over-rtp) | `rmedia rtp talk.mp4 127.0.0.1:5004 --aac --plan` |
| [Send Opus over RTP](#send-opus-over-rtp) | `rmedia rtp talk.opus 127.0.0.1:5004 --opus --plan` |

For another workflow, see the [FFmpeg and ffprobe equivalents](#instead-of-ffmpeg-and-ffprobe)
and [current limits](#what-it-cant-do-yet).

## Save a plan as JSON

Add `--plan --json` to `cut`, `remux`, `extract`, `hls`, `dash`, `convert` or `thumbnail`. Redirect
the report to a separate file. The shell opens that file before starting rmedia, so
never redirect it to the input or the planned destination.

```sh
rmedia cut talk.mp4 clip.mp4 --from 1.000000001 --to 1.9 --plan --json > cut.json
```

The requested start in `.request.task.time.from` is `{"secs":1,"nanos":1}`.
Times must be exact to a nanosecond. Extra trailing zeros are fine. Subtitle files use whole milliseconds.
The MP4 clock puts the first visible frame at `.expected.range.start`,
`{"secs":1,"nanos":1000000}`. The plan keeps both values.

A saved plan needs a regular input file and UTF-8 names for both paths.
Use plain `--plan` for pipes. Saving reads every source byte to identify
the input, including metadata and padding. It never creates the planned
file or directory. The JSON document is limited to 16 MiB and a selection
may list up to 4,096 track numbers. Every object must have unique field names.
Version 1 accepts at most 64 fields per object and 64 across all nested request
options. Segment arrays may use the full document budget.

### Run a saved plan

```sh
rmedia run cut.json --plan
rmedia run cut.json
```

The first command checks the saved plan and prints a fresh description. The
second repeats those checks and creates the output. Both use the absolute
paths in the plan, so you can run them from another directory.

Keep both output streams separate from the plan, source and destination.
On Unix, replay exits with status 1 without writing to standard error if
it points at one of those files. If replay cannot read the plan or either
path is unclear, it also withholds the diagnostic from any regular file.
Use a terminal or pipe to see it. Shell truncation cannot be undone.

Only run plans you trust. Read `request.input`, `request.destination` and
`request.task` first. The SHA-256 digest identifies the input bytes. It cannot
tell you who wrote the plan or whether you want those instructions executed.

Each invocation plans the job again, including temporary encoding where needed.
Before it creates the destination, rmedia compares the input digest, planned
result, warnings and any expected failure with the saved document. A changed
file, a different result or an occupied destination stops the job. If a new
version of rmedia changes the report, generate a new plan and review it.
The plan describes the work and its outcome. An Ogg stream still gets a new
serial number each time it is written.

### Plan version 1

- `version` is the integer 1. `source.bytes` and `source.sha256` identify the original file.
  The digest is 64 lowercase hexadecimal digits.
- `request.input` and `request.destination` are absolute paths. The destination
  extension selects the output format, except for elementary streams, HLS and DASH.
  Treat the document as private if its paths or media metadata are private.
- `request.task.action` names the operation. Time bounds `time.from` and `time.to`,
  the fragment target `fragments` and other durations are objects with integer
  `secs` and `nanos`. A missing bound is `null`. Track indexes start at zero.
- `expected` describes the planned output. Ranges include `start` and exclude
  `end`. A time in media ticks carries its own `ticks_per_second`.
  Each item in `caveats` has a machine-readable `code`, a human-readable
  `message` and the values involved, such as a track number or a gap length.
- `problem` is normally `null`. A message here means rmedia can write the
  recoverable part but will exit with status 1 when it does.

| Action | Requested options | What to read in `expected` |
| --- | --- | --- |
| `cut` | `time`, `fragments` | Source `tracks`, actual `range`, `hidden` durations before, between and after visible samples and hidden `bytes` per track, `result` and `caveats` |
| `remux` | `fragments` | Same as a cut, with `range: null` for the whole source |
| `extract` | `tracks`, `elementary`, `fragments`, optional subtitle `time` | Same as a cut. Elementary streams have `track`, `pid`, PES `packets`, `bytes` and `ends_at_input`. Text files have `track`, `format`, `cues`, `bytes`, `first` and `end` |
| `hls` | `time`, `tracks`, `segment_duration`, `mpeg_ts` | `media_name`, a copy plan under `media`, `playlist` text, the `initialization` byte range and each segment's `bytes` and cumulative `end` under `segments` |
| `dash` | `tracks`, `segment_duration` | `manifest` XML. Video has `media`, `bandwidth`, `presentation_time_offset`, `initialization` and `segments`. Sound has the same fields under `audio`, plus `first_timestamp` and `playback_span` |
| `video` | `time`, `track`, `codec`, `copy_audio`, optional `width`, `quantizer`, `key_interval`, `fragments` | Same fields as a cut, with the encoded video in `result` |
| `audio` | `time`, `track`, Opus `bitrate` in bits per second | Output `track`, `bytes` (unknown for FLAC, so `null`), `range` and `caveats` |
| `thumbnail` | `track`, `at`, `keyframe`, `width`, `height`, JPEG `quality` | `format`, actual `width`, `height`, `bytes`, `caveats` and `shown`, either `"image"` or a video `track` with actual `at` and the requested time `instead_of` if a different picture was chosen |

A track selection is `"all"`, `"audio"`, `"video"`, `"subtitles"` or a list such
as `{"numbers":[0,2]}`. For video encoding `copy_audio` is `null` for silent output,
`"all"` for all soundtracks or a list of track numbers. A single `track` is
`null` when automatic. `result` follows the [inspection format](#the-same-for-programs)
with `path` set to `null`. Use `request.destination` for the name.

## Look into a file

```console
$ rmedia inspect talk.mp4
talk.mp4  MP4  0:02.002  13.8 kB  55 kb/s
  0  video  H.264  160x90, 29.97 fps    0:02.002
  1  audio  AAC    48000 Hz, 1 channel  0:02.000  eng
not read: udta at byte 13693
```

There is a line for the file, one for each track, and one for each kind of thing that is damaged or that
`rmedia` does not read. The frames are not read, so it is fast for files of any size.

For a WebM or Matroska video, `alpha` means the track declares transparency. The frames can still be
fully opaque. `inspect --json` gives the declaration in `.tracks[].setups[].alpha_mode`.

```console
$ rmedia inspect badge.webm
badge.webm  WebM  0:01.000  3.4 kB  27 kb/s
  0  video  VP9  64x36, alpha, 10 fps
the frames were not read: lengths and rates are what the file says
not read: Tags at byte 346
```

A damaged file is described as far as it can be read, and `rmedia` still exits with 0. It exits with 1 if
no track can be read, and with 2 if the command itself is wrong.

An image has a line, too:

```console
$ rmedia inspect photo.jpg
photo.jpg  JPEG  4.7 kB
  image  JPEG  160x120, 8 bits, shown turned by 90° clockwise
```

An image is read whole, but not decoded. So nothing is said here if it is damaged: only `rmedia thumbnail` finds that out.

## Find a program in a transport stream

```sh
rmedia inspect news.ts
rmedia inspect news.ts --json | jq '.transport.programs[] | select(.number == 1)'
```

A broadcast can carry several programs. Each line such as
`program 1  map PID 4096, PCR PID 256, track 0 PID 256, track 1 PID 257` gives the program's
map, clock and streams. The packet identifiers (PIDs) come from the file. Track numbers start
at zero in program order. When two programs share a PID they share the track number too.

Inspection follows 188-byte packets from byte zero through the first complete set of program maps
that lists at least one stream. It searches at most 16 MiB. It can show a partial list when a map is missing. It leaves durations,
rates and picture sizes unknown, and it won't notice a change or a damaged packet after that prefix.
Use a file or a finite pipe. As with other formats, a pipe is stored in full before inspection.

## Cut out a part

```console
$ rmedia cut talk.mp4 clip.mp4 --from 0.7 --to 1.7
clip.mp4  MP4  0:00.999  9.3 kB  75 kb/s
  0  video  H.264  160x90, 29.97 fps    0:00.999
  1  audio  AAC    48000 Hz, 1 channel  0:00.999  eng
copies talk.mp4 from 0:00.701 to 0:01.700
hidden in track 0: 0:00.200 before the start, 0:00.035 after the end, 1.1 kB
hidden in track 1: 0:00.253 before the start, 0:00.007 after the end, 535 bytes
not copied: sbgp, sgpd
```

Times look like `1:02:03.5`, `1:30` or `90`, and both count from the start of the source. Without `--to` it
goes on to the end, and without `--from` it starts at the start. The new file must not exist yet: `rmedia`
never replaces one.

The new file starts and ends when you said, not at the nearest keyframe. Times are often written with three
digits, so one that is less than a millisecond before the start of a picture, or up to half of one after it,
is moved to it. That is why it says 0.701 here. If a time falls within a picture, the file starts with what
is left of that picture. Pictures and sound are copied as they are, so no quality is lost, and it takes
about as long as copying that part of the file.

Most pictures can only be decoded after others. So the file also holds everything from the keyframe before
the cut, and tells players not to show it. That is what `hidden` counts. **It is still in the file**, for
anyone who looks. A delayed audio track can also keep extra packets up to 250 ms beyond the end
in MP4. Don't rely on a cut to remove something that others must not see or hear.

A Matroska or WebM file can't tell players to hide something, and browsers drop what an MP4 file with fragments
hides. There the new file starts with that keyframe, and may end a little later too. `wider` says how much more you get:

```console
$ rmedia cut talk.mkv clip.mkv --from 0.7 --to 1.7
clip.mkv  Matroska  0:01.269  8.9 kB  56 kb/s
  0  video  H.264  160x90, 29.97 fps
  1  audio  AAC    48000 Hz, 1 channel  eng
copies talk.mkv from 0:00.501 to 0:01.735
wider: starts 0:00.199 earlier and ends 0:00.035 later, for pictures that others depend on
not copied: statistics tags (2 times)
```

A cut can start on the requested picture if the decoder has everything it needs there. With HEVC, a keyframe
can still depend on earlier packets that changed the picture size or other decoder settings. The cut keeps
those packets. With transparent VP9, the picture and its opacity mask both need a keyframe.
Sound is copied in the blocks it is stored in, mostly 20 to 100 milliseconds each.

`--plan` prints the same and writes nothing.

| What it may add | |
|---|---|
| `hidden` | What is in the file and is not shown: for the decoder, or because the source skips it too. |
| `wider` | A Matroska or WebM file, or one with fragments, starts earlier or ends later than you said. |
| `left out` | A track has nothing to copy in that time, so the new file does not have it. |
| `starts late` | The start of a track is missing: a second video track waits for its next keyframe, and sound for its next block. |
| `cut short` | The source ends before the last frames of a track. |
| `damaged` | Parts of the source can't be read, and are not in the new file. |
| `left out: everything from byte …` | The source goes on after its proper end. |
| `starts early` | A video track that starts after the sound, or after another one, does so with pictures that the source does not show, because later ones need them. |
| `no keyframe` | There is none before the cut, so the first pictures may look broken. |
| `gaps` | Nothing was there for a while in the source. The frames before last longer instead. |
| `not enabled` | The source says that players need not play this track, and so does the new file. Turned into another kind of file, it is also a track that they should not choose on their own. |
| `setup in frames` | What a decoder needs to start with changes on the way. An MP4 file can say so, but some players only look for it at the start. |
| `incomplete` | A track is put together from others, such as the pictures for each eye, that the new file does not have. |
| `tags moved` | A live stream has new tags between its frames. They are all at the start now, and no longer say when each begins. |
| `outdated` | It was copied, and is about times that are different now, such as a list of chapters or a time code. |
| `not copied` | Parts of the source that would be wrong in the new file, or that `rmedia` does not know. |
| `left out: … can't be moved` | A track that is neither video nor sound can't go into another kind of file yet, so the new one does not have it. |
| `more` | More is damaged or not copied than can be named. |

## Take out some of the tracks

```console
$ rmedia extract talk.mp4 talk.m4a --audio
talk.m4a  MP4  0:02.000  5.8 kB  23 kb/s
  0  audio  AAC  48000 Hz, 1 channel  0:02.000  eng
copies track 1 of talk.mp4
```

`--video` and `--subtitles` do the same for those, and `--track 1` takes the one that `rmedia inspect` lists
under that number. It can be given more than once.

### Export subtitles

Use `rmedia inspect` to find an MP4 `3GPP text` (`tx3g`) track or a Matroska
`S_TEXT/UTF8` or `S_TEXT/WEBVTT` track. If there is just one, select it with `--subtitles`.
Here `lecture.mkv` has three cues.
Remove `--plan` to write the SubRip file.

```console
$ rmedia extract lecture.mkv notes.srt --subtitles --plan
notes.srt  SubRip  3 cues  141 bytes
subtitles from track 0 of lecture.mkv, first cue at 0:00.125, last end at 0:04.500
```

To pick a language by track number and write WebVTT for a clip, use `--track`.
The cue already on screen at 0.5 seconds starts at zero in the new file.
Both cues stop at the end of the clip. Omit either bound to keep that end open.

```console
$ rmedia extract lecture.mkv captions.vtt --track 0 --from 0.5 --to 1.75
captions.vtt  WebVTT  2 cues  105 bytes
subtitles from track 0 of lecture.mkv, first cue at 0:00.000, last end at 0:01.250
```

```sh
rmedia extract lecture.mkv - --track 0 --as vtt | wc -c
```

For a pipe, choose `--as vtt` or `--as srt`. Here `srt` means SubRip.
The [`srt` command](#send-video-over-srt) sends media over the network.

Both text formats use UTF-8 and LF and preserve gaps and Matroska overlaps. SubRip
keeps the text and refuses lines over 4,095 bytes or resembling cue times. Converting plain text to
WebVTT escapes `&`, `<` and `>` so markup appears as literal text. Each cue needs an explicit positive duration.
Times must fall on whole milliseconds. The plan checks the entire track, even outside
the range, before writing. It rejects blank lines within a cue, invalid text,
cues over 1 MiB and unsupported tracks such as ASS and bitmap subtitles.

#### Extract MP4 timed text

```sh
rmedia extract talk.mp4 notes.srt --subtitles
rmedia extract talk.mp4 - --track 2 --as vtt --from 30 --to 45
```

These commands export the words and times from a `tx3g` track. An empty
sample clears the display. A leading gap or single normal-speed edit is applied
before `--from` and `--to`, including in fragmented MP4. The text can be UTF-8
or UTF-16 with a byte order mark. Default font, colors and layout are omitted.
WebVTT preserves default and per-sample bold, italic and underline. SubRip
extraction rejects styled timed text. The plan rejects overlapping samples,
multiple sample descriptions, karaoke and unsupported modifiers. Legacy
QuickTime `text` is a separate format.

#### Keep native WebVTT formatting

For a Matroska `S_TEXT/WEBVTT` track, choose `.vtt` or `--as vtt`. Extraction keeps
the global styles and regions, cue IDs, comments, positioning, markup and entities.
It preserves CSS and markup as written. It checks the cue structure and settings.
Exporting this track to SubRip would lose that information and is refused.

Inline timestamps move with the clip. Starting at 1.55 seconds moves an inline
timestamp at 1.75 to 0.20. If an inline timestamp would land on or outside a
retained cue's start or end, widen the interval. A cue completely outside the
range can still be dropped.

The header and each block addition have separate 1 MiB limits. Cue IDs must be
unique, with up to 65,536 IDs and 8 MiB of ID text per track. IDs consisting only
of whitespace or starting with `NOTE`, `STYLE`, `REGION` or `WEBVTT` fail planning
because some players skip the entire cue. WebM `D_WEBVTT` tracks use a different
layout and are unsupported.

#### Check subtitle export locally

With FFmpeg, FFprobe and MKVToolNix installed, run this from the workspace root.
It creates Matroska files and ordinary, delayed and fragmented MP4s. It checks
the tracks against `mkvextract` and FFmpeg and compares the start, duration
and text of exported cues with FFprobe. It also checks pipes, damaged cues
outside the selected interval, native WebVTT metadata and saved plan replay.

```sh
cargo build -p media-cli
uv run --offline media/scripts/subtitlecheck.py target/debug/rmedia
```

### Copy H.264 video into a transport stream

Use `extract` when the movie has sound or several video tracks. Check the track number
with `rmedia inspect`. Here there is only one video track, so `--video` selects it.

```console
$ rmedia extract talk.mp4 video.ts --video --plan
video.ts  MPEG-TS  22.7 kB
  0  video  H.264
copies track 0 of talk.mp4
track 0 starts decoding at 18000/90000 s (was 0/30000 s) and playing at 24006/90000 s
not copied: pasp, ©nam
```

```sh
rmedia extract talk.mp4 video.ts --video
rmedia extract talk.frag.mp4 - --track 0 --as ts | mpv -
rmedia remux x264.mp4 video-only.ts
```

The last command requires a video-only file. Each output has one program with video on
PID 256. PTS and DTS move by the same amount so the decoder gets a 200 ms lead and
B-frames keep their order. The writer adds Annex B start codes, inserts missing access
unit delimiters and repeats the parameter sets at each IDR picture. The coded pictures
stay intact. A transport stream has no explicit duration for the last picture.

Choose one complete progressive H.264 (`avc1`) track in MP4, fragmented MP4 or QuickTime.
It must start with an IDR, have square pixels, use a single setup and need no crop, rotation
or color override from the container. Cuts, edits that trim or delay, and gaps are refused.
Times must fit a 90 kHz clock exactly, with at most 700 ms per frame. At 30000/1001 fps
each frame takes 3003 ticks. At 24000/1001 fps each would need 3753.75 ticks, so the
command reports an error. Planning, even with `--plan`, reads the track and needs temporary
disk space for the full output in `$TMPDIR` or `/var/tmp`.

### Extract an elementary stream from MPEG-TS

```sh
rmedia inspect news.ts
rmedia extract news.ts video.h264 --track 0 --elementary --plan
rmedia extract news.ts video.h264 --track 0 --elementary
rmedia extract news.ts audio.aac --track 1 --elementary
```

Here track 0 is H.264 and track 1 is AAC in ADTS. Use the track number from `inspect`, even
when several programs share its PID. The output keeps the stream's own framing, including
H.264 start codes or ADTS headers. Transport packets, PES headers, timestamps and program
metadata are left behind. The name does not convert the stream. Choose exactly one audio
or video track and omit `--as` and `--fragments`.

Planning reads the entire recording before the first byte of output, then writing reads it
again. A gap on the selected PID, scrambling, an incomplete declared payload or loss of its
program assignment stops extraction. A final video PES can omit its length. The plan reports
that case because the last picture could be incomplete even at a packet boundary. For file
output use a destination name directly, so a failed copy cannot leave a partial file behind.

Run the comparison from the workspace root with `ffmpeg` and `ffprobe` on the path.

```sh
cargo build -p media-cli
uv run --offline media/scripts/tscheck.py target/debug/rmedia
```

The check makes temporary recordings from the test clips, including programs sharing a PID,
multi-section directories, and a clock wrap. It compares the program lists and every extracted
packet's payload with `ffprobe`, reading both files and pipes. It also checks transport
output from MP4, including fragmented input and a fresh H.264 encode. Each picture's
coded data, timestamps, keyframe flag and decoded pixels must agree with the source.

## Make a file ready to be streamed

```console
$ rmedia remux talk.frag.mp4 whole.mp4
whole.mp4  MP4  0:02.069  12.6 kB  49 kb/s
  0  video  H.264  160x90, 29.97 fps    0:02.002 from 0:00.067
  1  audio  AAC    48000 Hz, 1 channel  0:02.067                eng
copies talk.frag.mp4
```

The index of the new file comes first, so it can play while the rest is still arriving. A fragmented file
becomes a plain one that every player can seek in. A Matroska or WebM file, such as a recording of a live
stream, gets the index that it may lack:

```console
$ rmedia remux talk.mkv new.mkv
new.mkv  Matroska  0:02.021  12.9 kB  51 kb/s
  0  video  H.264  160x90, 29.97 fps
  1  audio  AAC    48000 Hz, 1 channel  eng
copies talk.mkv
```

## Make a file that web pages can play in pieces

```console
$ rmedia remux talk.mp4 live.mp4 --fragments 1
live.mp4  MP4, fragmented  0:02.002  13.3 kB  53 kb/s
  0  video  H.264  160x90, 29.97 fps    0:02.002
  1  audio  AAC    48000 Hz, 1 channel  0:02.000  eng
copies talk.mp4
```

Such a file has only its tracks at the start, and then one fragment after the other that says itself what is in
it. A page can fetch those one by one and hand them to Media Source Extensions. With `--fragments 2` each is at
least two seconds long, and goes on until the next keyframe of the pictures. If those are rare, fragments are
long. With `0` every keyframe starts one, and a file without pictures gets one for each second.

The page also has to say how the tracks are coded. `codec_string` is that:

```sh
rmedia inspect --json talk.mp4 | jq -r '.tracks[].setups[].codec_string'    # avc1.640015 and mp4a.40.2
```

It goes into `new MediaSource().addSourceBuffer('video/mp4; codecs="avc1.640015,mp4a.40.2"')`.

To download a file or keep it, use one without fragments: it is what you get if you don't ask.

## Serve a video on demand with HLS

```console
$ rmedia hls talk.mp4 stream --segment-duration 1 --plan
index.m3u8  HLS on demand, 2 segments in media.mp4
stream/media.mp4  MP4, fragmented  0:02.002  13.3 kB  53 kb/s
  0  video  H.264  160x90, 29.97 fps    0:02.002
  1  audio  AAC    48000 Hz, 1 channel  0:02.000  eng
copies talk.mp4
```

Point the player at `stream/index.m3u8`. Serve both files from the same directory with HTTP byte ranges
enabled. The playlist tells the player which part of `media.mp4` to fetch. Use `application/vnd.apple.mpegurl`
for the playlist and `video/mp4` for a movie with video.

The directory has to be new. Drop `--plan` to create it. The command prepares both
files in a private temporary directory and moves the finished package into place in one operation.
Choose a parent directory you control on a filesystem that supports renaming without replacement.
You can pipe the source in with `-`. If that input is damaged, the command refuses to publish it.

```sh
rmedia hls talk.mp4 excerpt --from 0.7 --to 1.7 --track 0 --plan
rmedia hls talk.mkv sound --audio
rmedia hls voices.mkv comments --track 0 --track 2
```

By default a segment starts at the next usable video keyframe after six seconds. Use
`--segment-duration 0` to try every keyframe. With audio alone, the boundaries follow audio packets
and zero asks for a second at a time. A cut can start early, as for `remux` with fragments.
Choose a single primary video and soundtrack, or either alone. With several soundtracks, repeat `--track`
to keep the video and the audio you want. A player such as GStreamer can reject two soundtracks in
a single HLS media playlist as ambiguous. The player has to support the original codecs. MP4, Matroska and WebM
inputs have the same codec restrictions as a copy to fragmented MP4. This makes one on-demand playlist
without alternate bitrates or a guarantee that every segment decodes independently.

### Use MPEG-TS segments for an H.264 video

```console
$ rmedia hls talk.mp4 hls-ts --mpeg-ts --video --segment-duration 1 --plan
index.m3u8  HLS on demand, 2 segments in media.ts
hls-ts/media.ts  MPEG-TS  22.7 kB
  0  video  H.264
copies track 0 of talk.mp4
track 0 starts decoding at 18000/90000 s (was 0/30000 s) and playing at 24006/90000 s
not copied: pasp, ©nam
```

Drop `--plan` to create `hls-ts/index.m3u8` and `hls-ts/media.ts`. Serve the latter as
`video/mp2t` with byte-range support. The same [transport copy restrictions](#copy-h264-video-into-a-transport-stream)
apply, including space for a full temporary copy during planning. Choose one complete video with
`--video` or `--track 0`. A video-only file needs no selector. For audio or cuts, use the default
fragmented MP4 output.

Each range starts at the program tables before an IDR picture. The writer waits for a later IDR
if a reordered picture would cross the boundary. Changing `--segment-duration` only changes the
playlist. The media bytes match a direct copy to `.ts`.

### Check playback locally

```sh
cargo build -p media-cli
uv run media/scripts/hlscheck.py target/debug/rmedia --gstreamer
```

This serves the test clips on a temporary loopback port. PyAV compares the playlist with its MP4 or TS,
including each packet's bytes and timestamps, decoded pictures and sound. For transport streams it also
checks the pictures against the input, including a video made by the Rust encoder. The check starts a
fresh video decoder at each segment in these clips. Demuxers may infer different amounts of timing
information, so packet durations reported on only one side are counted separately.

`--gstreamer` adds a second playback check with `gst-launch-1.0` and `playbin3`. It requires output
on every selected audio and video sink for the non-HEVC clips. Omit that option to use PyAV alone.

## Serve a video on demand with DASH

Package video and sound together. Preview the whole presentation without writing any files.

```console
$ rmedia dash talk.mp4 show --segment-duration 1 --plan
show/index.mpd  DASH on demand, 0:02.000 playback
  video, init.mp4 and 2 media segments, 25887 bit/s
coded video  MP4, fragmented  0:02.002  7.3 kB  29 kb/s
  0  video  H.264  160x90, 29.97 fps  0:02.002 from 0:00.067
copies track 0 of talk.mp4
  audio, audio-init.mp4 and 2 media segments, 21843 bit/s
  1024 priming samples, 96000 audible samples per channel in the source
coded audio  MP4, fragmented  0:02.021  6.2 kB  25 kb/s
  0  audio  AAC  48000 Hz, 1 channel  0:02.021 from 0:00.046  eng
copies track 1 of talk.mp4
```

Run the same command without `--plan` to create `show`. Serve the entire directory.
The player opens `index.mpd` and downloads initialization and media files separately for
each track. Video uses `init.mp4` and `1.m4s`, `2.m4s`, etc. Audio uses `audio-init.mp4`
and `audio-1.m4s`, `audio-2.m4s`, etc. The two tracks can have different segment counts.

Choose one track of each kind at most. With no selection, every track must be supported.

```sh
rmedia dash talk.mp4 sound --audio
rmedia dash talk.mp4 show --track 0 --track 1
```

The video must be progressive H.264 (`avc1`) with square pixels and a constant frame rate.
Use mono or stereo AAC-LC at 44.1 or 48 kHz. Each track needs one clear configuration.
A normal-speed edit can remove video reordering delay or trim the audio. Keep at most
1,024 priming samples and less than one frame of end padding. Planning checks picture
headers, track timing and sample ranges without decoding. Cuts, gaps, hidden pictures
and ambiguous playback metadata are unsupported.

**Playback time and file time.** In the example the first picture is at tick 2,005
on a 30 kHz clock. Audio starts at tick 2,184 on a 48 kHz clock. After 1,024 priming
samples, tick 3,208 falls at exactly the same instant as the first picture. The MPD
maps that instant to zero. Original audio and video must already start together.
Even with audio alone, the first coded timestamp can be nonzero. The packager chooses
an origin that also clips to the intended sample on nanosecond player clocks.
In a paired presentation, a declared video duration must agree with the pictures.
The track header may round up to the next movie tick. When you select all tracks,
the declared movie length must match the longer track. The shorter track sets
the end of the Period. Both final frames must still overlap it.

The two audio files cover 97,024 ticks. Only 96,000 samples per channel play in the
two-second Period. The files contain the whole compressed frames, including priming
and padding. A player that decodes the last frame in full can return extra samples.
For example, GStreamer returned 256 more samples per channel on this clip.

In a saved plan, `audio.segments` counts ticks from `audio.first_timestamp`, including
priming. Subtract that first timestamp from `audio.presentation_time_offset` to find the
priming length. `audio.playback_span` is the source's audible duration before any
shortening by the video. The MPD gives the shared duration. The audio bandwidth accounts
for the earlier download deadlines caused by priming.

For a video-only package, select the video explicitly.

```console
$ rmedia dash talk.mp4 video --video --segment-duration 1 --plan
video/index.mpd  DASH on demand, init.mp4 and 2 media segments, 25887 bit/s
combined media  MP4, fragmented  0:02.002  7.3 kB  29 kb/s
  0  video  H.264  160x90, 29.97 fps  0:02.002 from 0:00.067
copies track 0 of talk.mp4
```

Drop `--plan` to create the directory, or save the exact plan for a later run.

```sh
rmedia dash talk.mp4 video --video --segment-duration 1 --plan --json > video.json
rmedia run video.json
```

Serve all four files together. Give the player the URL of `index.mpd` (`application/dash+xml`).
It loads `init.mp4` (`video/mp4`) for the decoder configuration and requests `1.m4s`, `2.m4s`
(`video/iso.segment`) and so on for the pictures. Each segment starts at an IDR picture.
The MPD is static and uses the ISO base media file format live profile with numbered segments.
There is one rendition. Its advertised bandwidth is the highest segment bit rate, rounded up.
The combined size and average rate in the preview include initialization.

With several videos, use a track number from `inspect`, for example `--track 0`.
The video-only layout and saved plans use the same fields as earlier versions.

By default the next segment starts at the first sync sample at least six seconds after
the last boundary in decode time. With `--segment-duration 0`, video tries every sync sample
and audio uses one second.
The final segment can be shorter. The example above has 30 pictures per segment, so each
lasts exactly 1.001 seconds. The JSON byte ranges refer to the initialization file and
numbered segments concatenated in order. Segment ends are measured from playback time zero.
Add `presentation_time_offset` in the same ticks to get the corresponding MPD timeline time.
Here the first picture has a presentation timestamp of 2,002 ticks at 30,000 ticks per
second, shown as `from 0:00.067`. The MPD maps that picture to playback time zero.
Keeping the delay in one place lets players seek without applying an MP4 edit list.

The same directory rules as for [HLS](#serve-a-video-on-demand-with-hls) apply. The destination
must be new. Direct runs also accept `-` as the input. Damaged input cannot be published.

### Check DASH playback locally

From the workspace root, build the CLI and run the generated presentations over loopback HTTP.

```sh
cargo build -p media-cli
uv run media/scripts/dashcheck.py target/debug/rmedia
```

Use an `ffprobe` build with the DASH demuxer. The check expands the XML timeline, compares
the packet bytes and exact timestamps received over HTTP, and starts a fresh PyAV decoder
at each segment. The reference is the original video, adjusted for the MPD offset.

```sh
uv run media/scripts/dashcheck.py target/debug/rmedia --large --aac --gstreamer --seek-python /usr/bin/python3
```

Each option is independent. `--aac` uses the AAC encoder in PyAV to add mono and stereo
at 44.1 and 48 kHz. It replays JSON plans for audio alone and with video, verifies
the shared playback origin and compares every audible sample with the source.
With `--gstreamer` it also compares the PCM played over HTTP.

`--large` needs the libx264 encoder in PyAV. It adds a
24000/1001 fps video and a clip with 393,217 keyframes that crosses the MP4 fragment
table limit within one DASH file. `--gstreamer` compares every decoded picture from
`gst-launch-1.0` and `playbin3` in the playback cases. `--seek-python` names a Python
with the GStreamer `gi` bindings for accurate seeks in both directions. The long
keyframe case checks packets only. The encoder and players are test dependencies.

## Send video over RTP

Preview a one-way stream to a local player. This prepares the entire transport stream on
temporary disk and shows the addresses, packet budget, timestamp shift and metadata losses.
The preview opens no socket. Saved JSON jobs only cover files and directories.
The default payload is MPEG-TS. For an `H264/90000` receiver, [send H.264 directly](#send-h264-directly).

```console
$ rmedia rtp talk.mp4 127.0.0.1:5004 --video --plan
RTP  127.0.0.1:5004  MP2T/90000  payload type 33
RTCP  127.0.0.1:5005  sender 800 bit/s  receiver 0 bit/s
up to 7 transport packets per datagram (1328-byte limit)
copies H.264 track 0 of talk.mp4 into 22748 bytes of MPEG-TS
not copied: pasp (1)
not copied: ©nam (1)
track 0 starts decoding at 18000/90000 s (was 0/30000 s) and playing at 24006/90000 s
```

Start the receiver first. This GStreamer example keeps listening until you press Ctrl+C.

```sh
gst-launch-1.0 udpsrc address=127.0.0.1 port=5004 \
  caps='application/x-rtp,media=video,clock-rate=90000,encoding-name=MP2T,payload=33' \
  ! rtpjitterbuffer ! rtpmp2tdepay ! tsdemux ! h264parse ! decodebin ! videoconvert ! autovideosink
```

In another terminal, omit `--plan` to send. Choose `--track 0` instead of `--video` when
there is more than one video track. The input must meet the
[transport stream requirements](#copy-h264-video-into-a-transport-stream).

```sh
rmedia rtp talk.mp4 127.0.0.1:5004 --video
```

- Supply a numeric unicast address and an even RTP port from 2 through 65534. IPv6 uses
  brackets, as in `[::1]:5004`. The next port carries RTCP sender reports, a random
  per-session canonical name and a final BYE. After two reports without fresh media,
  periodic reports pause until media resumes. Both source ports are ephemeral.
  The sender waits 50 ms between the last media packet and BYE so the receiver has
  time to read queued media. UDP can still lose or reorder packets.
- Set `--datagram-bytes` to fit the path after IP and UDP headers. MPEG-TS accepts 200 to
  65507 bytes. The default fits a 12-byte RTP header and seven whole 188-byte transport packets.
  A program clock reference starts a new datagram, so many packets are smaller.
- Use loopback or a provisioned link with capacity for the stream. This is cleartext
  RTP/AVP without receiver feedback, congestion control, collision handling or retries.
  The scheduler stops before sending a pending RTP datagram more than 100 ms late.
  A full local socket buffer also stops the stream. A successful send means the local
  socket accepted the data. Earlier datagrams can arrive even if a later send fails.

### Send H.264 directly

Use `--h264` for players that expect H.264 NAL units over RTP. The receiver needs payload type
96 at 90 kHz and packetization mode 1. Start with a preview.

```console
$ rmedia rtp talk.mp4 127.0.0.1:5004 --video --h264 --plan
RTP  127.0.0.1:5004  H264/90000  payload type 96
RTCP  127.0.0.1:5005  sender 800 bit/s  receiver 0 bit/s
single NAL units and FU-A fragments (1328-byte limit)
copies H.264 track 0 of talk.mp4 directly, 60 pictures in 180180/90000 s
not copied: pasp (1)
not copied: ©nam (1)
track 0 starts decoding at 0/90000 s (was 0/30000 s) and playing at 6006/90000 s
```

Start this receiver and then run the sender in another terminal.

```sh
gst-launch-1.0 udpsrc address=127.0.0.1 port=5004 \
  caps='application/x-rtp,media=video,clock-rate=90000,encoding-name=H264,payload=96,packetization-mode=(string)1' \
  ! rtpjitterbuffer ! rtph264depay ! h264parse ! decodebin ! videoconvert ! autovideosink
```

```sh
rmedia rtp talk.mp4 127.0.0.1:5004 --video --h264
```

The sender prepares one full MP4 or MOV `avc1` track on temporary disk and checks the
picture boundaries and parameter sets. It starts on an IDR and repeats the parameter
sets before every IDR. The decode clock starts at zero. Delivery follows decode order
while each RTP timestamp gives the picture's presentation time, so B-frames can move
the timestamp backwards. The marker ends the picture. There is no transport-stream
clock lead or 700 ms limit on frame intervals. Timestamps must still fit 90 kHz exactly.

For this mode `--datagram-bytes` accepts 15 to 65507 bytes. A larger NAL is split
across datagrams. Packets are paced by position within the picture over at most
50 ms. The same one-way network and timing limits apply to both modes.

### Send AAC over RTP

Use `--aac` to copy one MP4 or MOV AAC-LC track to a receiver that accepts
MPEG4-GENERIC in AAC-hbr mode. Select by number with `--track 1` if the file
has several audio tracks. Check the preview before sending.

```console
$ rmedia rtp talk.mp4 127.0.0.1:5004 --aac --plan
RTP  127.0.0.1:5004  MPEG4-GENERIC/48000  payload type 97
RTCP  127.0.0.1:5005  sender 800 bit/s  receiver 0 bit/s
one AAC-LC frame per datagram (90 bytes needed, 1328-byte limit)
copies AAC-LC track 1 of talk.mp4 directly, 95 packets in 97280/48000 s
MP4 hides 1024 leading and 256 trailing samples per channel
sending requires --include-trimmed
```

RTP sends whole AAC frames. A player can hear samples the MP4 skips, including
audio outside an edit. Use `--include-trimmed` only if the receiver may hear
**all** encoded samples. The preview and SDP export never send them.

Write the receiver description and start a player on the same host.

```sh
rmedia rtp talk.mp4 127.0.0.1:5004 --aac --plan --sdp > audio.sdp
gst-launch-1.0 filesrc location=audio.sdp ! application/sdp ! sdpdemux rtcp-mode=1 \
  ! rtpmp4gdepay ! aacparse ! decodebin ! audioconvert ! audioresample ! autoaudiosink
```

If you accept the trims shown above, send from a second terminal.

```sh
rmedia rtp talk.mp4 127.0.0.1:5004 --aac --include-trimmed
```

The input must have one continuous, enabled mono or stereo track at 44.1 or
48 kHz with one AAC-LC configuration. Each frame contains 1024 samples per
channel. A single sample-aligned playback edit and a short final duration
are counted together. If the first timestamp is nonzero, an edit must place
it on the movie timeline. The sender refuses conflicting movie, fragment,
track or media durations, encryption signals and auxiliary sample data. It
also refuses metadata outside `moov` and any `iTunSMPB` marker inside it,
even if unrelated to the selected track. Each frame must fit inside one media
data box. The combined payload must fit in the file’s media data. The reader
can verify up to 65,536 nonempty boxes. It checks the setup and timing
without decoding audio.

The payload contains one raw frame without ADTS. The 13-bit size field caps
frames at 8191 bytes. Each must fit the datagram budget after 16 bytes of headers.
The default budget leaves 1312 bytes for audio. The SDP carries the complete
`AudioSpecificConfig` in hex and uses the sample rate as the RTP clock.

### Send Opus over RTP

Preview the only audio track in an Ogg Opus file. Add `--track 0` to choose a track
by its number from `inspect`. Use `-` for a pipe. The preview stages the packets on
temporary disk and opens no sockets.

```console
$ rmedia rtp talk.opus 127.0.0.1:5004 --opus --plan
RTP  127.0.0.1:5004  opus/48000  payload type 111
RTCP  127.0.0.1:5005  sender 800 bit/s  receiver 0 bit/s
one Opus packet per datagram (80 bytes needed, 1328-byte limit)
copies Opus track 0 of talk.opus directly, 101 packets in 96960/48000 s
Ogg hides 312 leading and 648 trailing samples per channel
sending requires --include-trimmed
```

**Check the trims before sending.** A file player skips those samples. RTP carries
the whole encoded packets, including any padding. In this example the receiver gets
2.020 seconds for a 2.000 second recording. The extra samples can contain speech
from outside a cut. Use `--include-trimmed` only if the receiver may hear them.
When both counts are zero, omit that flag.

Start the receiver first. The same cleartext, one-way link restrictions apply as for video.

```sh
gst-launch-1.0 udpsrc address=127.0.0.1 port=5004 \
  caps='application/x-rtp,media=audio,clock-rate=48000,encoding-name=OPUS,payload=111' \
  ! rtpjitterbuffer ! rtpopusdepay ! opusdec ! audioconvert ! audioresample ! autoaudiosink
```

Then send from a second terminal.

```sh
rmedia rtp talk.opus 127.0.0.1:5004 --opus --include-trimmed
```

The sender copies one complete, continuous Opus track. It requires channel mapping
family 0, zero header gain and no stereo-to-mono downmix. It checks packet framing
without decoding audio. Ogg headers and tags stay in the file. Each packet must fit
in one datagram along with its 12-byte RTP header. The preview shows the minimum
`--datagram-bytes` for the selected track. Use a limit the path can carry.

### Give a player an SDP file

Add `--sdp` to the preview to write a standalone receiver configuration. Only the SDP
goes to standard output. Redirect it to a separate file and start the receiver before
sending. Use the ordinary `--plan` to see video metadata losses or the number of hidden audio samples.

```sh
rmedia rtp talk.mp4 127.0.0.1:5004 --video --plan --sdp > receive.sdp
gst-launch-1.0 filesrc location=receive.sdp ! application/sdp ! sdpdemux rtcp-mode=1 \
  ! rtpmp2tdepay ! tsdemux ! h264parse ! decodebin ! videoconvert ! autovideosink
```

For direct video add `--h264` to both the preview and the sender command. Use
`rtph264depay` in place of `rtpmp2tdepay ! tsdemux`. The description advertises
payload type 96 and the track's profile, constraints and level. Parameter sets travel in-band.

For Opus, use `rmedia rtp talk.opus 127.0.0.1:5004 --opus --plan --sdp > voice.sdp`.
The mapping is always `opus/48000/2`, even for mono. The `sprop-stereo` parameter
says whether any packet carries stereo. A description alone never sends audio.

Use the same address, port and track when sending from a second terminal. The file
describes the receiving endpoint with `a=recvonly`, 800 bit/s for sender reports and
zero receiver bandwidth. MPEG-TS uses payload type 33. Both video modes use a 90 kHz
clock. AAC uses its sample rate and Opus uses 48 kHz. The port pair is implicit.
There is no scheduled start or stop. Each export uses a fresh session ID and a private
placeholder origin to keep the sending host and username out of the description.
IPv6 zone identifiers cannot be represented.

In loopback tests, FFmpeg through PyAV read these descriptions over IPv4 and IPv6.
GStreamer 1.28.10's `sdpdemux` bound IPv4 sockets for an IPv6 description. For IPv6
with that version, use the direct `udpsrc` pipeline above with `address=::1`.

### Check RTP delivery locally

```sh
cargo build -p media-cli
uv run media/scripts/rtpcheck.py target/debug/rmedia --gstreamer --ipv6
uv run media/scripts/rtpcheck.py target/debug/rmedia --h264 --gstreamer --ipv6
uv run media/scripts/rtpcheck.py target/debug/rmedia --aac --gstreamer --ipv6
uv run media/scripts/rtpcheck.py target/debug/rmedia --opus --gstreamer --ipv6
```

The check listens on an ephemeral pair of IPv4 loopback ports, runs the sender and
checks the RTP sequence, pacing, sender reports and final counts. The first command compares
transport bytes with `extract`. With `--h264`, the check reconstructs each picture from
individual NAL units and fragments. It compares the marker, timestamp and bytes with the
pictures PyAV reads from the extracted transport. Both modes compare the decoded pixels
with the input. The clips include fragmented MP4, video encoded by rmedia and a slowed
clip long enough to require a periodic report. Each video mode takes about 15 seconds
per address family.

Use `--aac` to compare mono and stereo at 44.1 and 48 kHz. It checks the SDP, raw
access unit bytes, sample timestamps and decoded audio after applying the source
trims. The four-second stereo clip checks the 44.1 kHz clock across a periodic sender
report. Allow about 9 seconds per address family.

`--opus` checks the SDP, whole packets, sampling instants and decoded samples against
the Ogg files. The inputs cover mono, stereo, both trims and an untrimmed stream with
alternating 20 and 40 ms packets. The check only sends the bundled and generated
test clips over loopback. Allow about 8 seconds per address family.

`--gstreamer` also passes each captured stream through `gst-launch-1.0` with
`rtpstreamdepay` and the matching `rtpmp2tdepay`, `rtph264depay`, `rtpmp4gdepay`
or `rtpopusdepay`. `--ipv6` repeats the runs on IPv6 loopback. Omit either option if that component is unavailable.

## Serve a track over RTSP

Use this for a player that connects when it is ready. Preview the track
and address first. This reads the input and prepares the packets on disk
without opening a socket.

```console
$ rmedia rtsp talk.mp4 --video --plan
RTSP  rtsp://127.0.0.1:8554/media/
one TCP client  H264/90000  payload type 96
single NAL units and FU-A fragments (1328-byte limit)
copies H.264 track 0 of talk.mp4 directly, 60 pictures in 180180/90000 s
not copied: pasp (1)
not copied: ©nam (1)
track 0 starts decoding at 0/90000 s (was 0/30000 s) and playing at 6006/90000 s
```

Start the server in one terminal. Port zero asks the operating system
for a free port. Copy the URL printed on standard output.

```sh
rmedia rtsp talk.mp4 127.0.0.1:0 --video
```

In another terminal, use the printed URL in place of the example below.
Ask the player to use TCP so control, media and timing reports share one
connection. With no address on the server command, the example URL works as written.

```sh
ffplay -rtsp_transport tcp rtsp://127.0.0.1:8554/media/
```

The first client gets one track. Playback starts with PLAY. PAUSE holds the
next packet and the playback clock. PLAY without a range resumes at that point.
A seek, a second client, UDP transport and RTSP recording are unsupported.
The server exits at the end of the track, on TEARDOWN or when the player leaves.
It waits up to 60 seconds for the next request before playback or while paused.

**The stream is public to anyone who can connect.** The default address
`127.0.0.1:8554` stays on this machine. Supply a specific local unicast address
only on a trusted link. RTSP and the media travel in the clear without authentication.
Use the exact URL printed by the server, including the numeric address and port.

Choose H.264 directly from MP4 or MOV with `--video` or `--track 0`.
For AAC-LC in MP4 or MOV, use `--aac`. For Ogg Opus, use `--opus`.
Add `--track NUMBER` to either audio command to choose a track by number.
Check the preview before sharing audio. As with [AAC over RTP](#send-aac-over-rtp)
and [Opus over RTP](#send-opus-over-rtp), sending samples hidden by a file's
trims requires `--include-trimmed`.

```sh
rmedia rtsp talk.mp4 --aac --plan
rmedia rtsp talk.opus --opus --plan
rmedia rtsp talk.mp4 --video --plan --sdp
```

The SDP describes the media. The client chooses the interleaved channels
in SETUP. `--packet-bytes` limits an RTP packet, excluding the four bytes of
RTSP framing. H.264 can be fragmented. Each audio packet must fit whole.
This one-shot command does not save or replay a file job.

### Check RTSP playback locally

```sh
cargo build -p media-cli
uv run media/scripts/rtspcheck.py target/debug/rmedia --gstreamer --ipv6
```

Each client starts a fresh server on a loopback port. FFprobe checks packet
timing, decoded frame counts and audio payload hashes for H.264, AAC-LC and
Opus. It can leave the first H.264 timestamp unset. The check compares every
other timestamp, including reordered pictures and variable-length Opus packets.
`--gstreamer` also sends the stream through `rtspsrc` and the matching depayloader.
PyAV decodes the received video for comparison with every picture in the source.
The audio bytes must match the original packets including the trimmed samples.
`--ipv6` repeats the checks on IPv6 loopback. Omit either optional flag if unavailable.

## Send video over SRT

Send one complete H.264 (`avc1`) video track from MP4 or MOV to a listener.
The [MPEG-TS writer](#copy-h264-video-into-a-transport-stream) prepares the
same bytes as `extract` and schedules them from the program clock. Preview
reads the input and uses temporary disk space without opening a socket.

```console
$ rmedia srt talk.mp4 127.0.0.1:9000 --video --plan
SRT  127.0.0.1:9000  caller  live  cleartext
minimum latency 120 ms, up to 1316 MPEG-TS bytes per message
copies H.264 track 0 of talk.mp4 into 22748 bytes of MPEG-TS
not copied: pasp (1)
not copied: ©nam (1)
track 0 starts decoding at 18000/90000 s (was 0/30000 s) and playing at 24006/90000 s
```

Start a listener first. For example, with an SRT-enabled FFplay in another
terminal, use the loopback address on this machine.

```sh
ffplay -autoexit 'srt://127.0.0.1:9000?mode=listener'
```

Send the track by dropping `--plan`. Use a numeric address with a nonzero
UDP port. Put brackets around an IPv6 address, as in `[::1]:9000`.

```sh
rmedia srt talk.mp4 127.0.0.1:9000 --video
```

For a listener that routes by name, select the track by number and request
a longer delay. Keep the stream ID public. Both the name and the media
travel in cleartext without authentication. Use a trusted link.

```sh
rmedia srt talk.mp4 127.0.0.1:9000 --track 0 --stream-id studio/main --latency-ms 250
```

The listener can increase the delay. `--payload-bytes` accepts 188 through
1316 and rounds down to whole 188-byte transport packets. The path can
require a smaller message, so the final report includes the negotiated
delay, actual limit, number of original messages and retransmissions.
Choose a smaller limit for links with extra headers.

The handshake has a three-second timeout. While waiting for media or
draining the last message, the caller continues to handle feedback.
Unacknowledged messages expire after 1.25 times the negotiated delay,
with a one-second minimum. A late receiver can skip data before that.
A successful send cannot confirm playback. Some FFmpeg listeners report
an input/output error on SRT shutdown even after receiving all the bytes.

This command supports one live unicast caller and one video track.
Audio, encryption, rendezvous, listener mode and saved network plans are
unsupported. For a file or a pipe, use `rmedia extract` to make the same
transport stream.

### Check SRT playback locally

From the workspace root, use a build of FFmpeg with the SRT protocol.
Run the optional comparison after building the CLI.

```sh
cargo build -p media-cli
uv run media/scripts/srtcheck.py target/debug/rmedia --ipv6
```

The checker sends regular and fragmented MP4 and a five-second clip to
FFmpeg on loopback. It drops the first handshake packet, verifies each
message carries whole TS packets within the requested byte limit, and
compares the received bytes with `rmedia extract`. PyAV compares every
decoded picture with the input. On a separate clip the checker withholds
four original data packets, including the last, and checks their
retransmitted bytes, sequence numbers and timestamps.
Omit `--ipv6` for IPv4 alone. No external listener is needed.

## Read from a pipe, or write into one

`-` stands for either:

```sh
curl https://example.com/talk.mp4 | rmedia cut - clip.mp4 --from 1:00
rmedia cut talk.mp4 - --from 1:00 | mpv -
rmedia remux talk.mkv - --as mp4 | ssh server 'cat > talk.mp4'
curl https://example.com/talk.mp4 | rmedia inspect -
```

A container copy uses its source format in a pipe unless `--as` says `mp4`, `mov`, `mkv`, `webm` or
`ts`. Use `ts` with `extract` or `remux` for one complete H.264 video track.
With `--elementary`, only the selected stream's bytes go into the pipe. For example,
`rmedia extract news.ts - --track 1 --elementary | mpv -` plays the AAC track from the example above.
Reports go to standard error. A file that is really called `-` is `./-`.

What comes in is stored first, because parts of a file can only be found by reading others before. So nothing
comes out before all of it is there, and it takes that much space on the disk: in the folder of the new file, which
then needs room for both, or else in `$TMPDIR` or `/var/tmp`. It has no name there, and is gone when `rmedia` ends,
however that happens. What is no media file at all is refused at its first bytes.

A download that fails halfway looks like one that is done. For container copies, `rmedia` can make a file
from the available part, report damage and exit with 1. Elementary extraction refuses a detected gap or
truncated PES before writing. A recording that ends cleanly between packets can still be shorter than intended.
If whoever reads the new file goes away before its end, `rmedia` exits with 1 too, and says nothing.

## Turn a file into another kind

For `remux`, `cut` and `extract` without `--elementary`, the name of the new file sets the container format.

```console
$ rmedia remux talk.mp4 converted.mkv
converted.mkv  Matroska  0:02.002  12.6 kB  50 kb/s
  0  video  H.264  160x90, 29.97 fps
  1  audio  AAC    48000 Hz, 1 channel  eng
copies talk.mp4
not copied: ©nam
```

```console
$ rmedia cut talk.mkv part.mp4 --from 0.7 --to 1.7
part.mp4  MP4  0:00.999  9.2 kB  74 kb/s
  0  video  H.264  160x90, 29.97 fps    0:00.999
  1  audio  AAC    48000 Hz, 1 channel  0:00.999  eng
copies talk.mkv from 0:00.701 to 0:01.700
hidden in track 0: 0:00.200 before the start, 0:00.035 after the end, 1.1 kB
hidden in track 1: 0:00.253 before the start, 0:00.007 after the end, 535 bytes
not copied: Title, Tags
```

Pictures and sound are copied as they are, so no quality is lost and it is fast. They keep their size, shape,
rotation and colours, and sound starts at the same sample. It ends there too, as exactly as the source says.
`not copied` names all that the new file does not have, such as `©nam` or `Title`.

Matroska counts in milliseconds, mostly, so times are rounded to those. An MP4 file made of such a file gets
even ones again, worked out from how long the frames of sound are and from the frame rate. None is moved by
more than about two milliseconds.

| From | To |
|---|---|
| MP4 | `.mp4`, `.m4a`, `.m4b`, `.m4v`; `.mkv`, `.mka`, `.mks`, `.mk3d`; `.webm`, `.weba` if it holds only VP8, VP9, AV1 and Opus |
| QuickTime | `.mov`; `.mkv`, `.mka`, `.mks`, `.mk3d` |
| MP4 or QuickTime | `.ts` for [one complete H.264 video track](#copy-h264-video-into-a-transport-stream) |
| Matroska | `.mkv`, `.mka`, `.mks`, `.mk3d`; `.mp4`, `.m4a`, `.m4b`, `.m4v` |
| WebM | `.webm`, `.weba`; `.mkv`, `.mka`, `.mks`, `.mk3d`; `.mp4`, `.m4a`, `.m4b`, `.m4v` |

| Can be turned | |
|---|---|
| Either way | H.264, H.265, AV1, VP9, AAC, MP3, AC-3, FLAC, Opus |
| Only from MP4 and QuickTime into Matroska | VP8, E-AC-3 |

## What it can't do yet

- Remux another container into QuickTime, QuickTime into MP4 or Matroska into WebM.
- Copy tags, chapters or subtitle tracks between different media containers.
- Convert sound other than FLAC, Opus and integer PCM, or into anything but WAV, FLAC and Ogg Opus.
- Encode a video with subtitles, or with sound outside an unfragmented MP4. Use `remux` or `cut` to
  keep those tracks with the original video.
- Convert Ogg files with anything but Opus, such as Vorbis, or copy what is in one into another file.
- Copy a FLAC or WAV file into one of another kind.
- Keep tags and cover pictures in what `convert` makes.
- Make a JPEG thumbnail of HDR video, or make a picture of AV1 tile lists, interlaced Motion JPEG or the kind QuickTime calls `mjpb`.
- Make a JPEG thumbnail of an HDR image, or resize WebP or GIF files. HEIC resizing requires a single independently coded
  `hvc1` primary image in one local extent. Grids, auxiliary images, layers and image sequences are unsupported.
  JPEG files with four colors, as for print, can't be read at all, and neither can images of more than 256 MiB.
- Encrypted tracks, tracks whose frames are in other files, and old QuickTime sound that comes in groups of
  samples, such as IMA 4:1, can't be copied.

## Convert sound to WAV, FLAC or Ogg Opus

```console
$ rmedia convert talk.flac talk.wav
talk.wav  WAV  0:02.000  64.0 kB  256 kb/s
  0  audio  PCM  16000 Hz, 1 channel, 16 bits  0:02.000
converts talk.flac
not copied: Vorbis comment
```

WAV holds sound as it is, for programs that read nothing else. The new file has the very same samples as the
source, of the same size: 24 bits stay 24 bits. Nothing is rounded, mixed or moved.

```console
$ rmedia convert talk.flac part.wav --from 0.5 --to 1.5
part.wav  WAV  0:01.000  32.0 kB  256 kb/s
  0  audio  PCM  16000 Hz, 1 channel, 16 bits  0:01.000
converts talk.flac from 0:00.500 to 0:01.500
not copied: Vorbis comment
```

`--from` and `--to` work as they do for `cut`, but to the exact sample: the nearest one to each time. `--plan`
prints the same and writes nothing. It still decodes the source once, unless that is a WAV file, to find out how much
there is and whether it is right, so it takes about two thirds of the time.

The other way round, FLAC takes about half the room, and still gives back every sample as it was:

```console
$ rmedia convert talk.wav small.flac
small.flac  FLAC  0:02.000
  0  audio  FLAC  16000 Hz, 1 channel, 16 bits  0:02.000
converts talk.wav
```

How large it gets is only known once it is made, so that is not printed. The new file has a checksum of its sound,
with which players and `rmedia convert` find out later whether it is still what it was.

It also makes a file of the same kind, which is how to cut one:

```console
$ rmedia convert talk.wav word.wav --from 0:01.2 --to 0:01.45
word.wav  WAV  0:00.250  8.0 kB  257 kb/s
  0  audio  PCM  16000 Hz, 1 channel, 16 bits  0:00.250
converts talk.wav from 0:01.200 to 0:01.450
```

MP4, QuickTime and Matroska files can have FLAC too, or PCM, which is sound without compression. That has to be made
of whole numbers, as most is. If there are several tracks with sound, `--track` says which, as `rmedia inspect`
numbers them:

```console
$ rmedia convert voices.mkv comments.wav --track 2
comments.wav  WAV  0:01.018  32.6 kB  256 kb/s
  0  audio  PCM  16000 Hz, 1 channel, 16 bits  0:01.018
converts voices.mkv
pause: 0:00.250 at 0:00.000, where the source plays nothing either
not copied: track name, Tags
```

The sound is where it was next to the pictures. This track starts a quarter of a second after them, so the new file
has silence there, and `pause` says so. What the source says not to play is left out.

If there are pictures, a time next to the start of one is moved to it, as with `cut`. So the sound of a part fits a
cut of the same part, if that is an MP4 or QuickTime file without fragments. Any other cut may start earlier, at a
keyframe, by what `wider` says.

Opus works in the same way. Voice messages come in Ogg files with it, whose names end in `.opus` or `.ogg`:

```console
$ rmedia convert talk.opus message.wav
message.wav  WAV  0:02.000  192.0 kB  768 kb/s
  0  audio  PCM  48000 Hz, 1 channel, 16 bits  0:02.000
converts talk.opus
not copied: OpusTags
```

So do the WebM files that browsers and calls make:

```console
$ rmedia convert talk.webm voice.wav
voice.wav  WAV  0:02.000  192.0 kB  768 kb/s
  0  audio  PCM  48000 Hz, 1 channel, 16 bits  0:02.000
converts talk.webm
left out: track 0 (video), as the new file only has sound
not copied: track language, Title, Tags
```

Opus does not keep the samples it was made of. The new file has what a decoder makes of it, rounded to 16 bits. That
is always at 48000 Hz, whatever the rate was before. A part has the same sound as if all had been converted, but for a
few of the last bits: a decoder needs a while to get going, so `rmedia` starts it a second earlier.

### Make a small Ogg Opus file

For a voice recording, start with 48 kbit/s. Both `.opus` and `.ogg` select Ogg Opus.

```console
$ rmedia convert talk.flac send.opus --bitrate 48k
send.opus  Ogg Opus  0:02.000  12.4 kB  50 kb/s
  0  audio  Opus  48000 Hz, 1 channel  0:02.000
converts talk.flac
resampled track 0 from 16000 Hz to 48000 Hz, limiting any peaks above full scale
not copied: Vorbis comment
```

`--bitrate 48k` and `--bitrate 48000` request the same number of bits per second for the
Opus packets. The printed rate includes the Ogg pages, headers and final padding. Use
`--plan` to see the size before encoding. The default is 64k for mono or 128k for stereo.
Choose a multiple of 400 bits/s from 24k for mono or 48k for stereo through 510k total.

To send a one-second excerpt from a video, use `--from` and `--to`. Add `--track` if
the file has several audio tracks.

```console
$ rmedia convert talk.webm audio.ogg --from 0.25 --to 1.25
audio.ogg  Ogg Opus  0:01.000  8.4 kB  67 kb/s
  0  audio  Opus  48000 Hz, 1 channel  0:01.000
converts talk.webm from 0:00.250 to 0:01.250
left out: track 0 (video), as the new file only has sound
not copied: track language, Title, Tags
```

Opus output is lossy, even when the input is already Opus. Keep the original for further edits.
Mono and left/right stereo from 8 to 384 kHz are accepted. The cut uses the input clock.
The encoder runs at 48 kHz, rounding duration once to the nearest sample with a minimum of one.
A player uses the Ogg timing to skip encoder delay and remove padding.

### Check the conversion report

If something is wrong with the source, `rmedia` makes the file as well as it can, says what is wrong, and **exits
with 1**, so that a script does not delete the source afterwards. With `--plan` it says the same, and exits with 0:
that is what was asked for.

| What it may say | | Exits with |
|---|---|---|
| `silence` | Some of the source is missing or damaged. There is silence of the same length instead, so all that follows is still where it was. | 1 |
| `damaged` | Parts of the source can't be read. | 1 |
| `starts late` | The start of the source is missing. | 1 |
| `cut short` | The source ends too early. | 1 |
| `other sound` | The source has a checksum of all its sound, which is that of other sound, though no frame is damaged. That is only checked without `--from` and `--to`. | 1 |
| `left out: another file …` | The source is several FLAC or Ogg files, one after the other, as in recordings of internet radio. Only the first is converted. | 1 |
| `no end` | An Ogg file does not say that it ends where it does, as when a recording or a download was cut off. All that is there is converted. | 0 |
| `pause` | The source plays nothing for a while, as before a track that starts late. There is silence of that length. | 0 |
| `overlaps` | Two pieces of sound of the source are to play at the same time. Only the first has all of its own. | 1 |
| `made up` | Some frames of Opus have no sound in them, as when nobody speaks in a call. The decoder goes on from what was before them, as it is meant to. | 0 |
| `too loud` | Opus can hold sound that is louder than WAV and FLAC have numbers for. Such samples are as loud as can be. | 0 |
| `resampled` | Opus output uses a different sample rate. Any peaks above full scale are limited. | 0 |
| `sample size` | Input samples use more bits than the source says count, such as 24 in 32. WAV and FLAC keep all the stored bits. | 0 |
| `speakers assumed` | The source leaves its speakers unspecified. The new file uses the usual channel order. | 0 |
| `left out: track …` | It is not sound, such as the pictures. | 0 |
| `not enabled` | The source says that players need not play this track. | 0 |
| `left out: everything from byte …` | The source goes on after its proper end with something that is not sound, such as old tags. | 0 |
| `not copied` | Tags, pictures and the like, which the new file does not have. | 0 |

If more of its frames are damaged than can be read, nothing is made. A file that would be longer than 4 GiB (4.3 GB) is
RF64, as the first line says then: WAV with room for larger numbers. Programs have to know it to read such a file.

For a pipe, choose `--as wav`, `--as flac` or `--as opus`. The report goes to standard error.
A piped FLAC file omits the checksum because it belongs at the start and is only known at the end.

```sh
rmedia convert talk.flac - --as wav | aplay
rmedia convert talk.flac - --as opus --bitrate 48k | rmedia inspect -
```

## Resize a video

Use `--width` with either video encoder. The number is a maximum in pixels.
A picture that fits keeps its dimensions. Add `--plan` to see the actual
size and tracks before writing.

For a smaller MP4 with the original audio, limit the width to 81 pixels.
The 160×90 source becomes 80×46 because H.264 needs both dimensions even.

```console
$ rmedia convert talk.mp4 small.mp4 --video h264 --audio copy --width 81 --plan
small.mp4  MP4  0:02.002  12.3 kB  49 kb/s
  0  video  H.264  80x46, 29.97 fps     0:02.002
  1  audio  AAC    48000 Hz, 1 channel  0:02.000  eng
encodes track 0 and copies track 1 of talk.mp4
not copied: sbgp, sgpd
```

Remove `--plan` to write the file. For a silent WebM, AV1 can use the
full 81 pixels.

```console
$ rmedia convert talk.mp4 small.webm --video-only av1 --width 81
small.webm  WebM  0:02.002  8.6 kB  35 kb/s
  0  video  AV1  81x46
encodes track 0 of talk.mp4
```

- For a reduction, H.264 rounds the width down to an even number, at
  least 2. AV1 accepts widths starting at 1. Each uses the nearest
  proportional height that fits the input and codec, rounding ties up.
- Each output sample is an area average. The filter uses the stated
  chroma position, sampling as left when unspecified. Deeper video
  rounds to 8 bits once, after filtering.
- A saved plan keeps the requested bound in `request.task.width` and
  the encoded dimensions in `expected.result.tracks[0].setups[0]`.

### Check resized pictures locally

From the workspace root, build the program and both direct encoders.
These optional checks use PyAV and FFmpeg to decode, and NumPy to
calculate each output sample from the exact overlaps of the input and
output cells. The generated cases need libvpx and the AV1 comparison
also uses libaom.

```sh
cargo build --release -p media-cli --bin rmedia -p media-h264 --example encode -p media-av1 --example av1_encode
uv run media/scripts/videocheck.py target/release --generate --width 81
uv run media/scripts/videocheck.py target/release --generate --width 81 --video av1 --aom
```

## Convert video to AV1

To encode video as AV1 and keep the AAC packets from an MP4, use `--video av1 --audio copy`.

```console
$ rmedia convert talk.mp4 av1.mp4 --video av1 --audio copy
av1.mp4  MP4  0:02.002  22.2 kB  89 kb/s
  0  video  AV1  160x90, 29.97 fps    0:02.002
  1  audio  AAC  48000 Hz, 1 channel  0:02.000  eng
encodes track 0 and copies track 1 of talk.mp4
not copied: sbgp, sgpd
```

The last line lists sample group boxes omitted from this file. The audio packets
are copied intact. Use `--track` to choose one video and repeat `--audio-track`
to choose the sound tracks. Copying sound needs MP4 without fragments.

For a one-second silent WebM preview, select the time range and the distance
between keyframes. Cuts can start between source keyframes.

```console
$ rmedia convert talk.mp4 preview.webm --video-only av1 --quantizer 110 --key-interval 15 --from 0.25 --to 1.25
preview.webm  WebM  0:01.000  12.8 kB  102 kb/s
  0  video  AV1  160x90
encodes track 0 of talk.mp4 from 0:00.250 to 0:01.250
```

- `--video-only av1` writes MP4, Matroska or WebM. For a pipe use `- --as webm`,
  `- --as mkv` or `- --as mp4`. For fragmented MP4 add `--fragments 0` to
  start a fragment at each keyframe. The default interval is 60 pictures.
- `--quantizer` sets the AV1 base index, from 0 to 255. The default is 90.
  Larger numbers usually make smaller files. Index 0 preserves the 8-bit
  samples supplied to the encoder. See [measurements and limits](../codecs/av1/README.md).
- Input may be AV1, VP9, HEVC or H.264 in MP4, QuickTime, Matroska or WebM.
  Use upright, progressive SDR 4:2:0 with square pixels, no transparency and
  no extra crop. Odd dimensions are fine. Deeper inputs are rounded to 8 bits
  and the plan says so. When both the chroma position and the transfer function
  are missing, the plan reports that it assumes BT.709 transfer for AV1.
  Planning uses a temporary file even with `--plan`. To keep the original
  compressed video, use `remux`.

## Convert video to H.264

To change the video codec and keep the original sound, pair `--video h264` with `--audio copy`.

```console
$ rmedia convert talk.webm movie.mp4 --video h264 --audio copy
movie.mp4  MP4  0:02.002  16.4 kB  65 kb/s
  0  video  H.264  160x90, 29.97 fps    0:02.002
  1  audio  Opus   48000 Hz, 1 channel  0:02.000  eng
encodes track 0 and copies track 1 of talk.webm
not copied: Title, Tags
```

The new MP4 contains the video first and all audio tracks in source order. The player must support
the original audio codec. This example still needs Opus. The command preserves the audio packets
without decoding them and applies the same cut to picture and sound. As with `cut`, some audio
packets may contain samples outside the selection. The plan says how much is hidden.
If a track starts late, a cut may keep extra packets up to 250 ms after the end so players can
trim the last one correctly. **That sound is still in the file.** If there are too few packets
or the delay is too long, `delayed sound` warns that some players may trim the end differently.

Select the video with `--track` and repeat `--audio-track` for each audio track you want. For example,
keep just the second voice and begin where it first comes in.

```console
$ rmedia convert voices.mkv notes.mp4 --video h264 --audio copy --audio-track 2 --track 0 --from 0.25 --to 0.75
notes.mp4  MP4  0:00.500  8.4 kB  135 kb/s
  0  video  H.264  160x90, 32 fps on average  0:00.500
  1  audio  FLAC   16000 Hz, 1 channel        0:00.500
encodes track 0 and copies track 2 of voices.mkv from 0:00.250 to 0:00.750
hidden in track 2: 0:00.012 after the end
not copied: Tags
```

Copying audio requires an MP4 without fragments. For a pipe, add `--as mp4`. Planning stores the
sound with the encoded pictures in a temporary file. If a selected audio track is absent from the
cut or its timing cannot be preserved, the command stops before writing. Each audio track must
be continuous and play once at normal speed in the selection. It may start late.

For a silent video that plays on devices without VP9 or AV1, use `--video-only h264`.

```console
$ rmedia convert talk.webm silent.mp4 --video-only h264
silent.mp4  MP4  0:02.002  10.5 kB  42 kb/s
  0  video  H.264  160x90, 29.97 fps  0:02.002
encodes track 0 of talk.webm
```

This takes one track of AV1, VP9, HEVC or H.264 from MP4, QuickTime, Matroska or WebM. If there is more than one video,
choose one by its number in `rmedia inspect`, as in `--track 0`. With `--video-only`, the new file contains only the video.
To keep the pictures as they are and change only the container, use `remux`. Encoding again loses detail.

To start between keyframes and keep just the pictures on screen during one second, use `--from` and `--to`.

```console
$ rmedia convert talk.mp4 short.mkv --video-only h264 --from 0.25 --to 1.25 --key-interval 15 --quantizer 22
short.mkv  Matroska  0:01.000  14.4 kB  115 kb/s
  0  video  H.264  160x90
encodes track 0 of talk.mp4 from 0:00.250 to 0:01.250
```

As for [a cut](#cut-out-a-part), times very close to a picture boundary move to it. The plan shows the times used.
The picture on screen at the start becomes a keyframe. The first and last pictures last only as long as they
are in the selection. If the first picture starts later, the output keeps that wait. MP4 uses the track
clock and Matroska rounds picture boundaries to milliseconds.

For example, starting 32 ms into a 29.97 fps video leaves just over 1 ms of the first picture.
That interval would exceed the H.264 frame rate limit. With an unfragmented MP4, `rmedia` uses
an edit to show just that part and starts a new group at the second picture. The plan reports
32 ms hidden between edits. Use a seekable file for playback. Some players ignore edits when
reading a pipe. For example, GStreamer 1.28.10 dropped the first picture from this cut when
reading standard input. For Matroska and fragmented MP4, start at the picture boundary.

- `--key-interval 15` starts a group at least every 15 pictures. The default is 60. Use 1 to seek to any picture
  without decoding others. With `--fragments 0` in MP4, each group starts a new fragment.
- `--quantizer 22` asks for more detail than the default of 26, usually at the cost of a larger file. The range
  is 0 to 51. Even 0 is lossy. The encoder can raise the number to fit the H.264 level.
- With `-` as the destination, add `--as mp4` or `--as mkv`. Planning encodes the selected pictures into
  a temporary file before writing any output. Even `--plan` needs this space.

Pictures must be upright, progressive SDR 4:2:0 with square pixels, no extra crop and no
transparency. Output dimensions must be even after any [resizing](#resize-a-video).
The new file has 8 bits per sample. If the source has more, the plan says so.

```console
$ rmedia convert av1.webm video.mp4 --video-only h264 --plan
video.mp4  MP4  0:02.000  12.2 kB  49 kb/s
  0  video  H.264  112x64, 10 fps  0:02.000
encodes av1.webm
track 0 was rounded from 10-bit luma and 10-bit chroma to 8 bits
```

## Make a picture of a video

```console
$ rmedia thumbnail talk.mp4 cover.png --at 1.2 --width 100
cover.png  PNG  100x56  5.2 kB
shows talk.mp4 at 0:01.168
colors assumed: track 0 does not say how they are stored, and they are read as those of standard definition (BT.601)
```

The new file looks as the video does in a player: turned the right way up, without what is to be cut off at the edges,
and with square pixels. If those of the video are not square, the picture gets smaller in one
direction. It is never made larger, so `--width` and `--height` are the most it may have, and with both it fits into
both.

The video can be AV1, H.264, H.265 (HEVC), VP9 or Motion JPEG. `--at` takes the picture on screen at that time.

In this 10-bit HEVC clip, the picture at 0.9 seconds is stored after the keyframe at 1 second.
At 0.95 seconds it is still the one on screen.

```console
$ rmedia thumbnail turn.mp4 hevc.png --at 0.95 --width 70
hevc.png  PNG  70x40  5.3 kB
shows turn.mp4 at 0:00.900
```

HEVC thumbnails need standard dynamic range, one layer and complete frames. The stream can supply a display
window and pixel shape where the track leaves them out.

In this AV1 clip, the frame that comes on at 1.2 seconds was decoded earlier and held to show at that moment.
Its film grain is added when it is shown.

```console
$ rmedia thumbnail av1.webm still.png --at 1.25 --width 70
still.png  PNG  70x40  6.0 kB
shows av1.webm at 0:01.200
```

For this VP9 video, the frame at 1.235 seconds is still on screen at 1.25. A packet can hold several
pictures at that time. If it shows several sizes of the same picture, the last one is used.

```console
$ rmedia thumbnail talk.webm preview.png --at 1.25 --width 80
preview.png  PNG  80x45  4.2 kB
shows talk.webm at 0:01.235
colors assumed: track 0 does not say how they are stored, and they are read as those of standard definition (BT.601)
```

For a transparent VP9 video in WebM or Matroska, use PNG to keep the background transparent.
JPEG puts white behind the picture. The track must declare transparency and supply one mask per frame.
Other block additions, packed frames and several frames sharing one mask are unsupported.

```console
$ rmedia thumbnail badge.webm badge.png --at 0.6 --width 32
badge.png  PNG  32x18  720 bytes
shows badge.webm at 0:00.600
```

```console
$ rmedia thumbnail badge.webm badge.jpg --at 0.6 --width 32
badge.jpg  JPEG  32x18  486 bytes
shows badge.webm at 0:00.600
on white: the image is transparent in places, which a JPEG file can't be
```

Decoding can start at a keyframe, usually one every few seconds. For a quicker preview, `--keyframe` takes
the last one at or before `--at`, or the first if there is none.

```console
$ rmedia thumbnail av1.webm av1.jpg --at 1.25 --width 70 --keyframe
av1.jpg  JPEG  70x40  2.3 kB
shows av1.webm at 0:01.000, the last keyframe before 0:01.250
```

Without `--at` it picks one itself: the last keyframe within the first tenth of the video, as many start with something
black.

```console
$ rmedia thumbnail talk.mkv first.png
first.png  PNG  160x90  10.5 kB
shows talk.mkv at 0:00.000
colors assumed: track 0 does not say how they are stored, and they are read as those of standard definition (BT.601)
```

A PNG file has every pixel as it is. A JPEG file, whose name ends in `.jpg` or `.jpeg`, is much smaller for what a camera
saw. `--quality` goes from 1 to 100 and is 90 if you don't say. For small pictures 75 is good enough:

```console
$ rmedia thumbnail talk.mp4 cover.jpg --at 1.2 --width 100 --quality 75
cover.jpg  JPEG  100x56  2.0 kB
shows talk.mp4 at 0:01.168
colors assumed: track 0 does not say how they are stored, and they are read as those of standard definition (BT.601)
```

Two by two pixels of a JPEG file share their color (4:2:0), as they do in most videos.

`--track` says which video if there are several, `--plan` writes nothing, and `-` stands for a pipe:
`rmedia thumbnail talk.mp4 - | wl-copy`. That is a PNG file, or a JPEG file with `--as jpeg`.

| What it may say | | Exits with |
|---|---|---|
| `colors assumed` | The video does not say how its colors are stored, or which red, green and blue they are made of. They are read as the usual ones for its size. | 0 |
| `not cropped` | The file says what to cut off at the edges, but of a picture of another size than this one. | 0 |
| `damaged` | Parts of the source can't be read, but the picture could be. | 0 |
| `damaged picture` | Parts of the picture itself are missing, or of one that it depends on, or something between the two can't be read. They may be gray, or from another picture. | 1 |
| `missing picture` | The source lists a picture for that time, but does not have it. With `--keyframe`, this is the last keyframe before it that is there, or else the first. Without, nothing is made. | 1 |

## Make a smaller image

JPEG, PNG, AVIF and HEIC stills can be the source as well:

```console
$ rmedia thumbnail photo.jpg small.jpg --width 60
small.jpg  JPEG  60x80  2.5 kB
shows photo.jpg
```

Cameras store a photo the way they were held, and note which side is up. The new image is stored upright, so every program
shows it right. **Nothing else that is noted in the photo gets into the new file**, such as where and when it was
taken. SDR thumbnails use 8-bit sRGB, including when the source profile is Display P3 or the source uses 16-bit samples.
PQ and HLG thumbnails from images or video use 16-bit PNG and keep the resolved primaries and transfer.
They carry no mastering-display or dynamic HDR metadata. Where the old one is transparent, a new PNG file is, too.

Without `--width` and `--height` the new image has the size of the old one. An image has no times and no tracks, so there is no
`--at` or `--track`. JPEG and PNG previews are ignored. For AVIF, the primary item selects the image. It must be one AV1 image
in one local extent. Rotation and CICP color are supported. Grids, alpha, layers, image sequences,
mirroring, clean aperture and ICC profiles are refused.

HEIC supports a `heic` or `heix` brand with a single independently coded HEVC primary image (`hvc1`) in one local
extent and one VPS, SPS and PPS in `hvcC`. Rotation and CICP color are supported. The same exclusions apply, including
the grids and auxiliary images found in many phone photos. The reader targets the repository's ISO/IEC 23008-12:2022
and ISO/IEC 14496-15:2024 editions.

| What it may say | | Exits with |
|---|---|---|
| `colors assumed` | The image has a color profile, or numbers in its place, that `rmedia` doesn't know in full. Adobe RGB is one. What it doesn't know is taken for sRGB, so some colors may be paler or stronger than they should be. | 0 |
| `on white` | The image is transparent in places, which a JPEG file can't be, so there is white behind it. Make a `.png` file to keep it as it is. | 0 |
| `damaged picture` | Parts of the image can't be read. They may be gray or wrong. | 1 |

## The same for programs

```console
$ rmedia inspect --json talk.mp4
{
  "path": "talk.mp4",
  "format": "MP4",
  "fragmented": false,
  "size": 13782,
  "length": {
    "seconds": 2.002,
    "ticks": 480480,
    "ticks_per_second": 240000,
    "declared": true
  },
  "tracks": [
    {
      "index": 0,
      "kind": "video",
      "language": null,
      "name": null,
      "start": {
        "seconds": 0.0,
        "ticks": 0,
        "ticks_per_second": 30000
      },
      "length": {
        "seconds": 2.002,
        "ticks": 480480,
        "ticks_per_second": 240000,
        "declared": true
      },
      "frame_rate": {
        "per_second": 29.97002997002997,
        "frames": 1,
        "over": {
          "seconds": 0.03336666666666667,
          "ticks": 1001,
          "ticks_per_second": 30000
        },
        "declared": false,
        "varies": false
      },
      "setups": [
        {
          "codec": "H.264",
          "stored_name": "avc1",
          "codec_string": "avc1.640015",
          "packing": "none",
          "external": false,
          "width": 160,
          "height": 90,
          "alpha_mode": null,
          "sample_rate": null,
          "channels": null,
          "bits": null
        }
      ]
    },
    {
      "index": 1,
      "kind": "audio",
      "language": "eng",
      "name": null,
      "start": {
        "seconds": 0.0,
        "ticks": 0,
        "ticks_per_second": 48000
      },
      "length": {
        "seconds": 2.0,
        "ticks": 480000,
        "ticks_per_second": 240000,
        "declared": true
      },
      "frame_rate": null,
      "setups": [
        {
          "codec": "AAC",
          "stored_name": "mp4a",
          "codec_string": "mp4a.40.2",
          "packing": "none",
          "external": false,
          "width": null,
          "height": null,
          "alpha_mode": null,
          "sample_rate": 48000.0,
          "channels": 1,
          "bits": null
        }
      ]
    }
  ],
  "images": [],
  "coverage": {
    "read": "whole"
  },
  "notes": [
    {
      "note": "not_read",
      "name": "udta",
      "at": 13693,
      "count": 1
    }
  ]
}
```

Every field below is always there, as `null` if the file does not say. Later versions may add fields,
and words where a field holds one of a few.

| Of the file | |
|---|---|
| `path` | As given, with U+FFFD for what is not Unicode. `null` for what comes through a pipe. |
| `format` | `MP4`, `QuickTime`, `Matroska`, `WebM`, `MPEG-TS`, `Ogg`, `FLAC`, `WAV`, `JPEG` or `PNG`, by its contents. |
| `fragmented` | Whether its samples may come in fragments. `null` for all but MP4 and QuickTime. |
| `size` | In bytes. |
| `length` | How long it plays. |
| `tracks` | In the order of the file. Empty for an image. |
| `images` | A list with the image of a JPEG, PNG, AVIF or HEIC still, and empty for any other. |
| `coverage` | How far it was read, which says nothing of whether an image is damaged. `read` is `whole`, `up_to_frames` (Matroska, WebM, Ogg and FLAC, `at` where the first of them start, or in Ogg soon after), `prefix` (MPEG-TS, `at` just after the last packet inspected) or `stopped` (`at` a fault, with the `reason`). |
| `notes` | What else there is to know, below. |

MPEG-TS adds `transport` with `transport_stream_id`, directory `version`, optional `network_pid`
and `programs` in directory order. Each program has a `number`, `map_pid`, map `version`, optional
`pcr_pid` and `streams`. For a missing map the last three fields are `null`. An empty map has
`streams: []`. Each stream gives its `pid`, numeric `stream_type` and index `track` in `tracks`.

| Of a track | |
|---|---|
| `index` | Its place among the tracks that can be read, from 0. |
| `kind` | `video`, `audio`, `subtitle` or `other`. |
| `language` | A code such as `eng` or `pt-BR`. |
| `name` | For people to read. Only from Matroska and WebM. |
| `start` | When it first plays, with edits applied. |
| `length` | How long it plays from there. |
| `frame_rate` | `frames` in the time `over`, which is exact. `per_second` is that as a float. If it `varies`, that is all of them. |
| `setups` | How it is coded. MP4 can switch between several. |

| Of a setup | |
|---|---|
| `codec` | One name for each codec, whatever the container. `other` if `rmedia` has none for it. |
| `stored_name` | What the container calls it. |
| `codec_string` | What browsers and playlists call it, with what a player has to know to tell whether it can play it: `avc1.640015`, `mp4a.40.2`. `null` if the file does not say enough. |
| `packing` | What was done to the codec's frames: `none`, `stripped`, `zlib`, `encrypted` or `unknown`. |
| `external` | Whether the frames are in another file. |
| `width`, `height` | In pixels as coded. A file may ask for the picture to be stretched, turned or cut. |
| `alpha_mode` | Effective Matroska or WebM `AlphaMode`. The default is 0. A value of 1 declares a mask. Other values are kept as stored. `null` outside Matroska and WebM video. |
| `sample_rate`, `channels` | As the container has them. The codec's own setup can differ, and is then right. |
| `bits` | Of a value of uncompressed sound, or of FLAC. If a WAV file stores more than count, those that count. |

| Of an image | |
|---|---|
| `codec` | `JPEG` or `PNG`. |
| `width`, `height` | In pixels as stored, before it is turned. |
| `bits` | Of each sample once it is decoded: 8 or 16. |
| `mirrored` | Whether left and right are to be swapped to show it. |
| `turned` | How far it is to be turned after that to show it, clockwise: 0, 90, 180 or 270 degrees. |
| `transparency` | Whether the file says how opaque its pixels are. All of them can still be opaque. |

A time is exactly `ticks / ticks_per_second`; `seconds` is the same, rounded to a float. `declared` tells
what the file only says from what was worked out from its frames.

| `note` | |
|---|---|
| `damaged` | What was left out for it, by its `reason`. `at` is the byte. |
| `cut_short` | The file ends `missing` bytes before it says it does. |
| `not_read` | It has `count` things of this `name` that `rmedia` does not read, the first `at` this byte. |
| `missing_program_maps` | The first `searched` bytes left `count` programs without a map. |
| `more_files` | More files follow the first in this one, as in recordings of internet radio in Ogg. Only the first is described, without its length. |
| `no_end` | The `track`, by its index, does not say that it ends where it does: a recording or download that was cut off, or a damaged last page. Only in Ogg. |
| `animation` | A PNG file has an animation, which `rmedia` does not read, only the image that programs without animations show. |
| `trailing` | More bytes follow `at` the end of the file proper. |
| `more` | `count` more things are damaged or were not read. |

## Instead of ffmpeg and ffprobe

| | |
|---|---|
| `ffprobe -show_programs -of json news.ts` | `rmedia inspect news.ts --json` |
| `ffmpeg -i talk.mp4 -map 0:s:0 notes.srt` | `rmedia extract talk.mp4 notes.srt --subtitles` for a single plain `tx3g` track |
| `ffmpeg -i lecture.mkv -map 0:s:0 notes.srt` | `rmedia extract lecture.mkv notes.srt --subtitles` for a single SubRip track |
| `ffmpeg -i talk.mp4 -map 0:v:0 -c copy -f mpegts video.ts` | `rmedia extract talk.mp4 video.ts --track 0` |
| `ffmpeg -re -i talk.mp4 -map 0:a:0 -c copy -f rtp rtp://127.0.0.1:5004` | [Check hidden samples first](#send-aac-over-rtp) with `rmedia rtp talk.mp4 127.0.0.1:5004 --aac --plan` |
| `ffmpeg -re -i talk.opus -map 0:a:0 -c copy -f rtp rtp://127.0.0.1:5004` | [Check hidden samples first](#send-opus-over-rtp) with `rmedia rtp talk.opus 127.0.0.1:5004 --opus --plan` |
| `ffmpeg -re -i talk.mp4 -map 0:v:0 -c copy -f rtp rtp://127.0.0.1:5004` | `rmedia rtp talk.mp4 127.0.0.1:5004 --video --h264` |
| `ffmpeg -re -i talk.mp4 -map 0:v:0 -c copy -f mpegts srt://127.0.0.1:9000` | `rmedia srt talk.mp4 127.0.0.1:9000 --video` |
| `ffmpeg -re -i talk.mp4 -map 0:v:0 -c copy -f rtp_mpegts rtp://127.0.0.1:5004` | `rmedia rtp talk.mp4 127.0.0.1:5004 --video` |
| `ffmpeg -i news.ts -map 0:0 -c copy -f data video.h264` | `rmedia extract news.ts video.h264 --track 0 --elementary` |
| `ffmpeg -ss 1:00 -to 2:00 -i talk.mp4 -map 0 -c copy clip.mp4` | `rmedia cut talk.mp4 clip.mp4 --from 1:00 --to 2:00` |
| `ffmpeg -ss 1:00 -i talk.mp4 -t 30 -map 0 -c copy clip.mp4` | `rmedia cut talk.mp4 clip.mp4 --from 1:00 --to 1:30` |
| `ffmpeg -ss 1:00 -to 2:00 -i talk.webm -map 0 -c copy clip.webm` | `rmedia cut talk.webm clip.webm --from 1:00 --to 2:00` |
| `ffmpeg -i talk.mp4 -map 0 -c copy -movflags +faststart new.mp4` | `rmedia remux talk.mp4 new.mp4` |
| `ffmpeg -i talk.webm -map 0 -c copy -cues_to_front 1 new.webm` | `rmedia remux talk.webm new.webm` |
| `ffmpeg -i talk.mp4 -map 0 -c copy talk.mkv` | `rmedia remux talk.mp4 talk.mkv` |
| `ffmpeg -i talk.mkv -map 0:v -map 0:a -c copy -movflags +faststart talk.mp4` | `rmedia remux talk.mkv talk.mp4` |
| `ffmpeg -i talk.mp4 -map 0 -c copy -movflags +frag_keyframe+empty_moov+default_base_moof live.mp4` | `rmedia remux talk.mp4 live.mp4 --fragments 0` |
| `ffmpeg -i talk.mkv -map 0:v -map 0:a -c copy -f mp4 -movflags +frag_keyframe+empty_moov - \| …` | `rmedia remux talk.mkv - --as mp4 \| …` |
| `ffmpeg -i talk.mp4 -map 0:v:0 -c copy -f hls -hls_playlist_type vod -hls_flags single_file -hls_time 1 hls-ts/index.m3u8` | `rmedia hls talk.mp4 hls-ts --mpeg-ts --video --segment-duration 1` |
| `ffmpeg -i talk.mp4 -map 0 -c copy -f hls -hls_playlist_type vod -hls_segment_type fmp4 -hls_flags single_file -hls_time 1 stream/index.m3u8` | `rmedia hls talk.mp4 stream --segment-duration 1` |
| `ffmpeg -i talk.mp4 -map 0:v:0 -map 0:a:0 -c copy -f dash -seg_duration 1 show/index.mpd` | `rmedia dash talk.mp4 show --segment-duration 1` |
| `ffmpeg -i talk.mp4 -map 0:a:0 -c copy -f dash sound/index.mpd` | `rmedia dash talk.mp4 sound --audio` |
| `ffmpeg -i talk.mp4 -map 0:v:0 -c copy -f dash -seg_duration 1 video/index.mpd` | `rmedia dash talk.mp4 video --video --segment-duration 1` |
| `ffmpeg -i talk.mp4 -vn -c copy talk.m4a` | `rmedia extract talk.mp4 talk.m4a --audio` |
| `ffmpeg -i talk.mp4 -map 0:1 -c copy new.mp4` | `rmedia extract talk.mp4 new.mp4 --track 1` |
| `ffmpeg -i talk.mp4 -map 0:v:0 -map 0:a -c:v libsvtav1 -c:a copy av1.mp4` | `rmedia convert talk.mp4 av1.mp4 --video av1 --audio copy` |
| `ffmpeg -i talk.mp4 -map 0:v:0 -c:v libsvtav1 -g 15 preview.webm` | `rmedia convert talk.mp4 preview.webm --video-only av1 --key-interval 15` |
| `ffmpeg -i talk.webm -map 0:v:0 -map 0:a -c:v libx264 -qp 26 -g 60 -c:a copy movie.mp4` | `rmedia convert talk.webm movie.mp4 --video h264 --audio copy` |
| `ffmpeg -i talk.mp4 -vf scale=128:-2 -c:v libx264 -c:a copy small.mp4` | `rmedia convert talk.mp4 small.mp4 --video h264 --audio copy --width 128` |
| `ffmpeg -i talk.webm -map 0:v:0 -c:v libx264 -qp 26 -g 60 silent.mp4` | `rmedia convert talk.webm silent.mp4 --video-only h264` |
| `ffmpeg -i talk.flac talk.wav` | `rmedia convert talk.flac talk.wav` |
| `ffmpeg -i talk.flac -c:a pcm_s24le talk.wav`, if it has 24 bits | the same |
| `ffmpeg -ss 1:00 -to 2:00 -i talk.flac clip.wav` | `rmedia convert talk.flac clip.wav --from 1:00 --to 2:00` |
| `ffmpeg -ss 1:00 -to 2:00 -i talk.wav clip.wav`, if it has 16 bits | `rmedia convert talk.wav clip.wav --from 1:00 --to 2:00` |
| `ffmpeg -i talk.wav -compression_level 8 talk.flac` | `rmedia convert talk.wav talk.flac` |
| `ffmpeg -i talk.mkv -map 0:2 talk.wav` | `rmedia convert talk.mkv talk.wav --track 2` |
| `ffmpeg -i talk.flac -c:a libopus -b:a 48k -vbr off send.opus` | `rmedia convert talk.flac send.opus --bitrate 48k` |
| `ffmpeg -c:a libopus -i talk.opus talk.wav` | `rmedia convert talk.opus talk.wav` |
| `ffmpeg -c:a libopus -i talk.webm talk.wav` | `rmedia convert talk.webm talk.wav` |
| `ffmpeg -c:v libvpx-vp9 -i badge.webm -frames:v 1 badge.png` | `rmedia thumbnail badge.webm badge.png --at 0` |
| `ffmpeg -ss 0.9 -i turn.mp4 -frames:v 1 -vf scale=70:-1 hevc.png` | `rmedia thumbnail turn.mp4 hevc.png --at 0.9 --width 70` |
| `ffmpeg -ss 1:00 -i talk.mp4 -frames:v 1 cover.png` | `rmedia thumbnail talk.mp4 cover.png --at 1:00` |
| `ffmpeg -ss 1:00 -i talk.mp4 -frames:v 1 -vf "scale='min(320,iw)':-1" cover.png` | `rmedia thumbnail talk.mp4 cover.png --at 1:00 --width 320` |
| `ffmpeg -ss 1:00 -i talk.mp4 -frames:v 1 -q:v 2 cover.jpg` | `rmedia thumbnail talk.mp4 cover.jpg --at 1:00` |
| `ffmpeg -i photo.jpg -vf "scale='min(320,iw)':-1" -map_metadata -1 small.jpg` | `rmedia thumbnail photo.jpg small.jpg --width 320` |
| `ffprobe talk.mp4` | `rmedia inspect talk.mp4` |
| `ffprobe -v error -of json -show_format -show_streams talk.mp4` | `rmedia inspect --json talk.mp4` |
| `ffprobe -v error -show_entries format=duration -of csv=p=0 talk.mp4` | `rmedia inspect --json talk.mp4 \| jq .length.seconds` |

What is different:

- All tracks are copied unless you say otherwise. `ffmpeg` picks one of each kind without `-map`.
- `--to` is always a time of the source. In `ffmpeg` that depends on whether `-to` comes before `-i`.
- A file that is there already is never replaced, and you are not asked.
- WAV and FLAC keep the integer input sample size. `ffmpeg` makes 16 bits of whatever goes into a WAV file, unless told otherwise.
- `convert` exits with 1 if sound is damaged, missing or left out, or is not what the source's checksum is of.
  `ffmpeg` exits with 0. If a frame is missing, all that follows comes too early in its file, and it keeps what a
  damaged one decodes to, often without a word.
- Opus input is decoded like libopus. The decoder that `ffmpeg` picks without `-c:a libopus` differs from that for speech at
  low rates, by far more than rounding.
- A thumbnail is of the picture that is on at that time. For a time between two pictures, `ffmpeg` takes the later one.
- A thumbnail has square pixels, and shrinking it averages light, so fine bright lines don't get darker. `ffmpeg` stores
  the shape of the pixels instead, which most programs ignore, and averages the numbers that stand for light.
- An SDR thumbnail of an image is converted to sRGB. `ffmpeg` keeps the color profile and the numbers as they are, so the new
  image is only right in programs that look at the profile. It also keeps 16 bits, while SDR thumbnails use 8 bits.
- A JPEG file of an image that is transparent in places has white behind it, and `on white` says so. `ffmpeg` shows the
  colors that are stored there, whatever they are, as if all were opaque.
- The quality of a JPEG file goes from 1 to 100, as in most programs, and more is better. With `-q:v` of `ffmpeg` it goes
  from 31 down to 2.
- An MP4 file in a pipe need not have fragments. All of it is worked out before the first byte is written, so its
  index can come first.
