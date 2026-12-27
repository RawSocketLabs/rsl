# rmedia

Works with media files from the command line. So far it says what is in MP4, QuickTime, Matroska and WebM
files.

```sh
cargo install --path media/cli
```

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

A damaged file is described as far as it can be read, and `rmedia` still exits with 0. It exits with 1 if
no track can be read, and with 2 if the command itself is wrong.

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
          "packing": "none",
          "external": false,
          "width": 160,
          "height": 90,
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
          "packing": "none",
          "external": false,
          "width": null,
          "height": null,
          "sample_rate": 48000.0,
          "channels": 1,
          "bits": null
        }
      ]
    }
  ],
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
| `path` | As given, with U+FFFD for what is not Unicode. |
| `format` | `MP4`, `QuickTime`, `Matroska` or `WebM`, by its contents. |
| `fragmented` | Whether its samples may come in fragments. `null` for Matroska and WebM. |
| `size` | In bytes. |
| `length` | How long it plays. |
| `tracks` | In the order of the file. |
| `coverage` | How far it was read. `read` is `whole`, `up_to_frames` (Matroska and WebM, `at` the first of them) or `stopped` (`at` a fault, with the `reason`). |
| `notes` | What else there is to know, below. |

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
| `packing` | What was done to the codec's frames: `none`, `stripped`, `zlib`, `encrypted` or `unknown`. |
| `external` | Whether the frames are in another file. |
| `width`, `height` | In pixels as coded. A file may ask for the picture to be stretched, turned or cut. |
| `sample_rate`, `channels` | As the container has them. The codec's own setup can differ, and is then right. |
| `bits` | Of a value of uncompressed sound. |

A time is exactly `ticks / ticks_per_second`; `seconds` is the same, rounded to a float. `declared` tells
what the file only says from what was worked out from its frames.

| `note` | |
|---|---|
| `damaged` | What was left out for it, by its `reason`. `at` is the byte. |
| `cut_short` | The file ends `missing` bytes before it says it does. |
| `not_read` | It has `count` things of this `name` that `rmedia` does not read, the first `at` this byte. |
| `trailing` | More bytes follow `at` the end of the file proper. |
| `more` | `count` more things are damaged or were not read. |

## Instead of ffprobe

| | |
|---|---|
| `ffprobe talk.mp4` | `rmedia inspect talk.mp4` |
| `ffprobe -v error -of json -show_format -show_streams talk.mp4` | `rmedia inspect --json talk.mp4` |
| `ffprobe -v error -show_entries format=duration -of csv=p=0 talk.mp4` | `rmedia inspect --json talk.mp4 \| jq .length.seconds` |
