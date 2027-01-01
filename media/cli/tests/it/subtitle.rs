//! The text in a pipe must match the plan and the file, with no diagnostics mixed in.

use std::fs;

use super::{folder, pipe, rejected_before_reading, run_in};

/// Matroska with overlapping subtitles, an initial gap and multiline Unicode.
pub(super) fn sample() -> Vec<u8> {
    fn element(id: &[u8], data: &[u8]) -> Vec<u8> {
        let size = u32::try_from(data.len()).unwrap().to_be_bytes();
        [id, &[1, 0, 0, 0], &size, data].concat()
    }

    fn cue(at: i16, duration: u16, text: &str) -> Vec<u8> {
        let data = [&[0x81][..], &at.to_be_bytes(), &[0], text.as_bytes()].concat();
        let block = element(&[0xa1], &data);
        let length = element(&[0x9b], &duration.to_be_bytes());
        element(&[0xa0], &[block, length].concat())
    }

    let header = element(
        &[0x1a, 0x45, 0xdf, 0xa3],
        &element(&[0x42, 0x82], b"matroska"),
    );
    let info = element(&[0x15, 0x49, 0xa9, 0x66], &[]);
    let track = [
        element(&[0xd7], &[1]),
        element(&[0x73, 0xc5], &[1]),
        element(&[0x83], &[17]),
        element(&[0x86], b"S_TEXT/UTF8"),
    ]
    .concat();
    let tracks = element(&[0x16, 0x54, 0xae, 0x6b], &element(&[0xae], &track));
    let blocks = [
        element(&[0xe7], &[0]),
        cue(125, 2375, "North & south\n雪"),
        cue(1500, 500, "Hello, world"),
        cue(3025, 1475, "Later 🕒"),
    ]
    .concat();
    let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &blocks);
    let segment = element(&[0x18, 0x53, 0x80, 0x67], &[info, tracks, cluster].concat());
    [header, segment].concat()
}

pub(super) const CLIPPED: &str = concat!(
    "WEBVTT\n\n00:00:00.000 --> 00:00:01.250\nNorth &amp; south\n雪\n\n",
    "00:00:01.000 --> 00:00:01.250\nHello, world\n\n",
);

#[test]
fn subtitle_files_and_pipes_have_exact_bytes() {
    let dir = folder(&[]);
    let sample = sample();
    let srt = concat!(
        "1\n00:00:00,125 --> 00:00:02,500\nNorth & south\n雪\n\n",
        "2\n00:00:01,500 --> 00:00:02,000\nHello, world\n\n",
        "3\n00:00:03,025 --> 00:00:04,500\nLater 🕒\n\n",
    );
    let (out, err, code) = pipe(
        &dir,
        &["extract", "-", "-", "--subtitles", "--as", "srt"],
        &sample,
    );
    assert_eq!(code, Some(0), "{err}");
    assert!(err.contains("SubRip  3 cues  141 bytes"), "{err}");
    assert_eq!(out, srt.as_bytes());
    let args = ["extract", "-", "notes.SRT", "--track", "0"];
    let (_, err, code) = pipe(&dir, &args, &sample);
    assert_eq!(code, Some(0), "{err}");
    let file = dir.path().join("notes.SRT");
    assert_eq!(fs::read(&file).unwrap(), out);
    let again = run_in(&dir, &args);
    assert_ne!(again.2, Some(0));
    assert_eq!(fs::read(&file).unwrap(), out);
}

#[test]
fn a_bad_last_cue_leaves_the_pipe_empty_even_if_the_range_ends_earlier() {
    let dir = folder(&[]);
    let mut sample = sample();
    let args = [
        "extract", "-", "-", "--track", "0", "--as", "vtt", "--from", "0.5", "--to", "1.75",
    ];
    let (out, err, code) = pipe(&dir, &args, &sample);
    assert_eq!(code, Some(0), "{err}");
    assert!(err.contains("WebVTT  2 cues  105 bytes"), "{err}");
    assert_eq!(out, CLIPPED.as_bytes());
    let last = sample.windows(5).position(|s| s == b"Later").unwrap();
    sample[last] = 0xff;
    let (out, err, code) = pipe(&dir, &args, &sample);
    assert_ne!(code, Some(0));
    assert!(err.contains("UTF-8"), "{err}");
    assert_eq!(out, [] as [u8; 0]);
}

#[test]
fn a_fraction_below_one_nanosecond_cannot_be_saved_as_a_whole_millisecond() {
    let dir = folder(&[]);
    fs::write(dir.path().join("talk.mkv"), sample()).unwrap();
    let (out, err, code) = run_in(
        &dir,
        &[
            "extract",
            "talk.mkv",
            "out.srt",
            "--subtitles",
            "--from",
            "0.5000000001",
            "--plan",
            "--json",
        ],
    );
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("whole nanoseconds"), "{err}");
    assert_eq!(out, "");
    assert!(!dir.path().join("out.srt").exists());
}

#[test]
fn invalid_subtitle_options_do_not_read_the_pipe() {
    let dir = folder(&[]);
    for (args, message) in [
        (
            "out.vtt --subtitles --as srt",
            "--as is only for a new file that goes into a pipe. Any other has a name that says it",
        ),
        (
            "out.vtt --video",
            "subtitle files need --subtitles or one --track",
        ),
        (
            "out.srt --track 0 --track 1",
            "subtitle files need --subtitles or one --track",
        ),
        (
            "out.srt --subtitles --fragments 2",
            "subtitle files cannot have --fragments",
        ),
        (
            "- --as vtt --track 0 --from 0.0001",
            "subtitle times need whole milliseconds",
        ),
        (
            "out.mkv --track 0 --to 5",
            "extract takes --from and --to only for subtitles in .srt or .vtt. Use rmedia cut for a container",
        ),
    ] {
        let args: Vec<_> = ["extract", "-"]
            .into_iter()
            .chain(args.split(' '))
            .collect();
        rejected_before_reading(&dir, &args, &format!("error: {message}\n"), 2);
    }
}
