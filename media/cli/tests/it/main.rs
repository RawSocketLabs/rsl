//! Runs the program as a user would.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use media::media_ogg::{Event, Reader, Step, Writer};
use serde_json::{Value, json};
use tempfile::TempDir;

mod document;
mod replay;
mod rtp;
mod rtsp;
mod srt;
mod subtitle;

/// The program, in the folder with the clips of `media`.
fn rmedia(arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rmedia"));
    let clips = Path::new(env!("CARGO_MANIFEST_DIR")).join("../media/tests/clips");
    command.args(arguments).current_dir(clips);
    command
}

/// A stuck sender must not keep this test process alive indefinitely.
/// Both outputs here are short text summaries of one track.
fn with_watchdog(args: &[&str]) -> (String, String, Option<i32>) {
    let mut child = rmedia(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(15) {
            child.kill().ok();
            let output = child.wait_with_output().unwrap();
            panic!("sender timed out for {args:?}: {output:?}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
        output.status.code(),
    )
}

/// What it prints, and whether it exits with 0.
fn run(arguments: &[&str]) -> (String, String, Option<i32>) {
    let Output {
        status,
        stdout,
        stderr,
    } = rmedia(arguments).output().expect("it runs");
    let text = |bytes| String::from_utf8(bytes).expect("text");
    (text(stdout), text(stderr), status.code())
}

fn report(file: &str) -> Value {
    let (out, _, code) = run(&["inspect", "--json", file]);
    assert_eq!(code, Some(0), "{file}");
    serde_json::from_str(&out).expect("JSON")
}

/// A folder with copies of some clips, to make files in.
fn folder(clips: &[&str]) -> TempDir {
    let folder = tempfile::tempdir().expect("temporary folder");
    let from = rmedia(&[]).get_current_dir().expect("set").to_owned();
    for clip in clips {
        fs::copy(from.join(clip), folder.path().join(clip)).expect("copied");
    }
    folder
}

/// The same as [`run`], in a folder.
fn run_in(folder: &TempDir, arguments: &[&str]) -> (String, String, Option<i32>) {
    let output = rmedia(arguments).current_dir(folder.path()).output();
    let output = output.expect("it runs");
    let text = |bytes| String::from_utf8(bytes).expect("text");
    (
        text(output.stdout),
        text(output.stderr),
        output.status.code(),
    )
}

/// Its examples are what people copy.
#[test]
fn the_readme_shows_what_is_printed() {
    let clips = [
        "talk.mp4",
        "talk.frag.mp4",
        "talk.mkv",
        "talk.flac",
        "talk.webm",
        "av1.webm",
        "turn.mp4",
        "badge.webm",
        "talk.opus",
        "voices.mkv",
        "photo.jpg",
    ];
    let folder = folder(&clips);
    fs::write(folder.path().join("lecture.mkv"), subtitle::sample()).unwrap();
    let readme = include_str!("../../README.md");
    let examples = readme.split("```console\n$ rmedia ").skip(1);
    let mut count = 0;
    for example in examples {
        let (command, rest) = example.split_once('\n').expect("a command");
        let (expected, _) = rest.split_once("```").expect("an end");
        let arguments: Vec<_> = command.split(' ').collect();

        // Directory plans print paths joined on the host platform.
        let mut expected = expected.to_owned();
        for name in [
            "video/index.mpd",
            "show/index.mpd",
            "stream/media.mp4",
            "hls-ts/media.ts",
        ] {
            expected = expected.replace(name, &name.replace('/', std::path::MAIN_SEPARATOR_STR));
        }
        let expected = (expected, String::new(), Some(0));
        assert_eq!(run_in(&folder, &arguments), expected, "{command}");
        count += 1;
    }
    assert_eq!(count, 53);
}

#[test]
fn a_plan_is_not_carried_out() {
    let folder = folder(&["talk.mp4"]);
    let arguments = ["cut", "talk.mp4", "new.mp4", "--from", "1"];
    let new = folder.path().join("new.mp4");
    let planned = run_in(&folder, &[&arguments[..], &["--plan"]].concat());
    assert!(planned.0.starts_with("new.mp4  MP4  0:01.0"), "{planned:?}");
    assert!(!new.exists());
    assert_eq!(run_in(&folder, &arguments), planned);
    assert!(new.exists());

    let error = "rmedia: can't write new.mp4: it exists already\n";
    let expected = (String::new(), error.into(), Some(1));
    assert_eq!(run_in(&folder, &arguments), expected);
}

/// Runs it in `folder` with `input` piped in, and gives the bytes that come out as well.
fn pipe(folder: &TempDir, arguments: &[&str], input: &[u8]) -> (Vec<u8>, String, Option<i32>) {
    let mut command = rmedia(arguments);
    command.current_dir(folder.path());
    let pipes = command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = pipes.stderr(Stdio::piped()).spawn().expect("it runs");
    let mut into = child.stdin.take().expect("piped");
    let output = thread::scope(|scope| {
        // It may end before it has read everything.
        scope.spawn(move || into.write_all(input).ok());
        child.wait_with_output().expect("it ends")
    });
    let error = String::from_utf8(output.stderr).expect("text");
    (output.stdout, error, output.status.code())
}

#[test]
fn a_file_can_come_and_go_through_pipes() {
    let folder = folder(&["talk.mp4", "talk.mkv"]);
    let talk = fs::read(folder.path().join("talk.mkv")).expect("read");
    let new = |name| fs::read(folder.path().join(name)).expect("written");
    for (named, piped, name) in [
        (&["new.mp4"][..], &["-", "--as", "mp4"][..], "new.mp4"),
        (&["new.mkv"], &["-"], "new.mkv"),
        (
            &["live.mp4", "--fragments", "1"],
            &["-", "--as", "mp4", "--fragments", "1"],
            "live.mp4",
        ),
    ] {
        let start = ["remux", "talk.mkv"];
        let (plan, _, code) = run_in(&folder, &[&start[..], named].concat());
        assert_eq!(code, Some(0), "{name}");
        let (out, error, code) = pipe(&folder, &[&["remux", "-"], piped].concat(), &talk);
        assert_eq!(code, Some(0), "{error}");
        assert_eq!(out, new(name), "{name}");
        // The plan goes where it does not get into the file.
        let plan = plan.replace(name, "new file");
        assert_eq!(error, plan.replace("talk.mkv", "piped input"));

        let arguments = [&["remux", "-"], piped, &["--plan"]].concat();
        let (out, nothing, code) = pipe(&folder, &arguments, &talk);
        assert_eq!((out, code), (error.into_bytes(), Some(0)));
        assert_eq!(nothing, "");
    }
    let (out, _, code) = pipe(&folder, &["cut", "-", "clip.mp4", "--from", "1"], &talk);
    assert_eq!(code, Some(0));
    assert!(out.starts_with(b"clip.mp4  MP4  0:01.0"));
    assert!(folder.path().join("clip.mp4").exists());

    let (out, _, code) = pipe(&folder, &["inspect", "--json", "-"], &talk);
    let report: Value = serde_json::from_slice(&out).expect("JSON");
    assert_eq!((&report["path"], code), (&Value::Null, Some(0)));
    assert_eq!(report["size"], talk.len());
}

fn rejected_before_reading(folder: &TempDir, arguments: &[&str], expected: &str, exit: i32) {
    // Nothing ever comes through this pipe, and it does not end before the command does, unless that waits for it.
    let (reader, writer) = io::pipe().expect("a pipe");
    let (_ended, ends) = mpsc::channel::<()>();
    thread::spawn(move || {
        ends.recv_timeout(Duration::from_secs(20)).ok();
        drop(writer);
    });
    let mut command = rmedia(arguments);
    let command = command.current_dir(folder.path()).stdin(reader);
    let output = command.output().expect("it runs");
    let error = String::from_utf8(output.stderr).expect("text");
    assert_eq!((&error[..], output.status.code()), (expected, Some(exit)));
}

#[test]
fn conversion_rejects_a_bad_destination_before_reading() {
    let folder = folder(&[]);
    for (arguments, expected, exit) in [
        (
            &["convert", "-", "new.wav", "--bitrate", "64k"][..],
            "error: --bitrate needs .opus, .ogg or --as opus\n",
            2,
        ),
        (
            &["convert", "-", "-", "--as", "flac", "--bitrate", "64k"],
            "error: --bitrate needs .opus, .ogg or --as opus\n",
            2,
        ),
        (
            &["remux", "-", "-", "--as", "opus"],
            "error: use rmedia convert for WAV, FLAC or Ogg Opus output\n",
            2,
        ),
        (
            &["extract", "-", "new.ogg", "--audio"],
            "error: use rmedia convert for WAV, FLAC or Ogg Opus output\n",
            2,
        ),
        (
            &["convert", "-", "new.mkv"],
            "error: for sound, choose .wav, .flac, .opus or .ogg. For a silent .mp4 or .mkv file, add --video-only h264\n",
            2,
        ),
        (
            &["convert", "-", "-"],
            "error: for sound into a pipe, add --as wav, --as flac or --as opus\n",
            2,
        ),
    ] {
        rejected_before_reading(&folder, arguments, expected, exit);
    }
}

#[test]
fn invalid_video_options_fail_before_reading() {
    let folder = folder(&[]);
    for (arguments, expected, exit) in [
        (
            &[
                "convert", "-", "new.mkv", "--video", "h264", "--audio", "copy",
            ][..],
            "error: --video h264 --audio copy needs MP4 output\n",
            2,
        ),
        (
            &["convert", "-", "-", "--video", "h264", "--audio", "copy"],
            "error: for video with sound into a pipe, add --as mp4\n",
            2,
        ),
        (
            &[
                "convert",
                "-",
                "new.mp4",
                "--video-only",
                "h264",
                "--quantizer",
                "52",
            ],
            "error: H.264 needs --quantizer from 0 to 51\n",
            2,
        ),
        (
            &[
                "convert",
                "-",
                "new.webm",
                "--video-only",
                "av1",
                "--fragments",
                "1",
            ],
            "error: only an MP4 file can have --fragments\n",
            2,
        ),
        (
            &["convert", "-", "-", "--video-only", "av1"],
            "error: for AV1 into a pipe, add --as mp4, --as mkv or --as webm\n",
            2,
        ),
        (
            &[
                "convert", "-", "new.webm", "--video", "av1", "--audio", "copy",
            ],
            "error: --video av1 --audio copy needs MP4 output\n",
            2,
        ),
        (
            &["convert", "-", "new.wav", "--video-only", "av1"],
            "error: --video-only av1 needs MP4, Matroska or WebM output\n",
            2,
        ),
        (
            &["convert", "-", "new.webm", "--video-only", "h264"],
            "error: --video-only h264 needs MP4 or Matroska output\n",
            2,
        ),
        (
            &[
                "convert",
                "-",
                "new.mkv",
                "--video-only",
                "h264",
                "--fragments",
                "1",
            ],
            "error: only an MP4 file can have --fragments\n",
            2,
        ),
        (
            &["convert", "-", "-", "--video-only", "h264"],
            "error: for video into a pipe, add --as mp4 or --as mkv\n",
            2,
        ),
        (
            &["convert", "-", "new.webm"],
            "error: for a silent WebM file, add --video-only av1\n",
            2,
        ),
    ] {
        rejected_before_reading(&folder, arguments, expected, exit);
    }
}

/// It would be a pity to download a film for that.
#[test]
fn what_can_not_be_made_is_found_before_anything_is_read() {
    let folder = folder(&["talk.mp4"]);
    fs::write(folder.path().join("there.png"), "").expect("written");
    for (arguments, expected, exit) in [
        (
            &["remux", "-", "talk.mp4"][..],
            "rmedia: can't write talk.mp4: it exists already\n",
            1,
        ),
        (
            &["remux", "-", "new.mkv", "--fragments", "1"],
            "error: only an MP4 file can have --fragments\n",
            2,
        ),
        (
            &["remux", "-", "-", "--as", "webm", "--fragments", "1"],
            "error: only an MP4 file can have --fragments\n",
            2,
        ),
        (
            &["remux", "-", "new.mp4", "--as", "mp4"],
            "error: --as is only for a new file that goes into a pipe. Any other has a name that says it\n",
            2,
        ),
        (
            &["cut", "-", "new.mp4", "--from", "1:00", "--to", "60"],
            "error: --to has to be later than --from\n",
            2,
        ),
        (
            &["convert", "-", "new.wav", "--from", "1:00", "--to", "60"],
            "error: --to has to be later than --from\n",
            2,
        ),
        (
            &["cut", "-", "new.wav", "--from", "1:00"],
            "error: use rmedia convert for WAV, FLAC or Ogg Opus output\n",
            2,
        ),
        (
            &["remux", "-", "-", "--as", "wav"],
            "error: use rmedia convert for WAV, FLAC or Ogg Opus output\n",
            2,
        ),
        (
            &["thumbnail", "-", "talk.mp4"],
            "rmedia: can't write talk.mp4: its name has to end in .png, .jpg or .jpeg\n",
            1,
        ),
        (
            &["thumbnail", "-", "there.png"],
            "rmedia: can't write there.png: it exists already\n",
            1,
        ),
        (
            &["thumbnail", "-", "new.png", "--quality", "80"],
            "error: --quality is only for JPEG files. A PNG file keeps every pixel as it is\n",
            2,
        ),
        (
            &["thumbnail", "-", "-", "--quality", "80"],
            "error: --quality is only for JPEG files. A PNG file keeps every pixel as it is\n",
            2,
        ),
        (
            &["thumbnail", "-", "new.jpg", "--as", "png"],
            "error: --as is only for a new file that goes into a pipe. Any other has a name that says it\n",
            2,
        ),
    ] {
        rejected_before_reading(&folder, arguments, expected, exit);
    }
    let (_, error, code) = run_in(&folder, &["cut", "talk.mp4", "new.mp4"]);
    assert!(error.contains("--from <TIME>"), "{error}");
    assert_eq!(code, Some(2));
}

#[test]
fn a_quality_goes_from_1_to_100() {
    // There is no source, and that isn't what is wrong here.
    for quality in ["0", "101"] {
        let (_, error, code) = run(&["thumbnail", "none.mp4", "new.jpg", "--quality", quality]);
        assert!(error.contains("is not in 1..=100"), "{error}");
        assert_eq!(code, Some(2));
    }
}

/// `curl` that fails halfway ends its pipe as it does when all went well.
#[test]
fn half_a_file_from_a_pipe_is_kept_and_is_a_failure() {
    let folder = folder(&["talk.mkv"]);
    let talk = fs::read(folder.path().join("talk.mkv")).expect("read");
    let (out, error, code) = pipe(&folder, &["remux", "-", "new.mp4"], &talk[..9000]);
    let out = String::from_utf8(out).expect("text");
    assert!(out.contains("\ndamaged: "), "{out}");
    let expected =
        "rmedia: what was piped in is damaged or ended too early: the new file has the rest\n";
    assert_eq!((&error[..], code), (expected, Some(1)));
    assert_eq!(run_in(&folder, &["inspect", "new.mp4"]).2, Some(0));

    // The same from a file is what was asked for.
    fs::write(folder.path().join("half.mkv"), &talk[..9000]).expect("written");
    let same = run_in(&folder, &["remux", "half.mkv", "same.mp4"]);
    assert_eq!((&same.1[..], same.2), ("", Some(0)));

    // Nobody reads what is printed, and the file is damaged all the same.
    let half = File::open(folder.path().join("half.mkv")).expect("opened");
    let (reader, writer) = io::pipe().expect("a pipe");
    drop(reader);
    let mut command = rmedia(&["remux", "-", "other.mp4"]);
    let command = command.current_dir(folder.path()).stdin(half);
    let output = command.stdout(writer).output().expect("it runs");
    let error = String::from_utf8(output.stderr).expect("text");
    assert_eq!((&error[..], output.status.code()), (expected, Some(1)));
}

#[test]
fn video_conversion_plans_the_same_file_it_writes_and_pipes() {
    let folder = folder(&["talk.mp4"]);
    let input = fs::read(folder.path().join("talk.mp4")).expect("read");
    let options = [
        "--video-only",
        "h264",
        "--track",
        "0",
        "--quantizer",
        "19",
        "--key-interval",
        "3",
        "--from",
        "0.25",
        "--to",
        "0.5",
        "--fragments",
        "0",
    ];
    let named = [&["convert", "talk.mp4", "short.mp4"], &options[..]].concat();
    let prepared = run_in(&folder, &[&named[..], &["--plan"]].concat());
    assert_eq!(prepared.2, Some(0), "{prepared:?}");
    assert!(prepared.0.contains("encodes track 0"), "{prepared:?}");
    let path = folder.path().join("short.mp4");
    assert!(!path.exists());
    assert_eq!(run_in(&folder, &named), prepared);

    // Eight pictures in this range, with a new fragment at every third.
    let written = fs::read(&path).expect("written");
    assert_eq!(written.windows(4).filter(|&w| w == b"moof").count(), 3);
    let piped = [&["convert", "-", "-", "--as", "mp4"], &options[..]].concat();
    let (bytes, printed, code) = pipe(&folder, &piped, &input);
    assert_eq!(code, Some(0), "{printed}");
    assert_eq!(bytes, written);
    assert_eq!(
        printed,
        prepared
            .0
            .replace("short.mp4", "new file")
            .replace("talk.mp4", "piped input")
    );
    let report = report(path.to_str().expect("path"));
    assert_eq!(report["tracks"].as_array().expect("tracks").len(), 1);

    // Repeating the command cannot replace the destination.
    let (_, error, code) = run_in(&folder, &named);
    assert_eq!(code, Some(1));
    assert!(error.contains("exists already"));
    assert_eq!(fs::read(path).unwrap(), written);
}

#[test]
fn video_with_copied_audio_can_be_planned_selected_and_piped() {
    let folder = folder(&["voices.mkv"]);
    let input = fs::read(folder.path().join("voices.mkv")).unwrap();
    let options = [
        "--video",
        "h264",
        "--audio",
        "copy",
        "--track",
        "0",
        "--audio-track",
        "2",
        "--quantizer",
        "19",
        "--key-interval",
        "3",
        "--from",
        "0.20",
        "--to",
        "0.45",
    ];
    let named = [&["convert", "voices.mkv", "kept.mp4"], &options[..]].concat();
    let plan = run_in(&folder, &[&named[..], &["--plan"]].concat());
    assert_eq!(plan.2, Some(0), "{plan:?}");
    assert!(plan.0.contains("encodes track 0 and copies track 2"));
    assert!(plan.0.contains("from 0:00.050"));
    let path = folder.path().join("kept.mp4");
    assert!(!path.exists());
    assert_eq!(run_in(&folder, &named), plan);
    let piped = [&["convert", "-", "-", "--as", "mp4"], &options[..]].concat();
    let (bytes, printed, code) = pipe(&folder, &piped, &input);
    assert_eq!(code, Some(0), "{printed}");
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(
        printed,
        plan.0
            .replace("kept.mp4", "new file")
            .replace("voices.mkv", "piped input")
    );
    let report = report(path.to_str().unwrap());
    assert_eq!(report["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(report["tracks"][1]["setups"][0]["codec"], "FLAC");

    let all = [
        "convert",
        "voices.mkv",
        "all.mp4",
        "--video",
        "h264",
        "--audio",
        "copy",
        "--plan",
    ];
    let default = run_in(&folder, &all);
    assert_eq!(default.2, Some(0), "{default:?}");
    assert!(default.0.contains("copies tracks 1 and 2"));
    let both = [&all[..], &["--audio-track", "2", "--audio-track", "1"]].concat();
    assert_eq!(run_in(&folder, &both), default);
}

#[test]
fn encoder_limits_are_checked_before_the_destination() {
    let folder = folder(&["talk.mp4"]);
    for (option, value) in [("--quantizer", "52"), ("--key-interval", "1073741825")] {
        let (_, error, code) = run_in(
            &folder,
            &[
                "convert",
                "-",
                "talk.mp4",
                "--video-only",
                "h264",
                option,
                value,
            ],
        );
        assert_eq!(code, Some(2), "{error}");
        assert!(error.contains(option), "{error}");
    }
    let (_, error, code) = run_in(
        &folder,
        &[
            "convert",
            "talk.mp4",
            "max.webm",
            "--video-only",
            "av1",
            "--key-interval",
            "4294967295",
            "--to",
            "0.1",
            "--plan",
        ],
    );
    assert_eq!(code, Some(0), "{error}");
}

#[test]
fn av1_plans_pipes_and_named_outputs_agree() {
    let folder = folder(&["talk.mp4"]);
    let input = fs::read(folder.path().join("talk.mp4")).unwrap();
    for (name, kind, options) in [
        (
            "short.webm",
            "webm",
            &["--video-only", "av1", "--quantizer", "0"][..],
        ),
        (
            "short.mkv",
            "mkv",
            &["--video-only", "av1", "--quantizer", "255"],
        ),
        (
            "part.mp4",
            "mp4",
            &["--video-only", "av1", "--fragments", "0"],
        ),
        (
            "with.mp4",
            "mp4",
            &["--video", "av1", "--audio", "copy", "--audio-track", "1"],
        ),
    ] {
        let options = [
            options,
            &["--from", "0.25", "--to", "0.5", "--key-interval", "3"],
        ]
        .concat();
        let named = [&["convert", "talk.mp4", name], &options[..]].concat();
        let plan = run_in(&folder, &[&named[..], &["--plan"]].concat());
        assert_eq!(plan.2, Some(0), "{plan:?}");
        assert!(plan.0.contains("video  AV1"), "{plan:?}");
        let path = folder.path().join(name);
        assert!(!path.exists());
        assert_eq!(run_in(&folder, &named), plan);
        let piped = [&["convert", "-", "-", "--as", kind], &options[..]].concat();
        let (bytes, message, code) = pipe(&folder, &piped, &input);
        assert_eq!(code, Some(0), "{message}");
        assert_eq!(
            message,
            plan.0
                .replace(name, "new file")
                .replace("talk.mp4", "piped input")
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        let info = report(path.to_str().unwrap());
        let tracks = info["tracks"].as_array().unwrap();
        assert_eq!(tracks[0]["setups"][0]["codec"], "AV1");
        if name == "with.mp4" {
            assert_eq!(tracks.len(), 2);
            assert_eq!(tracks[1]["setups"][0]["codec"], "AAC");
        } else {
            assert_eq!(tracks.len(), 1);
        }
        if name == "part.mp4" {
            assert_eq!(bytes.windows(4).filter(|&w| w == b"moof").count(), 3);
        }
    }
}

#[test]
fn av1_missing_sound_advice_keeps_the_selected_encoder() {
    let folder = folder(&["turn.mp4"]);
    let (_, message, code) = run_in(
        &folder,
        &[
            "convert", "turn.mp4", "out.mp4", "--video", "av1", "--audio", "copy",
        ],
    );
    assert_eq!(code, Some(1));
    assert!(message.contains("--video-only av1"), "{message}");
    assert!(!folder.path().join("out.mp4").exists());
}

#[test]
fn video_and_audio_options_cannot_be_ignored() {
    let folder = folder(&["turn.mp4", "talk.mp4", "voices.mkv"]);
    rejected_before_reading(
        &folder,
        &[
            "convert",
            "-",
            "out.mp4",
            "--video-only",
            "h264",
            "--width",
            "1",
        ],
        "error: H.264 needs --width of at least 2 pixels\n",
        2,
    );
    for args in [
        &["--video", "h264"][..],
        &["--video-only", "av1", "--width", "0"],
        &["--video-only", "h264", "--bitrate", "96k"],
        &["--video", "h264", "--audio", "copy", "--bitrate", "96k"],
        &["--audio", "copy"],
        &["--video-only", "h264", "--audio", "copy"],
        &["--video-only", "h264", "--audio-track", "1"],
        &["--video", "h264", "--audio", "copy", "--fragments", "0"],
        &["--video", "h264", "--audio", "aac"],
        &["--fragments", "0", "--audio", "copy"],
        &["--fragments", "0", "--audio-track", "1"],
    ] {
        let command = [&["convert", "-", "out.mp4"], args].concat();
        let (_, error, code) = run_in(&folder, &command);
        assert_eq!(code, Some(2), "{args:?} {error}");
    }
    for (file, more, message) in [
        ("turn.mp4", &[][..], "--video-only h264"),
        (
            "voices.mkv",
            &["--to", "0.2"],
            "no sound in this range. Use --audio-track",
        ),
        ("talk.mp4", &["--audio-track", "0"], "track 0 is not audio"),
        ("talk.mp4", &["--track", "1"], "track 1 is not video"),
        ("talk.mp4", &["--audio-track", "9"], "no track 9"),
    ] {
        let command = [
            &[
                "convert", file, "out.mp4", "--video", "h264", "--audio", "copy",
            ],
            more,
        ]
        .concat();
        let (_, error, code) = run_in(&folder, &command);
        assert_ne!(code, Some(0));
        assert!(error.contains(message), "{more:?} {error}");
    }
    assert!(!folder.path().join("out.mp4").exists());
}

#[test]
fn video_options_need_a_video_track_and_a_supported_encoder() {
    let folder = folder(&["talk.mp4", "badge.webm", "talk.flac"]);
    for arguments in [
        &["talk.flac", "out.wav", "--width", "80"][..],
        &["talk.mp4", "out.wav", "--quantizer", "23"],
        &["talk.mp4", "out.wav", "--key-interval", "4"],
        &["talk.mp4", "out.wav", "--fragments", "0"],
        &["talk.mp4", "out.mp4", "--video-only", "hevc"],
        &[
            "talk.mp4",
            "out.mp4",
            "--video-only",
            "av1",
            "--quantizer",
            "256",
        ],
        &[
            "talk.mp4",
            "out.mp4",
            "--video-only",
            "h264",
            "--quantizer",
            "52",
        ],
        &[
            "talk.mp4",
            "out.mp4",
            "--video-only",
            "h264",
            "--key-interval",
            "0",
        ],
    ] {
        let (_, error, code) = run_in(&folder, &[&["convert"], arguments].concat());
        assert_eq!(code, Some(2), "{arguments:?}: {error}");
    }
    let convert = |name, track| {
        run_in(
            &folder,
            &[
                "convert",
                name,
                "out.mp4",
                "--video-only",
                "h264",
                "--track",
                track,
            ],
        )
    };
    let (_, error, code) = convert("talk.mp4", "1");
    assert_eq!(code, Some(1));
    assert!(error.contains("track 1 is not video"), "{error}");
    let (_, error, code) = convert("badge.webm", "0");
    assert_eq!(code, Some(1));
    assert!(error.contains("transparency"), "{error}");
    assert!(!folder.path().join("out.mp4").exists());
    assert!(!folder.path().join("out.wav").exists());
}

#[test]
fn sound_is_converted_from_and_into_pipes() {
    let folder = folder(&["talk.flac"]);
    let talk = fs::read(folder.path().join("talk.flac")).expect("read");
    let time = ["--from", "0.5", "--to", "1.5"];
    let named = [&["convert", "talk.flac", "part.wav"], &time[..]].concat();
    let (plan, _, code) = run_in(&folder, &named);
    assert_eq!(code, Some(0));
    let part = fs::read(folder.path().join("part.wav")).expect("written");
    // A second of 16000 samples, two bytes each, after the header.
    assert_eq!((&part[..4], part.len()), (&b"RIFF"[..], 44 + 32000));

    let piped = [&["convert", "-", "-", "--as", "wav"], &time[..]].concat();
    let (out, error, code) = pipe(&folder, &piped, &talk);
    assert_eq!((out, code), (part, Some(0)));
    let plan = plan.replace("part.wav", "new file");
    assert_eq!(error, plan.replace("talk.flac", "piped input"));
}

#[test]
fn ogg_opus_has_the_planned_size_and_can_be_piped_both_ways() {
    let folder = folder(&["talk.flac"]);
    let part = ["--from", "0.5", "--to", "1.5"];
    let named = [
        &["convert", "talk.flac", "voice.OpUs", "--bitrate", "48k"],
        &part[..],
    ]
    .concat();
    let planned = run_in(&folder, &[&named[..], &["--plan"]].concat());
    assert_eq!(planned.2, Some(0), "{planned:?}");
    assert!(
        planned
            .0
            .starts_with("voice.OpUs  Ogg Opus  0:01.000  6.3 kB  51 kb/s")
    );
    assert!(
        planned
            .0
            .contains("resampled track 0 from 16000 Hz to 48000 Hz")
    );
    let path = folder.path().join("voice.OpUs");
    assert!(!path.exists());
    assert_eq!(run_in(&folder, &named), planned);
    let file = fs::read(&path).expect("written");

    // Two headers, two pages with 51 packets of 120 bytes, one lace each.
    assert_eq!(file.len(), 97 + 2 * 27 + 51 * 121);
    let input = fs::read(folder.path().join("talk.flac")).expect("FLAC");
    let decoded = |data: &[u8]| {
        let (wav, said, code) = pipe(&folder, &["convert", "-", "-", "--as", "wav"], data);
        assert_eq!(code, Some(0), "{said}");
        assert_eq!(wav.len(), 44 + 2 * 48_000);
        wav
    };
    let expected = decoded(&file);
    for (kind, rate) in [("opus", "48000"), ("ogg", "48K")] {
        let arguments = [
            &["convert", "-", "-", "--as", kind, "--bitrate", rate],
            &part[..],
        ]
        .concat();
        let (out, said, code) = pipe(&folder, &arguments, &input);
        assert_eq!(code, Some(0), "{said}");
        assert_eq!(
            said,
            planned
                .0
                .replace("voice.OpUs", "new file")
                .replace("talk.flac", "piped input")
        );
        assert!(out.starts_with(b"OggS"));
        assert_eq!(out.len(), file.len());

        // A fresh serial changes the checksums on every page.
        assert!(decoded(&out) == expected, "different decoded samples");
    }
    let (out, error, code) = run_in(&folder, &named);
    assert_eq!((out.as_str(), code), ("", Some(1)));
    assert!(error.contains("exists already"));
    assert!(fs::read(path).expect("kept") == file);
}

#[test]
fn opus_bitrate_checks_the_selected_channel_count() {
    use media::media_wav::{Format, Layout};
    let folder = folder(&[]);
    let format = Format {
        rate: 44_100,
        channels: 2,
        bits: 16,
        speakers: Some(3),
    };
    let layout = Layout::new(format, 4_410).expect("stereo");
    let mut data = layout.start();
    layout.put_silence(4_410, &mut data).expect("silence");
    data.extend_from_slice(layout.end());
    let args = ["convert", "-", "new.ogg", "--bitrate", "24k"];
    let (out, error, code) = pipe(&folder, &args, &data);
    assert_eq!((out, code), (Vec::<u8>::new(), Some(1)));
    assert!(
        error.contains("stereo Opus needs --bitrate 48k or higher"),
        "{error}"
    );
    let path = folder.path().join("new.ogg");
    assert!(!path.exists());
    let (out, error, code) = pipe(&folder, &args[..3], &data);
    assert_eq!(code, Some(0), "{error}");
    assert!(out.starts_with(b"new.ogg  Ogg Opus  0:00.100"));
    assert_eq!(fs::metadata(path).expect("stereo").len(), 97 + 27 + 6 * 322);
}

#[test]
fn opus_bitrate_cannot_disable_video_requirements() {
    let folder = folder(&[]);
    for extra in [
        ["--audio", "copy"],
        ["--audio-track", "0"],
        ["--fragments", "1"],
        ["--quantizer", "25"],
        ["--key-interval", "30"],
        ["--width", "80"],
        ["--video", "h264"],
        ["--video-only", "h264"],
    ] {
        let command = [
            &[
                "convert",
                "-",
                "-",
                "--as",
                "opus",
                "--bitrate",
                "96k",
                "--plan",
            ][..],
            &extra,
        ]
        .concat();
        let (out, error, code) = run_in(&folder, &command);
        assert_eq!(code, Some(2), "{extra:?} {error}");
        assert_eq!(out, "");
        assert!(error.contains("--bitrate"), "{error}");
    }
}

#[test]
fn pipe_help_lists_only_the_formats_of_the_command() {
    for name in ["cut", "remux", "extract"] {
        let (help, _, code) = run(&[name, "--help"]);
        assert_eq!(code, Some(0));
        assert!(help.contains("mp4, mov, mkv or webm"));
        assert_eq!(help.contains("--as ts"), name != "cut", "{help}");
        assert!(!help.contains("opus"), "{help}");
    }
    let (help, _, code) = run(&["convert", "--help"]);
    assert_eq!(code, Some(0));
    assert!(help.contains("wav, flac or opus"));
    assert!(help.contains("video (mp4, mkv or webm)"));
}

#[test]
fn opus_bitrate_requires_whole_packet_bytes() {
    let folder = folder(&[]);
    for rate in ["0", "23k", "64001", "511k", "96kbps", "123456789k"] {
        let (_, error, code) = run_in(&folder, &["convert", "-", "new.ogg", "--bitrate", rate]);
        assert_eq!(code, Some(2), "{rate} {error}");
        assert!(error.contains("--bitrate"), "{error}");
    }
}

#[test]
fn vorbis_converts_to_wav_and_flac() {
    let folder = folder(&["noise.vorbis.ogg"]);
    for arguments in [
        ["convert", "noise.vorbis.ogg", "noise.wav"],
        ["convert", "noise.vorbis.ogg", "noise.flac"],
        ["convert", "noise.flac", "roundtrip.wav"],
    ] {
        let (_, error, code) = run_in(&folder, &arguments);
        assert_eq!(code, Some(0), "{arguments:?}: {error}");
    }
    let read = |name| fs::read(folder.path().join(name)).expect("written");
    let wav = read("noise.wav");
    let data = wav.windows(4).position(|chunk| chunk == b"data").unwrap() + 8;
    assert_eq!(wav.len() - data, 9_261 * 4);
    assert_eq!(wav, read("roundtrip.wav"));
    let expected = [
        2227_i16, 1723, -2142, -668, -5287, -3009, -637, -1597, 4461, 639, 4752, 1596,
    ];
    for (bytes, reference) in wav[data + 5000..].as_chunks::<2>().0.iter().zip(expected) {
        let sample = i16::from_le_bytes(*bytes);
        assert!(sample.abs_diff(reference) <= 1, "{sample} vs {reference}");
    }
    let (_, error, code) = run_in(
        &folder,
        &[
            "convert",
            "noise.vorbis.ogg",
            "cut.wav",
            "--from",
            "0.05",
            "--to",
            "0.15",
        ],
    );
    assert_eq!(code, Some(0), "{error}");
    let cut = read("cut.wav");
    assert_eq!(&cut[data..], &wav[data + 2205 * 4..data + 6615 * 4]);

    // Move the audio granules back by 137 frames and shorten the EOS page
    // by another 173. The packets, and thus the decoded samples, stay the same.
    let (leading, trailing) = (137_u16, 173_u16);
    let source = read("noise.vorbis.ogg");
    let mut reader = Reader::new(source.len() as u64);
    let mut writer = Writer::new(1);
    let mut trimmed = Vec::new();
    while let Step::Event(event) = reader.read(0, &source).unwrap() {
        let Event::Page(page) = event else {
            continue;
        };
        let packets = page.packets.iter().map(|packet| {
            let mut ranges = packet.ranges();
            let (Some(range), None) = (ranges.next(), ranges.next()) else {
                panic!("expected complete packets on each fixture page");
            };
            &source[usize::try_from(range.start).unwrap()..usize::try_from(range.end).unwrap()]
        });
        let position = page.position.unwrap();
        if page.is_last {
            writer
                .finish(
                    packets,
                    position - u64::from(leading) - u64::from(trailing),
                    &mut trimmed,
                )
                .unwrap();
        } else {
            writer
                .write(
                    packets,
                    position.saturating_sub(leading.into()),
                    &mut trimmed,
                )
                .unwrap();
        }
    }
    fs::write(folder.path().join("trimmed.ogg"), trimmed).unwrap();
    let (_, error, code) = run_in(&folder, &["convert", "trimmed.ogg", "trimmed.wav"]);
    assert_eq!(code, Some(0), "{error}");
    let trimmed = read("trimmed.wav");
    assert_eq!(trimmed.len() - data, 8_951 * 4);
    assert_eq!(
        &trimmed[data..],
        &wav[data + usize::from(leading) * 4..wav.len() - usize::from(trailing) * 4],
        "PCM must align after the initial and EOS trims"
    );
}

#[test]
fn sound_is_converted_to_flac() {
    let folder = folder(&["talk.flac"]);
    let read = |name: &str| fs::read(folder.path().join(name)).expect("written");
    for arguments in [
        ["convert", "talk.flac", "talk.wav"],
        ["convert", "talk.wav", "new.flac"],
        ["convert", "new.flac", "again.wav"],
    ] {
        let (_, error, code) = run_in(&folder, &arguments);
        assert_eq!((&error[..], code), ("", Some(0)), "{arguments:?}");
    }
    assert_eq!(read("again.wav"), read("talk.wav"));
    let new = read("new.flac");
    // The checksum that ffmpeg put into the clip is of the same samples.
    assert_eq!(new[26..42], read("talk.flac")[26..42]);

    let piped = ["convert", "-", "-", "--as", "flac"];
    let (out, error, code) = pipe(&folder, &piped, &read("talk.wav"));
    assert_eq!(code, Some(0), "{error}");
    assert!(error.starts_with("new file  FLAC  0:02.000\n"), "{error}");
    // The frame sizes and the checksum would have to be put there once all has gone.
    assert_eq!((&out[12..18], &out[26..42]), (&[0; 6][..], &[0; 16][..]));
    assert_eq!((&out[18..26], &out[42..]), (&new[18..26], &new[42..]));

    // Nor is a file replaced by one that is made of it.
    let (_, error, code) = run_in(&folder, &["convert", "new.flac", "new.flac"]);
    let expected = "rmedia: can't write new.flac: it exists already\n";
    assert_eq!((&error[..], code), (expected, Some(1)));
    assert_eq!(read("new.flac"), new);
}

#[test]
fn one_track_of_sound_is_converted() {
    let folder = folder(&["voices.mkv", "talk.mp4", "tone.pcm.mp4"]);
    let voices = |options: &[&str]| {
        run_in(
            &folder,
            &[&["convert", "voices.mkv", "new.wav"], options].concat(),
        )
    };
    for (options, reason) in [
        (
            &[][..],
            "it has several tracks of sound, of which the new file can only have one: 1, 2. Choose one with --track",
        ),
        (
            &["--track", "0"],
            "there is no sound in what was asked for. rmedia inspect lists the tracks",
        ),
        (&["--track", "3"], "it has no track 3"),
    ] {
        let expected = format!("rmedia: can't convert voices.mkv: {reason}\n");
        assert_eq!(voices(options), (String::new(), expected, Some(1)));
    }
    let (_, error, code) = voices(&["--track", "1"]);
    assert_eq!((&error[..], code), ("", Some(0)));

    // If there is only one, nobody has to ask for it.
    let (_, error, code) = run_in(&folder, &["convert", "tone.pcm.mp4", "tone.wav"]);
    assert_eq!((&error[..], code), ("", Some(0)));
    // After a header with more to say, 480 samples of three bytes.
    let tone = fs::read(folder.path().join("tone.wav")).expect("written");
    assert_eq!(tone.len(), 68 + 480 * 3);

    let (_, error, code) = run_in(&folder, &["convert", "talk.mp4", "talk.wav"]);
    let expected = "rmedia: can't convert talk.mp4: track 1 can't be stored in the new file: AAC (mp4a) can't be decoded yet\n";
    assert_eq!((&error[..], code), (expected, Some(1)));
}

/// How loud it got and what the decoder made up is worth a line, but nothing of the source is missing.
#[test]
fn opus_is_converted() {
    let folder = folder(&["talk.webm"]);
    let path = folder.path().join("talk.webm");
    let read = |name: &str| fs::read(folder.path().join(name)).expect("written");
    let (_, error, code) = run_in(&folder, &["convert", "talk.webm", "talk.wav"]);
    assert_eq!((&error[..], code), ("", Some(0)));
    // Two seconds at 48 kHz, two bytes each, after the header.
    assert_eq!(read("talk.wav").len(), 44 + 2 * 96_000);

    // The header of the sound: its version, one channel, 312 samples to drop, the rate it had, and how much louder to
    // make it.
    let mut talk = fs::read(&path).expect("read");
    let head = [&b"OpusHead\x01\x01\x38\x01"[..], &48_000_u32.to_le_bytes()].concat();
    let at = talk.windows(head.len()).position(|part| part == head);
    let gain = at.expect("it is there") + head.len();
    talk[gain..gain + 2].copy_from_slice(&(256_i16 * 40).to_le_bytes());
    fs::write(&path, talk).expect("written");
    let (out, error, code) = run_in(&folder, &["convert", "talk.webm", "loud.wav"]);
    assert!(out.contains("\ntoo loud: "), "{out}");
    assert_eq!((&error[..], code), ("", Some(0)));
}

/// Which picture it is, and how large, is said as in [`the_readme_shows_what_is_printed`].
#[test]
fn a_picture_is_chosen() {
    let folder = folder(&["talk.mp4", "talk.flac", "x264.mp4"]);
    let line = |arguments: &[&str], line: usize| {
        let arguments = [&["thumbnail", "talk.mp4", "new.png", "--plan"], arguments].concat();
        let (out, error, code) = run_in(&folder, &arguments);
        assert_eq!((&error[..], code), ("", Some(0)), "{arguments:?}");
        out.lines().nth(line).expect("a line").to_owned()
    };
    // It is there at that very time.
    assert_eq!(line(&["--at", "0.501"], 1), "shows talk.mp4 at 0:00.501");
    // The one that is on, or the last that depends on no other.
    assert_eq!(line(&["--at", "1.2"], 1), "shows talk.mp4 at 0:01.168");
    let key = "shows talk.mp4 at 0:01.001, the last keyframe before 0:01.200";
    assert_eq!(line(&["--at", "1.2", "--keyframe"], 1), key);
    assert!(line(&["--height", "45"], 0).contains("  80x45  "));
    let both = line(&["--width", "80", "--height", "18"], 0);
    assert!(both.contains("  32x18  "), "{both}");
    assert!(!folder.path().join("new.png").exists());

    // What can be done about it is an option of the program.
    let mut two = fs::read(folder.path().join("talk.mp4")).expect("read");
    let sound = two.windows(4).position(|kind| kind == b"soun");
    two[sound.expect("sound")..][..4].copy_from_slice(b"vide");
    fs::write(folder.path().join("two.mp4"), two).expect("written");
    let (_, error, code) = run_in(
        &folder,
        &["convert", "two.mp4", "new.mp4", "--video-only", "h264"],
    );
    assert_eq!(code, Some(1));
    assert!(
        error.contains("choose one video track with --track from 0, 1"),
        "{error}"
    );
    for (arguments, expected) in [
        (
            &["two.mp4", "new.png"][..],
            "it has several video tracks, and the picture can only be of one: 0, 1. Choose one with --track",
        ),
        (
            &["talk.flac", "new.png"],
            "it has no video track. rmedia inspect lists the tracks",
        ),
        (
            &["talk.mp4", "new.png", "--track", "1"],
            "no picture can be made of track 1: it has no pictures. rmedia inspect lists the tracks",
        ),
        (
            &["talk.mp4", "new.png", "--track", "2"],
            "it has no track 2. rmedia inspect lists the tracks",
        ),
        (
            &["two.mp4", "new.png", "--track", "1"],
            "no picture can be made of track 1: mp4a can't be decoded yet",
        ),
    ] {
        let arguments = [&["thumbnail"], arguments].concat();
        let (out, error, code) = run_in(&folder, &arguments);
        assert_eq!((&out[..], code), ("", Some(1)));
        assert!(error.ends_with(&format!(": {expected}\n")), "{error}");
    }
    let (out, _, code) = run_in(
        &folder,
        &["thumbnail", "two.mp4", "new.png", "--track", "0"],
    );
    assert_eq!(code, Some(0), "{out}");
    let (.., code) = run_in(&folder, &["thumbnail", "talk.mp4", "-", "--keyframe"]);
    assert_eq!(code, Some(2));

    // Its encoder leaves a stray bit after the picture, which is no damage.
    let arguments = ["thumbnail", "x264.mp4", "x264.png"];
    let (out, error, code) = run_in(&folder, &arguments);
    assert_eq!((&error[..], code), ("", Some(0)));
    let notes: Vec<_> = out.lines().skip(1).collect();
    assert_eq!(notes.len(), 2, "{out}");
    assert_eq!(notes[0], "shows x264.mp4 at 0:00.000");
    assert!(notes[1].starts_with("colors assumed: "), "{out}");
}

#[test]
fn an_image_is_made_smaller() {
    let folder = folder(&["photo.jpg"]);
    let photo = fs::read(folder.path().join("photo.jpg")).expect("read");
    let make = |name: &str, more: &[&str]| {
        run_in(&folder, &[&["thumbnail", name, "new.png"], more].concat())
    };

    // What there is to choose of a video is said not to be there.
    let start = "rmedia: can't take a picture from photo.jpg: it";
    for (arguments, expected) in [
        (
            &["--at", "1"][..],
            " is an image, so there is no time to choose. Leave out --at\n",
        ),
        (
            &["--at", "1", "--keyframe"],
            " is an image, so there is no time to choose. Leave out --at and --keyframe\n",
        ),
        (
            &["--track", "0"],
            " has no track 0. It is an image: leave out --track\n",
        ),
    ] {
        let expected = (String::new(), format!("{start}{expected}"), Some(1));
        assert_eq!(make("photo.jpg", arguments), expected);
    }

    // The end of its last scan is missing, so the file that is made is not right.
    let half = &photo[..photo.len() * 3 / 4];
    fs::write(folder.path().join("half.jpg"), half).expect("written");
    let (out, error, code) = make("half.jpg", &["--plan"]);
    assert_eq!((&error[..], code), ("", Some(0)));
    assert!(out.contains("\ndamaged picture: "), "{out}");
    let (.., error, code) = make("half.jpg", &[]);
    assert_eq!(error, "rmedia: the image is damaged in the source\n");
    assert_eq!(code, Some(1));
    let kept = fs::read(folder.path().join("new.png")).expect("kept");

    let arguments = ["thumbnail", "-", "-", "--width", "60"];
    let (piped, said, code) = pipe(&folder, &arguments, &photo);
    assert_eq!(code, Some(0), "{said}");
    assert!(said.starts_with("new file  PNG  60x80  "), "{said}");
    assert!(said.ends_with("\nshows piped input\n"), "{said}");
    assert!(piped.starts_with(&kept[..8]));
}

/// Whoever tries another command for an image is told which one it is.
#[test]
fn only_one_command_makes_images() {
    let folder = folder(&["photo.jpg", "talk.mp4"]);
    for command in ["cut", "remux", "extract", "convert"] {
        let name = if command == "convert" {
            "new.wav"
        } else {
            "new.mkv"
        };
        for (from, to, expected) in [
            (
                "photo.jpg",
                name,
                "the source is an image: rmedia thumbnail makes PNG and JPEG files of it",
            ),
            (
                "talk.mp4",
                "new.JPG",
                ".wav, .flac, .opus or .ogg. rmedia thumbnail makes PNG and JPEG files",
            ),
        ] {
            let more: &[&str] = match command {
                "cut" => &["--to", "1"],
                "extract" => &["--audio"],
                _ => &[],
            };
            let arguments = [&[command, from, to], more].concat();
            let (out, error, code) = run_in(&folder, &arguments);
            assert_eq!((&out[..], code), ("", Some(1)), "{command}: {error}");
            assert!(error.ends_with(&format!("{expected}\n")), "{error}");
        }
    }
}

#[test]
fn a_picture_goes_through_pipes() {
    let folder = folder(&["talk.mp4"]);
    let (said, ..) = run_in(&folder, &["thumbnail", "talk.mp4", "new.png"]);
    let talk = fs::read(folder.path().join("talk.mp4")).expect("read");
    let (out, error, code) = pipe(&folder, &["thumbnail", "-", "-"], &talk);
    assert_eq!(code, Some(0), "{error}");
    assert_eq!(out, fs::read(folder.path().join("new.png")).expect("made"));
    let expected = said.replace("new.png", "new file");
    assert_eq!(error, expected.replace("talk.mp4", "piped input"));

    let read = |name: &str| fs::read(folder.path().join(name)).expect("made");
    for (named, piped) in [
        (&["new.jpg"][..], &["-", "--as", "jpeg"][..]),
        (
            &["small.JPEG", "--quality", "30"],
            &["-", "--as", "jpg", "--quality", "30"],
        ),
    ] {
        let arguments = [&["thumbnail", "talk.mp4"], named].concat();
        let (said, error, code) = run_in(&folder, &arguments);
        assert_eq!((&error[..], code), ("", Some(0)));
        assert!(said.contains("  JPEG  160x90  "), "{said}");
        let (out, error, code) = pipe(&folder, &[&["thumbnail", "-"], piped].concat(), &talk);
        assert_eq!(code, Some(0), "{error}");
        assert!(out.starts_with(b"\xFF\xD8") && out == read(named[0]));
    }
    assert!(read("small.JPEG").len() < read("new.jpg").len());
}

#[test]
fn declared_alpha_is_a_property_of_the_video_setup() {
    let mode = |name, index: usize| {
        let json = report(name);
        json["tracks"][index]["setups"][0]
            .get("alpha_mode")
            .unwrap()
            .clone()
    };
    assert_eq!(mode("badge.webm", 0), json!(1));
    assert_eq!(mode("talk.webm", 0), json!(0));
    assert_eq!(mode("talk.webm", 1), Value::Null);
    assert_eq!(mode("talk.mp4", 0), Value::Null);
}

#[test]
fn transparent_video_through_pipes() {
    let folder = folder(&["badge.webm"]);
    let clip = fs::read(folder.path().join("badge.webm")).unwrap();
    let arguments = ["thumbnail", "-", "-", "--at", "0.6", "--width", "32"];
    let (png, said, code) = pipe(&folder, &arguments, &clip);
    assert_eq!(code, Some(0), "{said}");
    assert!(!said.contains("on white"));
    let (report, _, code) = pipe(&folder, &["inspect", "--json", "-"], &png);
    assert_eq!(code, Some(0));
    let report: Value = serde_json::from_slice(&report).unwrap();
    assert_eq!(report["images"][0]["transparency"], true);
    let jpeg = [&arguments[..], &["--as", "jpeg"]].concat();
    let (out, said, code) = pipe(&folder, &jpeg, &clip);
    assert_eq!(code, Some(0), "{said}");
    assert!(out.starts_with(b"\xFF\xD8") && said.contains("on white"));

    let args = ["remux", "badge.webm", "badge.mp4", "--plan"];
    let (out, _, code) = run_in(&folder, &args);
    assert_eq!(code, Some(0));
    assert!(out.contains("not copied: AlphaMode"), "{out}");
    assert!(out.contains("BlockAdditions (10 times)"), "{out}");
}

/// The new file is there, but it is not what was asked for.
#[test]
fn a_picture_that_is_not_right_is_a_failure() {
    let folder = folder(&["talk.mp4"]);
    let path = |name: &str| folder.path().join(name);
    let mut broken = fs::read(path("talk.mp4")).expect("read");
    // Within the first picture.
    broken[548..558].fill(0xFF);
    fs::write(path("broken.mp4"), broken).expect("written");
    // With its index at the start, it can be opened without its end.
    assert_eq!(
        run_in(&folder, &["remux", "talk.mp4", "whole.mp4"]).2,
        Some(0)
    );
    let whole = fs::read(path("whole.mp4")).expect("made");
    fs::write(path("half.mp4"), &whole[..whole.len() / 2]).expect("written");

    for (name, note, expected) in [
        (
            "broken.mp4",
            "\ndamaged picture: ",
            "the picture is damaged in the source, or one that it depends on",
        ),
        (
            "half.mp4",
            "\nmissing picture: ",
            "the picture for that time is missing in the source: the new file has another",
        ),
    ] {
        let time = if name == "half.mp4" { "1.9" } else { "0" };
        let arguments = ["thumbnail", name, "new.png", "--at", time, "--keyframe"];
        let (out, error, code) = run_in(&folder, &[&arguments[..], &["--plan"]].concat());
        assert!(out.contains(note), "{out}");
        assert_eq!((&error[..], code), ("", Some(0)), "{name}");
        let (_, error, code) = run_in(&folder, &arguments);
        assert_eq!((error, code), (format!("rmedia: {expected}\n"), Some(1)));
        fs::remove_file(path("new.png")).expect("made");
    }
    let arguments = ["thumbnail", "half.mp4", "new.png", "--at", "1.9"];
    let (_, error, _) = run_in(&folder, &arguments);
    let advice = " is missing. Take the last keyframe before it with --keyframe\n";
    assert!(error.ends_with(advice), "{error}");
    // What is damaged is not the picture.
    let (out, error, code) = run_in(&folder, &["thumbnail", "half.mp4", "new.png"]);
    assert!(out.contains("\ndamaged: "), "{out}");
    assert_eq!((&error[..], code), ("", Some(0)));
}

/// A stream that just stops may have been cut off by whoever recorded it, but one that is damaged or has another
/// behind it has more to it than the new file.
#[test]
fn an_ogg_file_is_converted() {
    let folder = folder(&["talk.opus"]);
    let path = folder.path().join("talk.opus");
    let whole = fs::read(&path).expect("read");
    let second = whole.len();
    let last = whole.windows(4).rposition(|start| start == b"OggS");
    let last = last.expect("a page");
    let mut damaged = whole.clone();
    *damaged.last_mut().expect("a byte") ^= 1;
    let cases = [
        (whole.clone(), None, Some(0)),
        (whole[..last].to_vec(), Some("no end: track 0"), Some(0)),
        (damaged, Some("damaged: "), Some(1)),
        (
            [&whole[..], &whole].concat(),
            Some(&*format!(
                "left out: another file in this one, which starts at byte {second}"
            )),
            Some(1),
        ),
    ];
    for (place, (bytes, line, expected)) in cases.into_iter().enumerate() {
        fs::write(&path, bytes).expect("written");
        let new = format!("{place}.wav");
        let (out, error, code) = run_in(&folder, &["convert", "talk.opus", &new]);
        assert_eq!(
            (error.is_empty(), code),
            (code == Some(0), expected),
            "{out}"
        );
        let is_said = |line: &str| out.lines().any(|other| other.starts_with(line));
        assert!(line.is_none_or(is_said), "{line:?}: {out}");
        assert!(folder.path().join(new).exists());
    }

    let (_, error, code) = run_in(&folder, &["remux", "talk.opus", "talk.mkv"]);
    let expected =
        "rmedia: can't copy from talk.opus: from Ogg, use audio conversion to make a new file\n";
    assert_eq!((&error[..], code), (expected, Some(1)));
}

/// What is left out would be gone with the source.
#[test]
fn sound_that_plays_over_other_sound_is_a_failure() {
    let folder = folder(&["voices.mkv"]);
    let path = folder.path().join("voices.mkv");
    let mut voices = fs::read(&path).expect("read");
    // The blocks of the third track: its number, a time, that it is a keyframe, and the start of a FLAC frame.
    let blocks = voices.windows(6).enumerate();
    let mut blocks = blocks.filter(|(_, start)| matches!(start, [0x83, _, _, 0x80, 0xFF, 0xF8]));
    let (at, _) = blocks.nth(1).expect("there are some");
    let time = i16::from_be_bytes([voices[at + 1], voices[at + 2]]);
    voices[at + 1..at + 3].copy_from_slice(&(time - 40).to_be_bytes());
    fs::write(&path, voices).expect("written");
    let (out, error, code) = run_in(
        &folder,
        &["convert", "voices.mkv", "new.wav", "--track", "2"],
    );
    assert!(
        out.contains("\noverlaps: 1 in track 2 of up to 0:00.040,"),
        "{out}"
    );
    let expected = "rmedia: the source has sound that plays at the same time: the new file has only the first of it\n";
    assert_eq!((&error[..], code), (expected, Some(1)));
    assert!(folder.path().join("new.wav").exists());
}

/// Someone may delete the source next.
#[test]
fn sound_that_is_not_all_there_is_kept_and_is_a_failure() {
    let folder = folder(&["talk.flac"]);
    let talk = fs::read(folder.path().join("talk.flac")).expect("read");
    let changed = |at: usize| {
        let mut bytes = talk.clone();
        bytes[at] ^= 1;
        bytes
    };
    let incomplete = "rmedia: the source is damaged or incomplete: the new file has the rest\n";
    let other = "rmedia: the source has a checksum of other sound than it holds: the new file has what it holds\n";
    let another =
        "rmedia: the source has another file after its end: the new file has only the first\n";
    let trailing = [&talk[..], b"more"].concat();
    // Its frames start at 8256, 8621, 9020 and so on, up to 12100 and 12499.
    let without = |from: usize, to: usize| [&talk[..from], &talk[to..]].concat();
    let cut_short = talk[..9020].to_vec();
    let none: &[&str] = &[];
    let cases = [
        (
            "missing",
            without(12100, 12499),
            none,
            "silence",
            incomplete,
            1,
        ),
        (
            "start",
            without(8256, 8621),
            none,
            "starts late",
            incomplete,
            1,
        ),
        ("end", cut_short, none, "cut short", incomplete, 1),
        // Before the time that is asked for.
        (
            "frame",
            changed(12000),
            &["--from", "1"],
            "damaged",
            incomplete,
            1,
        ),
        ("two", talk.repeat(2), none, "left out", another, 1),
        // The last sixteen of the 42 bytes that a file starts with.
        ("checksum", changed(41), none, "other sound", other, 1),
        ("trailing", trailing, none, "left out", "", 0),
    ];
    for (name, source, time, only, expected, exit) in cases {
        let (from, to) = (format!("{name}.flac"), format!("{name}.wav"));
        let new = folder.path().join(&to);
        fs::write(folder.path().join(&from), &source).expect("written");
        let named = [&["convert", &from[..], &to], time].concat();
        // Only to say what is wrong is what was asked for.
        let (plan, error, code) = run_in(&folder, &[&named[..], &["--plan"]].concat());
        assert_eq!((&error[..], code), ("", Some(0)), "{name}");
        let caveats = plan.lines().skip(3).filter_map(|line| line.split_once(':'));
        let caveats: Vec<_> = caveats.map(|(caveat, _)| caveat).collect();
        assert_eq!(caveats, [only, "not copied"], "{plan}");
        assert!(!new.exists(), "{name}");

        let (out, error, code) = run_in(&folder, &named);
        assert_eq!((&out, &error[..], code), (&plan, expected, Some(exit)));

        let piped = [&["convert", "-", "-", "--as", "wav"], time].concat();
        let (out, error, code) = pipe(&folder, &piped, &source);
        assert_eq!(out, fs::read(&new).expect("written"), "{name}");
        let plan = plan.replace(&to, "new file").replace(&from, "piped input");
        assert_eq!((error, code), (plan + expected, Some(exit)));
    }
}

/// `>` empties a file before `rmedia` can do anything about it, but `>>` does not.
#[cfg(unix)]
#[test]
fn a_file_is_not_written_into_itself() {
    let folder = folder(&["talk.mp4"]);
    let path = folder.path().join("talk.mp4");
    let before = fs::read(&path).expect("read");
    for source in ["talk.mp4", "-"] {
        for arguments in [
            &["remux", source, "-"][..],
            &["inspect", source, "--json"],
            &[
                "convert",
                source,
                "-",
                "--video-only",
                "h264",
                "--as",
                "mp4",
                "--plan",
            ],
            &[
                "convert",
                source,
                "new.mp4",
                "--video-only",
                "h264",
                "--plan",
            ],
            &["convert", source, "new.mp4", "--video-only", "h264"],
        ] {
            let mut command = rmedia(arguments);
            let command = command.current_dir(folder.path());
            let command = command.stdin(File::open(&path).expect("opened"));
            let end = File::options().append(true).open(&path).expect("opened");
            let output = command.stdout(end).output().expect("it runs");
            let error = String::from_utf8(output.stderr).expect("text");
            assert_eq!(output.status.code(), Some(1), "{arguments:?}");
            assert_eq!(fs::read(&path).expect("read"), before, "{arguments:?}");
            assert!(!folder.path().join("new.mp4").exists());
            assert_eq!(
                error,
                "rmedia: standard output would be written into the source file\n"
            );
        }
    }
}

/// Output that takes nothing must not look like success.
#[cfg(unix)]
#[test]
fn a_new_file_that_can_not_be_written_is_a_failure() {
    let folder = folder(&["talk.mp4", "talk.mkv"]);
    let mut command = rmedia(&["remux", "talk.mp4", "-"]);
    let only_read = File::open(folder.path().join("talk.mkv")).expect("opened");
    let output = command.stdout(only_read).output().expect("it runs");
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).expect("text");
    assert!(
        error.starts_with("rmedia: can't write new file: "),
        "{error}"
    );
}

/// As with `rmedia remux talk.mp4 - | head -c 0`.
#[test]
fn half_a_file_into_a_pipe_is_a_silent_failure() {
    let (reader, writer) = io::pipe().expect("a pipe");
    drop(reader);
    let mut command = rmedia(&["remux", "talk.mp4", "-"]);
    let output = command.stdout(writer).output().expect("it runs");
    assert_eq!(
        (&output.stderr[..], output.status.code()),
        (&b""[..], Some(1))
    );
}

/// Seconds, with minutes and hours before them.
#[test]
fn times_as_people_write_them() {
    let copied = |from: &str, to: &str| {
        let arguments = ["cut", "talk.mp4", "/new.mp4", "--plan", "--from", from];
        let (out, _, code) = run(&[&arguments[..], &["--to", to]].concat());
        let line = out.lines().find(|line| line.starts_with("copies "));
        (line.unwrap_or_default().to_owned(), code)
    };
    let expected = "copies talk.mp4 from 0:01.000 to 0:01.500";
    for (from, to) in [
        ("1", "1.5"),
        ("0:01", "0:01.5"),
        ("00:00:01.000", "0:0:1.50000000000"),
    ] {
        let (line, code) = copied(from, to);
        assert!(line.starts_with("copies talk.mp4 from 0:01.0"), "{line}");
        assert_eq!((line, code), (expected.into(), Some(0)), "{from} to {to}");
    }
    let wrong = [
        "",
        ".",
        "1.",
        ".5",
        "1:",
        ":1",
        "1:60",
        "1:2:60",
        "1:2:3:4",
        "-1",
        "+1",
        "1s",
        "1e3",
        "1,5",
        " 1",
        "1.2.3",
        "1.0000000001",
        "99999999999999999999",
        "5124095576030432:0:0",
    ];
    for time in wrong {
        let (line, code) = copied("0", time);
        assert_eq!((&line[..], code), ("", Some(2)), "{time:?}");
    }
}

#[test]
fn tracks_are_chosen_by_kind_or_number() {
    let copies = |arguments: &[&str]| {
        let start = ["extract", "talk.mp4", "/new.mp4", "--plan"];
        let (out, error, code) = run(&[&start[..], arguments].concat());
        let line = out.lines().find(|line| line.starts_with("copies "));
        (line.map_or(error, Into::into), code)
    };
    let one = |track| (format!("copies track {track} of talk.mp4"), Some(0));
    assert_eq!(copies(&["--video"]), one(0));
    assert_eq!(copies(&["--audio"]), one(1));
    assert_eq!(copies(&["--track", "1"]), one(1));
    let both = copies(&["--track", "1", "--track", "0"]);
    assert_eq!(both, ("copies talk.mp4".into(), Some(0)));
    let none = "rmedia: can't copy from talk.mp4: it has no subtitle track\n";
    assert_eq!(copies(&["--subtitles"]), (none.into(), Some(1)));
    assert_eq!(copies(&[]).1, Some(2));
    assert_eq!(copies(&["--audio", "--video"]).1, Some(2));
}

/// All reasons are on the one line.
#[test]
fn why_a_track_can_not_be_copied() {
    let refused = run(&["remux", "talk.enc.mp4", "/new.mp4"]);
    let error = "rmedia: can't copy from talk.enc.mp4: track 0 can't be stored in the new file: \
                 encrypted tracks can't be copied\n";
    assert_eq!(refused, (String::new(), error.into(), Some(1)));
}

/// First PAT and PMT of `talk.mp4` copied to a transport stream by `FFmpeg`.
fn transport_headers() -> Vec<u8> {
    let mut bytes = vec![0xff; 376];
    let pat = [
        0x47, 0x40, 0, 0x10, 0, 0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xf0, 0, 0x2a, 0xb1, 4, 0xb2,
    ];
    let pmt = [
        0x47, 0x50, 0, 0x10, 0, 2, 0xb0, 29, 0, 1, 0xc1, 0, 0, 0xe1, 0, 0xf0, 0, 0x1b, 0xe1, 0,
        0xf0, 0, 0x0f, 0xe1, 1, 0xf0, 6, 10, 4, b'e', b'n', b'g', 0, 0x8d, 0x82, 0x9a, 7,
    ];
    bytes[..pat.len()].copy_from_slice(&pat);
    bytes[188..188 + pmt.len()].copy_from_slice(&pmt);
    bytes
}

#[test]
fn transport_programs_refer_to_the_same_tracks_in_text_and_json() {
    let folder = folder(&[]);
    let mut bytes = transport_headers();
    bytes.extend([0x47; 188]);
    fs::write(folder.path().join("news.ts"), &bytes).unwrap();
    let (text, error, code) = run_in(&folder, &["inspect", "news.ts"]);
    assert_eq!((error, code), (String::new(), Some(0)));
    assert!(
        text.contains("program 1  map PID 4096, PCR PID 256, track 0 PID 256, track 1 PID 257")
    );
    let (out, error, code) = pipe(&folder, &["inspect", "-", "--json"], &bytes);
    assert_eq!((error, code), (String::new(), Some(0)));
    let file: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(file["format"], "MPEG-TS");
    assert_eq!(file["coverage"], json!({"read": "prefix", "at": 376}));
    assert_eq!(
        file["transport"],
        json!({
            "transport_stream_id": 1, "version": 0, "network_pid": null,
            "programs": [{
                "number": 1, "map_pid": 4096, "version": 0, "pcr_pid": 256,
                "streams": [
                    {"pid": 256, "stream_type": 27, "track": 0},
                    {"pid": 257, "stream_type": 15, "track": 1},
                ],
            }],
        })
    );
    assert_eq!(file["tracks"][0]["setups"][0]["codec"], "H.264");
    assert_eq!(file["tracks"][1]["language"], "eng");
    assert_eq!(file["length"], Value::Null);
    assert!(report("talk.mp4").get("transport").is_none());
}

#[test]
fn damaged_transport_packets_have_byte_offsets() {
    let folder = folder(&[]);
    let mut bytes = transport_headers();
    let mut bad = [0; 188];
    bad[0] = 0x47;
    bytes.splice(188..188, bad);
    let (out, error, code) = pipe(&folder, &["inspect", "--json", "-"], &bytes);
    assert_eq!((error, code), (String::new(), Some(0)));
    let file: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(file["coverage"]["read"], "whole");
    assert_eq!(file["notes"][0]["at"], 188);
}

#[test]
fn a_short_transport_distinguishes_a_missing_map_from_the_fault() {
    let folder = folder(&[]);
    let mut bytes = transport_headers();

    // A second program is announced, but the recording ends inside its next packet.
    bytes[7] = 17;
    bytes[17..25].copy_from_slice(&[0, 2, 0xf0, 1, 0x20, 0x82, 0x7a, 0x4d]);
    bytes.extend([0x47, 0x50, 1, 0x10]);
    let (out, error, code) = pipe(&folder, &["inspect", "--json", "-"], &bytes);
    assert_eq!((error, code), (String::new(), Some(0)));
    let file: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(file["coverage"]["read"], "stopped");
    assert_eq!(file["coverage"]["at"], 376);
    assert_eq!(
        file["notes"],
        json!([{"note":"missing_program_maps", "searched":376, "count":1}])
    );
    assert_eq!(
        file["transport"]["programs"][1],
        json!({
            "number": 2, "map_pid": 4097, "version": null, "pcr_pid": null, "streams": null,
        })
    );
}

/// The payload is an Annex B access unit delimiter. No frame decoding is required.
fn elementary_sample() -> Vec<u8> {
    let mut input = transport_headers();
    let mut packet = [0xff; 188];
    packet[..6].copy_from_slice(&[0x47, 0x41, 0, 0x30, 168, 0]);
    packet[173..].copy_from_slice(&[0, 0, 1, 0xe0, 0, 9, 0x80, 0, 0, 0, 0, 0, 1, 9, 0xf0]);
    input.extend(packet);
    input
}

#[test]
fn elementary_extraction_preserves_framing_through_files_and_pipes() {
    let folder = folder(&[]);
    let bytes = elementary_sample();
    fs::write(folder.path().join("in.ts"), &bytes).unwrap();
    let want = [0, 0, 0, 1, 9, 0xf0];
    let path = folder.path().join("video.h264");
    let command = [
        "extract",
        "in.ts",
        "video.h264",
        "--track",
        "0",
        "--elementary",
    ];
    let planned = run_in(&folder, &[&command[..], &["--plan"]].concat());
    assert_eq!(planned, (
        "video.h264  H.264 elementary stream  6 bytes\ncopies track 0 (PID 256) from in.ts, 1 PES packet without timestamps\n".into(),
        String::new(), Some(0),
    ));
    assert!(!path.exists());
    assert_eq!(run_in(&folder, &command), planned);
    assert_eq!(fs::read(&path).unwrap(), want);

    // The elementary mode still ignores the name, even a subtitle extension.
    let mut renamed = command;
    renamed[2] = "video.srt";
    assert_eq!(run_in(&folder, &renamed).2, Some(0));
    assert_eq!(fs::read(folder.path().join("video.srt")).unwrap(), want);

    let command = ["extract", "-", "-", "--elementary", "--track", "0"];
    let (out, report, code) = pipe(&folder, &command, &bytes);
    assert_eq!((out, code), (want.to_vec(), Some(0)));
    assert!(report.contains("copies track 0 (PID 256) from piped input"));
    let (out, error, code) = pipe(&folder, &[&command[..], &["--plan"]].concat(), &bytes);
    assert_eq!(
        (out, error, code),
        (report.into_bytes(), String::new(), Some(0))
    );
}

#[test]
fn a_late_error_emits_no_elementary_bytes() {
    let folder = folder(&[]);
    let mut bytes = elementary_sample();
    bytes.extend([0x47, 0x41, 0, 0x11]);
    for destination in ["-", "out.h264"] {
        let command = ["extract", "-", destination, "--elementary", "--track", "0"];
        let (out, error, code) = pipe(&folder, &command, &bytes);
        assert_eq!((out, code), (Vec::new(), Some(1)));
        assert!(error.contains("byte 564"), "{error}");
        assert!(!folder.path().join("out.h264").exists());
    }
}

#[test]
fn an_elementary_destination_and_track_are_checked_before_reading_the_pipe() {
    let folder = folder(&["talk.mp4"]);
    let one = "error: --elementary needs exactly one --track\n";
    rejected_before_reading(
        &folder,
        &["extract", "-", "-", "--audio", "--elementary"],
        one,
        2,
    );
    rejected_before_reading(
        &folder,
        &[
            "extract",
            "-",
            "-",
            "--track",
            "0",
            "--track",
            "1",
            "--elementary",
        ],
        one,
        2,
    );
    rejected_before_reading(
        &folder,
        &["extract", "-", "talk.mp4", "--track", "0", "--elementary"],
        "rmedia: can't write talk.mp4: it exists already\n",
        1,
    );
    for flags in [["--as", "mp4"], ["--fragments", "1"]] {
        let (_, error, code) = run_in(
            &folder,
            &[
                "extract",
                "in.ts",
                "-",
                "--track",
                "0",
                "--elementary",
                flags[0],
                flags[1],
            ],
        );
        assert_eq!(code, Some(2));
        assert!(error.contains("cannot be used with"), "{error}");
    }
}

#[test]
fn a_matroska_file_as_json() {
    let report = report("talk.mkv");
    assert_eq!(
        (&report["format"], &report["fragmented"]),
        (&json!("Matroska"), &Value::Null)
    );
    assert_eq!(report["coverage"]["read"], "up_to_frames");
    assert_eq!(report["length"]["declared"], true);
    let sound = &report["tracks"][1];
    assert_eq!(
        (&sound["start"], &sound["length"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(sound["setups"][0]["stored_name"], "A_AAC");
}

#[test]
fn a_flac_file_as_json() {
    let whole = report("talk.flac");
    assert_eq!(
        (&whole["format"], &whole["fragmented"]),
        (&json!("FLAC"), &Value::Null)
    );
    assert_eq!(whole["coverage"]["read"], "up_to_frames");
    assert_eq!(whole["tracks"][0]["setups"][0]["bits"], 16);

    let folder = folder(&["talk.flac"]);
    let path = folder.path().join("talk.flac");
    let bytes = fs::read(&path).expect("read");
    // Within the padding, whose header starts at 60.
    fs::write(&path, &bytes[..1000]).expect("written");
    let half = report(path.to_str().expect("text"));
    let damage = &half["notes"][0];
    assert_eq!(
        (&damage["note"], &damage["at"]),
        (&json!("damaged"), &json!(60))
    );
}

#[test]
fn an_ogg_file_as_json() {
    let json = report("talk.opus");
    assert_eq!(
        (&json["format"], &json["fragmented"]),
        (&json!("Ogg"), &Value::Null)
    );
    assert_eq!(json["coverage"]["read"], "up_to_frames");
    assert_eq!(json["length"]["declared"], true);
    assert_eq!(json["length"]["seconds"], 2.0);
    let setup = &json["tracks"][0]["setups"][0];
    assert_eq!(
        (&setup["codec"], &setup["codec_string"]),
        (&json!("Opus"), &json!("opus"))
    );
    let tags = json!({"note": "not_read", "name": "OpusTags", "at": 75, "count": 1});
    assert_eq!(json["notes"], json!([&tags]));

    // Damaged where its tags are, and with the same file once more behind it.
    let folder = folder(&["talk.opus"]);
    let path = folder.path().join("talk.opus");
    let whole = fs::read(&path).expect("read");
    let mut bytes = [&whole[..], &whole].concat();
    bytes[80] ^= 1;
    fs::write(&path, bytes).expect("written");
    let json = report(path.to_str().expect("text"));
    assert_eq!(json["length"], Value::Null);
    let [damage, more] = &json["notes"].as_array().expect("a list")[..] else {
        panic!("{}", json["notes"]);
    };
    assert_eq!(
        (&damage["note"], &damage["at"]),
        (&json!("damaged"), &json!(47))
    );
    assert_eq!(more, &json!({"note": "more_files"}));

    // Without the end of its last page.
    fs::write(&path, &whole[..whole.len() - 1]).expect("written");
    let json = report(path.to_str().expect("text"));
    let expected = json!([{"note": "no_end", "track": 0}, tags]);
    assert_eq!(json["notes"], expected);
}

#[test]
fn vorbis_without_setup_reports_unknown_duration() {
    // Identification page, then an EOS page with two audio packets at granule 100.
    let bytes = b"\x4f\x67\x67\x53\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00\x01\x00\
        \x00\x00\x00\x00\x00\x00\x7f\x78\x57\x50\x01\x1e\x01\x76\x6f\x72\
        \x62\x69\x73\x00\x00\x00\x00\x01\x44\xac\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\xb8\x01\
        \x4f\x67\x67\x53\x00\x04\x64\x00\x00\x00\x00\x00\x00\x00\x01\x00\
        \x00\x00\x01\x00\x00\x00\xdb\xc1\x3f\xa0\x02\x01\x01\x00\x00";
    let folder = folder(&[]);
    let path = folder.path().join("missing-setup.ogg");
    fs::write(&path, bytes).expect("written");
    let json = report(path.to_str().expect("text"));
    assert_eq!(json["tracks"][0]["setups"][0]["codec"], "Vorbis");
    assert_eq!(json["length"], Value::Null);
    assert_eq!(json["tracks"][0]["length"], Value::Null);
    assert_eq!(json["notes"][0]["note"], "damaged");
}

#[test]
fn a_wav_file_as_json() {
    let folder = folder(&["talk.flac"]);
    run_in(&folder, &["convert", "talk.flac", "talk.wav"]);
    let path = folder.path().join("talk.wav");
    let json = report(path.to_str().expect("text"));
    assert_eq!(
        (&json["format"], &json["fragmented"]),
        (&json!("WAV"), &Value::Null)
    );
    assert_eq!(json["coverage"], json!({"read": "whole"}));
    assert_eq!(json["length"]["declared"], false);
    let setup = &json["tracks"][0]["setups"][0];
    assert_eq!(
        (&setup["codec"], &setup["stored_name"], &setup["bits"]),
        (&json!("PCM"), &json!("0x0001"), &json!(16))
    );

    // One byte of a sample goes on after what it says is its end.
    let mut bytes = fs::read(&path).expect("read");
    bytes[40..44].copy_from_slice(&999_u32.to_le_bytes());
    fs::write(&path, &bytes[..44 + 1000]).expect("written");
    let notes = &report(path.to_str().expect("text"))["notes"];
    assert_eq!(
        (&notes[0]["note"], &notes[0]["at"]),
        (&json!("damaged"), &json!(36)),
        "{notes}"
    );
}

#[test]
fn an_image_as_json() {
    let photo = report("photo.jpg");
    assert_eq!(
        (&photo["format"], &photo["tracks"]),
        (&json!("JPEG"), &json!([]))
    );
    let image = json!({
        "codec": "JPEG",
        "width": 160,
        "height": 120,
        "bits": 8,
        "mirrored": false,
        "turned": 90,
        "transparency": false,
    });
    assert_eq!(photo["images"], json!([image]));
    assert_eq!(
        (&photo["length"], &photo["notes"]),
        (&Value::Null, &json!([]))
    );

    // The same with other notes of the camera. The value is the last of the only field.
    let folder = folder(&["photo.jpg"]);
    let mut file = fs::read(folder.path().join("photo.jpg")).expect("read");
    let field = b"\x01\x12\x00\x03\x00\x00\x00\x01\x00\x06";
    let at = file.windows(field.len()).position(|bytes| bytes == field);
    let at = at.expect("an orientation") + field.len() - 1;
    for (value, is_mirrored, turned) in [(1, false, 0), (3, false, 180), (4, true, 180)] {
        file[at] = value;
        let (out, error, code) = pipe(&folder, &["inspect", "--json", "-"], &file);
        assert_eq!(code, Some(0), "{error}");
        let report: Value = serde_json::from_slice(&out).expect("JSON");
        let image = &report["images"][0];
        let shown = (&image["mirrored"], &image["turned"]);
        assert_eq!(shown, (&json!(is_mirrored), &json!(turned)), "{value}");
    }
}

/// One pixel that is half transparent, with an animation that is not there, mirrored and turned by Exif.
#[test]
fn a_png_file_as_json() {
    let png = b"\x89PNG\x0D\x0A\x1A\x0A\x00\x00\x00\x0DIHDR\x00\x00\x00\x01\
        \x00\x00\x00\x01\x08\x06\x00\x00\x00\x1F\x15\xC4\x89\x00\x00\x00\x08acT\
        L\x00\x00\x00\x02\x00\x00\x00\x00\xF3\x8D\x93p\x00\x00\x00\x16eXI\
        fMM\x00*\x00\x00\x00\x08\x00\x01\x01\x12\x00\x03\x00\x00\x00\x01\x00\
        \x05\x00\x00;i\x1D\x0B\x00\x00\x00\x0DIDATx\x9Cc`d\
        bn\x00\x00\x00\x95\x00\x87\x13\xC8\xF6\x89\x00\x00\x00\x00IEND\
        \xAEB`\x82";
    let folder = folder(&[]);
    let (out, error, code) = pipe(&folder, &["inspect", "--json", "-"], png);
    assert_eq!(code, Some(0), "{error}");
    let report: Value = serde_json::from_slice(&out).expect("JSON");
    let image = &report["images"][0];
    let turned = (&image["mirrored"], &image["turned"]);
    assert_eq!(turned, (&json!(true), &json!(270)));
    assert_eq!(image["transparency"], json!(true));
    assert_eq!(report["notes"], json!([{ "note": "animation" }]));

    let said = "on white: the image is transparent in places, which a JPEG file can't be\n";
    for (new, is_white) in [("new.png", false), ("new.jpg", true)] {
        let (out, error, code) = pipe(&folder, &["thumbnail", "-", new], png);
        let out = String::from_utf8(out).expect("text");
        assert_eq!((&error[..], code), ("", Some(0)));
        assert_eq!(out.ends_with(said), is_white, "{out}");
    }
}

/// What is missing at its end makes a failure of it only if that was asked for.
#[test]
fn a_wav_file_is_converted() {
    let folder = folder(&["talk.flac"]);
    run_in(&folder, &["convert", "talk.flac", "talk.wav"]);
    let path = folder.path().join("talk.wav");
    let mut bytes = fs::read(&path).expect("read");
    bytes.truncate(44 + 32000);
    fs::write(&path, &bytes).expect("written");
    let part = ["convert", "talk.wav", "part.wav", "--to", "1"];
    let (_, error, code) = run_in(&folder, &part);
    assert_eq!((&error[..], code), ("", Some(0)));
    let (out, error, code) = run_in(&folder, &["convert", "talk.wav", "rest.wav"]);
    let expected = "rmedia: the source is damaged or incomplete: the new file has the rest\n";
    assert_eq!((&error[..], code), (expected, Some(1)));
    assert!(out.contains("\ncut short: "), "{out}");
    let new = |name| fs::read(folder.path().join(name)).expect("written");
    assert_eq!(new("part.wav")[44..], bytes[44..]);
    assert_eq!(new("rest.wav"), new("part.wav"));

    // 12 bits in 16, which is nothing to worry about.
    bytes[34] = 12;
    bytes[4..8].copy_from_slice(&32036_u32.to_le_bytes());
    bytes[40..44].copy_from_slice(&32000_u32.to_le_bytes());
    fs::write(&path, &bytes).expect("written");
    let (out, error, code) = run_in(&folder, &["convert", "talk.wav", "bits.wav"]);
    assert_eq!((&error[..], code), ("", Some(0)));
    assert!(out.contains("\nsample size: 16 bits"), "{out}");
}

#[test]
fn damage_is_reported_and_is_no_failure() {
    let folder = tempfile::tempdir().expect("temporary folder");
    let whole = rmedia(&[])
        .get_current_dir()
        .expect("set")
        .join("talk.frag.mp4");
    let mut bytes = fs::read(whole).expect("read");
    // Within the frames of the second fragment, whose atom starts at 4671.
    bytes.truncate(6000);
    let path = folder.path().join("cut.mp4");
    fs::write(&path, bytes).expect("written");
    let report = report(path.to_str().expect("text"));
    let coverage = &report["coverage"];
    assert_eq!(
        (&coverage["read"], &coverage["at"]),
        (&json!("stopped"), &json!(4671))
    );
    assert!(
        coverage["reason"]
            .as_str()
            .is_some_and(|why| why.contains("4671")),
        "{coverage}"
    );
    assert_eq!(report["tracks"][0]["length"]["declared"], false);
}

#[test]
fn errors_are_one_line_and_an_exit_code() {
    let (out, error, code) = run(&["inspect", "README.md"]);
    let expected = "rmedia: can't open README.md: it is not an MP4, QuickTime, Matroska, WebM, MPEG-TS, Ogg, FLAC, WAV, JPEG or PNG file\n";
    assert_eq!(
        (out.as_str(), error.as_str(), code),
        ("", expected, Some(1))
    );
    let (out, error, code) = run(&["inspect", "--json", "absent.mp4"]);
    assert_eq!((out.as_str(), code), ("", Some(1)));
    assert!(
        error.starts_with("rmedia: can't open absent.mp4: "),
        "{error}"
    );
    assert_eq!(error.lines().count(), 1, "{error}");
    assert_eq!(run(&["inspect"]).2, Some(2));

    let folder = tempfile::tempdir().expect("temporary folder");
    let path = folder.path().join("broken.mp4");
    let clip = rmedia(&[])
        .get_current_dir()
        .expect("set")
        .join("tone.mp3.mp4");
    let mut bytes = fs::read(clip).expect("read");
    let header = bytes.windows(4).position(|name| name == b"tkhd");
    bytes[header.expect("a track")] = b'x';
    fs::write(&path, bytes).expect("written");
    let (out, error, code) = run(&["inspect", path.to_str().expect("text")]);
    assert_eq!((out.as_str(), code), ("", Some(1)));
    assert!(
        error.contains(": it has no track that can be read: byte "),
        "{error}"
    );
}

/// Names in files and of files can hold commands for the terminal.
#[test]
fn nothing_controls_the_terminal() {
    let folder = tempfile::tempdir().expect("temporary folder");
    let clip = rmedia(&[]).get_current_dir().expect("set").join("talk.mp4");
    let name = "\u{1B}[2J\u{9B}\u{202E}\u{7F}.mp4";
    let path = folder.path().join(name);
    fs::copy(clip, &path).expect("copied");
    let path = path.to_str().expect("text");

    let (json, ..) = run(&["inspect", "--json", path]);
    let (table, ..) = run(&["inspect", path]);
    let (_, error, code) = run(&["inspect", path, path]);
    assert_eq!(code, Some(2));
    assert!(error.contains(r"\u{1b}[2J"), "{error}");
    for text in [&json, &table, &error] {
        let escaped = |character| character != '\n' && media::Plain::escapes(character);
        assert!(!text.contains(escaped), "{text:?}");
    }
    let report: Value = serde_json::from_str(&json).expect("JSON");
    assert_eq!(report["path"], path);
}

#[test]
fn it_calls_itself_by_its_name() {
    let (version, ..) = run(&["--version"]);
    assert!(version.starts_with("rmedia "), "{version}");
}

/// As with `rmedia inspect talk.mp4 | head -0`.
#[test]
fn nobody_reading_the_output_is_no_failure() {
    let mut command = rmedia(&["inspect", "--json", "talk.mp4"]);
    let (reader, writer) = io::pipe().expect("a pipe");
    drop(reader);
    let mut child = command
        .stdout(writer)
        .stderr(Stdio::piped())
        .spawn()
        .expect("it runs");
    let mut error = String::new();
    let mut pipe = child.stderr.take().expect("piped");
    pipe.read_to_string(&mut error).expect("text");
    let status = child.wait().expect("it ends");
    assert_eq!((status.code(), error.as_str()), (Some(0), ""));
}

/// Output that is lost must not look like success.
#[cfg(target_os = "linux")]
#[test]
fn a_full_disk_is_a_failure() {
    let full = File::options()
        .write(true)
        .open("/dev/full")
        .expect("opened");
    let mut command = rmedia(&["inspect", "talk.mp4"]);
    let output = command.stdout(full).output().expect("it runs");
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).expect("text");
    assert!(error.starts_with("rmedia: "), "{error}");
}

/// The exit code is all that is left then.
#[cfg(target_os = "linux")]
#[test]
fn errors_that_can_not_be_printed_are_no_crash() {
    let full = File::options()
        .write(true)
        .open("/dev/full")
        .expect("opened");
    let mut command = rmedia(&["inspect", "absent.mp4"]);
    let output = command.stderr(full).output().expect("it runs");
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn hls_plans_and_writes_one_playlist_and_its_mp4() {
    if !media::HlsPlan::DIRECTORY_OUTPUT {
        return;
    }
    let folder = folder(&["talk.mp4"]);
    let mut args = vec![
        "hls",
        "talk.mp4",
        "stream",
        "--segment-duration",
        "1",
        "--plan",
    ];
    let plan = run_in(&folder, &args);
    let dir = folder.path().join("stream");
    assert!(!dir.exists());
    assert_eq!((&plan.1[..], plan.2), ("", Some(0)));
    assert!(plan.0.contains("2 segments in media.mp4"));
    args.pop();
    assert_eq!(run_in(&folder, &args), plan);

    let playlist = fs::read_to_string(dir.join("index.m3u8")).unwrap();
    assert!(playlist.starts_with("#EXTM3U\n#EXT-X-VERSION:6\n"));
    assert_eq!(playlist.matches("#EXT-X-BYTERANGE:").count(), 2);
    assert!(playlist.ends_with("#EXT-X-ENDLIST\n"));
    assert_eq!(run_in(&folder, &["inspect", "stream/media.mp4"]).2, Some(0));
    let error = run_in(&folder, &args);
    assert_eq!(
        (&error.1[..], error.2),
        ("rmedia: can't write stream: it exists already\n", Some(1))
    );
}

#[test]
fn hls_accepts_pipes_cuts_and_selected_tracks() {
    if !media::HlsPlan::DIRECTORY_OUTPUT {
        return;
    }
    let folder = folder(&["talk.mp4", "talk.mkv"]);
    let input = fs::read(folder.path().join("talk.mp4")).unwrap();
    let args = [
        "hls", "-", "excerpt", "--track", "0", "--from", "0.7", "--to", "1.7",
    ];
    let (report, err, code) = pipe(&folder, &args, &input);
    assert_eq!((&err[..], code), ("", Some(0)));
    let report = String::from_utf8(report).unwrap();
    assert!(report.contains("wider: starts"), "{report}");
    let output = media::open(folder.path().join("excerpt/media.mp4")).unwrap();
    assert_eq!(output.tracks().len(), 1);
    assert_eq!(output.tracks()[0].kind, media::Kind::Video);

    let (_, err, code) = run_in(&folder, &["hls", "talk.mkv", "sound", "--audio"]);
    assert_eq!((&err[..], code), ("", Some(0)));
    let audio = media::open(folder.path().join("sound/media.mp4")).unwrap();
    assert_eq!(audio.tracks().len(), 1);
    assert_eq!(audio.tracks()[0].kind, media::Kind::Audio);

    let input = fs::read(folder.path().join("talk.mkv")).unwrap();
    let (_, err, code) = pipe(&folder, &["hls", "-", "broken"], &input[..9000]);
    assert_eq!(code, Some(1));
    assert!(err.contains("damaged or ended too early"), "{err}");
    assert!(!folder.path().join("broken").exists());
}

#[test]
fn hls_checks_options_and_the_directory_before_reading() {
    let folder = folder(&["talk.mp4"]);
    for (args, error, code) in [
        (
            vec![
                "hls", "-", "stream", "--track", "1", "--track", "2", "--track", "0",
            ],
            "error: choose at most one video and one audio track for HLS\n",
            2,
        ),
        (
            vec!["hls", "-", "-"],
            "error: HLS needs a new directory for index.m3u8 and media.mp4\n",
            2,
        ),
        (
            vec!["hls", "-", "talk.mp4"],
            "rmedia: can't write talk.mp4: it exists already\n",
            1,
        ),
        (
            vec!["hls", "-", "stream", "--from", "2", "--to", "1"],
            "error: --to has to be later than --from\n",
            2,
        ),
    ] {
        rejected_before_reading(&folder, &args, error, code);
    }
    let args = ["hls", "talk.mp4", "stream", "--video", "--track", "1"];
    assert_eq!(run_in(&folder, &args).2, Some(2));
    assert!(!folder.path().join("stream").exists());
}

#[test]
fn hls_names_the_available_soundtracks_without_selecting_one_silently() {
    let folder = folder(&["voices.mkv"]);
    let audio_only = ["hls", "voices.mkv", "comments", "--audio", "--plan"];
    let (out, error, code) = run_in(&folder, &audio_only);
    assert_eq!(out, "");
    assert_eq!(code, Some(1));
    assert!(error.contains("Replace --audio with --track"), "{error}");
    let (out, error, code) = run_in(&folder, &["hls", "voices.mkv", "comments", "--plan"]);
    assert_eq!(out, "");
    assert_eq!(code, Some(1));
    assert!(error.contains("1, 2. Use --track"), "{error}");
    assert!(!folder.path().join("comments").exists());
    let args = [
        "hls",
        "voices.mkv",
        "comments",
        "--track",
        "0",
        "--track",
        "2",
        "--track",
        "2",
        "--plan",
    ];
    let (text, error, code) = run_in(&folder, &args);
    assert_eq!((&error[..], code), ("", Some(0)));
    assert!(
        text.contains("copies tracks 0 and 2 of voices.mkv"),
        "{text}"
    );
}

#[test]
fn hls_transport_uses_the_same_video_for_named_and_piped_sources() {
    if !media::HlsPlan::DIRECTORY_OUTPUT {
        return;
    }
    let folder = folder(&["talk.mp4", "talk.frag.mp4", "x264.mp4", "talk.mkv"]);
    let read = |name| fs::read(folder.path().join(name)).unwrap();
    let mut args = vec![
        "hls",
        "talk.mp4",
        "stream",
        "--mpeg-ts",
        "--video",
        "--segment-duration",
        "1",
        "--plan",
    ];
    let planned = run_in(&folder, &args);
    assert_eq!((&planned.1[..], planned.2), ("", Some(0)));
    assert!(planned.0.contains("2 segments in media.ts"));
    assert!(planned.0.contains("copies track 0 of talk.mp4"));
    assert!(!folder.path().join("stream").exists());
    args.pop();
    assert_eq!(run_in(&folder, &args), planned);
    assert!(!folder.path().join("stream/media.mp4").exists());
    let playlist = read("stream/index.m3u8");
    let media = read("stream/media.ts");
    assert_eq!(
        run_in(&folder, &["extract", "talk.mp4", "video.ts", "--video"]).2,
        Some(0)
    );
    assert_eq!(media, read("video.ts"));
    let piped = [
        "hls",
        "-",
        "piped",
        "--track",
        "0",
        "--mpeg-ts",
        "--segment-duration",
        "1",
    ];
    let (_, error, code) = pipe(&folder, &piped, &read("talk.frag.mp4"));
    assert_eq!((&error[..], code), ("", Some(0)));
    assert_eq!(read("piped/media.ts"), media);
    assert_eq!(read("piped/index.m3u8"), playlist);
    assert_eq!(
        run_in(&folder, &["hls", "x264.mp4", "alone", "--mpeg-ts"]).2,
        Some(0)
    );
    let (_, error, code) = run_in(&folder, &["hls", "talk.mp4", "both", "--mpeg-ts"]);
    assert_eq!(code, Some(1));
    assert!(error.contains("Use --track"), "{error}");
    assert!(!folder.path().join("both").exists());
    let (_, error, code) = run_in(
        &folder,
        &["hls", "talk.mkv", "wrong", "--mpeg-ts", "--video"],
    );
    assert_eq!(code, Some(1));
    assert!(
        error.contains("MP4 or QuickTime") && !error.contains("Use --track"),
        "{error}"
    );
    assert!(!folder.path().join("wrong").exists());
}

#[test]
fn hls_transport_rejects_incompatible_choices_before_reading() {
    let folder = folder(&[]);
    rejected_before_reading(
        &folder,
        &[
            "hls",
            "-",
            "stream",
            "--mpeg-ts",
            "--track",
            "0",
            "--track",
            "1",
        ],
        "error: MPEG-TS needs --video or one --track with H.264 video\n",
        2,
    );
    rejected_before_reading(
        &folder,
        &["hls", "-", "-", "--mpeg-ts"],
        "error: HLS needs a new directory for index.m3u8 and media.ts\n",
        2,
    );
    for extra in [&["--audio"][..], &["--from", "0"], &["--to", "1"]] {
        let args = [&["hls", "-", "stream", "--mpeg-ts"][..], extra].concat();
        let (_, error, code) = run_in(&folder, &args);
        assert_eq!(code, Some(2));
        assert!(
            error.contains("--mpeg-ts") && error.contains(extra[0]),
            "{error}"
        );
    }
    assert!(!folder.path().join("stream").exists());
}

#[test]
fn one_avc_track_goes_to_the_same_transport_file_and_pipe() {
    let folder = folder(&["talk.mp4", "talk.frag.mp4", "x264.mp4"]);
    let read = |name| fs::read(folder.path().join(name)).unwrap();
    let command = ["extract", "talk.mp4", "video.ts", "--video"];
    let planned = run_in(&folder, &[&command[..], &["--plan"]].concat());
    assert_eq!((&planned.1[..], planned.2), ("", Some(0)));
    assert!(planned.0.contains("copies track 0 of talk.mp4"));
    assert!(planned.0.contains("24006/90000 s"));
    assert!(!folder.path().join("video.ts").exists());
    assert_eq!(run_in(&folder, &command), planned);
    let video = read("video.ts");
    assert_eq!(video.len() % 188, 0);
    assert_eq!(video[0], 0x47);

    let args = ["extract", "-", "-", "--track", "0", "--as", "ts"];
    let input = read("talk.frag.mp4");
    let (out, report, status) = pipe(&folder, &args, &input);
    assert_eq!(status, Some(0), "{report}");
    assert_eq!(out, video);
    assert!(report.contains("copies track 0 of piped input"));
    let plan = pipe(&folder, &[&args[..], &["--plan"]].concat(), &input);
    assert_eq!(plan, (report.into_bytes(), String::new(), Some(0)));

    let (out, report, status) = pipe(
        &folder,
        &["remux", "-", "-", "--as", "ts"],
        &read("x264.mp4"),
    );
    assert_eq!(status, Some(0), "{report}");
    assert_eq!(run_in(&folder, &["remux", "x264.mp4", "one.TS"]).2, Some(0));
    assert_eq!(out, read("one.TS"));
    let (out, _, status) = pipe(
        &folder,
        &["extract", "-", "-", "--track", "0", "--elementary"],
        &video,
    );
    assert_eq!(status, Some(0));
    assert!(out.starts_with(&[0, 0, 0, 1, 9, 0xf0, 0, 0, 0, 1, 0x67]));

    rejected_before_reading(
        &folder,
        &["extract", "-", "video.ts", "--video"],
        "rmedia: can't write video.ts: it exists already\n",
        1,
    );
    assert_eq!(video, read("video.ts"));
}

#[test]
fn transport_output_does_not_drop_audio_or_accept_partial_tracks() {
    let folder = folder(&["talk.mp4"]);
    for args in [
        &["extract", "-", "-", "--as", "ts", "--audio"][..],
        &["extract", "-", "other.ts", "--subtitles"],
        &["extract", "-", "other.ts", "--track", "0", "--track", "1"],
    ] {
        rejected_before_reading(
            &folder,
            args,
            "error: MPEG-TS needs --video or one --track with H.264 video\n",
            2,
        );
    }
    rejected_before_reading(
        &folder,
        &["cut", "-", "other.ts", "--from", "0"],
        "error: MPEG-TS needs a complete track, use rmedia extract or remux\n",
        2,
    );
    rejected_before_reading(
        &folder,
        &["remux", "-", "-", "--as", "ts", "--fragments", "1"],
        "error: only an MP4 file can have --fragments\n",
        2,
    );

    let input = fs::read(folder.path().join("talk.mp4")).unwrap();
    for args in [
        &["remux", "-", "-", "--as", "ts"][..],
        &["remux", "-", "other.ts"],
        &["extract", "-", "other.ts", "--track", "1"],
    ] {
        let (out, error, code) = pipe(&folder, args, &input);
        assert_eq!((out, code), (Vec::new(), Some(1)), "{args:?} {error}");
        assert!(error.contains("select one H.264"), "{error}");
        assert!(!folder.path().join("other.ts").exists());
    }
}

#[test]
fn dash_selects_a_pair_by_default_and_checks_the_directory_before_reading() {
    let folder = folder(&["talk.mp4"]);
    rejected_before_reading(
        &folder,
        &["dash", "-", "-"],
        "error: DASH needs a new directory for index.mpd and its segments\n",
        2,
    );
    rejected_before_reading(
        &folder,
        &["dash", "-", "talk.mp4"],
        "rmedia: can't write talk.mp4: it exists already\n",
        1,
    );
    let args = ["dash", "talk.mp4", "video"];
    let (out, err, status) = run_in(&folder, &[&args[..], &["--plan"]].concat());
    assert_eq!(status, Some(0), "{err}");
    assert!(out.contains("0:02.000 playback"), "{out}");
    assert!(out.contains("audio-init.mp4"));
    assert!(out.contains("1024 priming samples, 96000 audible samples"));
    let named = run_in(
        &folder,
        &[&args[..], &["--plan", "--track", "1", "--track", "0"]].concat(),
    );
    assert_eq!(named, (out, err, status));
    for flags in [
        &["--track", "0", "--video"][..],
        &["--track", "1", "--audio"],
        &["--track", "0", "--track", "0"],
        &["--track", "1", "--track", "0", "--track", "2"],
        &["--json"],
        &["--video", "--audio"],
        &["--from", "0"],
    ] {
        let (_, err, code) = run_in(&folder, &[&args[..], flags].concat());
        assert_eq!(code, Some(2), "{flags:?}: {err}");
    }
    assert!(!folder.path().join("video").exists());
}

#[test]
fn dash_does_not_suggest_selecting_an_avc3_or_auxiliary_track() {
    for (tag, other) in [(&b"avc1\0\0\0\0"[..], b"avc3"), (&b"vide"[..], b"auxv")] {
        let folder = folder(&["talk.mp4"]);
        let file = folder.path().join("talk.mp4");
        let mut bytes = fs::read(&file).unwrap();
        let at = bytes.windows(tag.len()).position(|b| b == tag).unwrap();
        bytes[at..at + 4].copy_from_slice(other);
        fs::write(file, bytes).unwrap();
        let (_, err, code) = run_in(&folder, &["dash", "talk.mp4", "video", "--plan"]);
        assert_eq!(code, Some(1), "{err}");
        assert!(!err.contains("--video"), "{err}");
        assert!(!err.contains("--track"), "{err}");
    }
}

#[test]
fn dash_video_pipes_and_named_inputs_produce_identical_files() {
    if !media::DashPlan::DIRECTORY_OUTPUT {
        return;
    }
    let folder = folder(&["talk.mp4"]);
    let input = fs::read(folder.path().join("talk.mp4")).unwrap();
    let mut args = vec![
        "dash",
        "talk.mp4",
        "vod",
        "--video",
        "--segment-duration",
        "1",
        "--plan",
    ];
    let plan = run_in(&folder, &args);
    assert_eq!(plan.2, Some(0), "{plan:?}");
    assert!(plan.0.contains("2 media segments"));
    assert!(!folder.path().join("vod").exists());
    args.pop();
    assert_eq!(run_in(&folder, &args), plan);
    let (out, err, code) = pipe(
        &folder,
        &[
            "dash",
            "-",
            "pipe",
            "--track",
            "0",
            "--segment-duration",
            "1",
        ],
        &input,
    );
    assert_eq!(code, Some(0), "{err}");
    let manifest = Path::new("pipe").join("index.mpd");
    assert!(out.starts_with(manifest.to_string_lossy().as_bytes()));
    for name in ["init.mp4", "1.m4s", "2.m4s", "index.mpd"] {
        let read = |dir: &str| fs::read(folder.path().join(dir).join(name)).unwrap();
        assert_eq!(read("vod"), read("pipe"));
    }
    let dir = folder.path().join("vod");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
    assert_eq!(run_in(&folder, &args).2, Some(1));
    let (_, _, code) = pipe(&folder, &["dash", "-", "broken", "--video"], &input[..9000]);
    assert_ne!(code, Some(0));
    assert!(!folder.path().join("broken").exists());
}

#[test]
fn dash_audio_and_paired_packages_agree_across_files_and_pipes() {
    if !media::DashPlan::DIRECTORY_OUTPUT {
        return;
    }
    for paired in [false, true] {
        let folder = folder(&["talk.mp4"]);
        let input = fs::read(folder.path().join("talk.mp4")).unwrap();
        let mut from_file = vec!["dash", "talk.mp4", "vod", "--segment-duration", "1"];
        let mut from_pipe = vec![
            "dash",
            "-",
            "pipe",
            "--segment-duration",
            "1",
            "--track",
            "1",
        ];
        if paired {
            from_pipe.extend(["--track", "0"]);
        } else {
            from_file.push("--audio");
        }
        let (_, err, status) = run_in(&folder, &from_file);
        assert_eq!(status, Some(0), "{err}");
        let (_, err, status) = pipe(&folder, &from_pipe, &input);
        assert_eq!(status, Some(0), "{err}");
        let mut names = vec!["index.mpd", "audio-init.mp4", "audio-1.m4s", "audio-2.m4s"];
        if paired {
            names.extend(["init.mp4", "1.m4s", "2.m4s"]);
        }
        for dir in ["vod", "pipe"] {
            assert_eq!(
                fs::read_dir(folder.path().join(dir)).unwrap().count(),
                names.len()
            );
        }
        for name in names {
            let read = |dir: &str| fs::read(folder.path().join(dir).join(name)).unwrap();
            assert_eq!(read("vod"), read("pipe"));
        }
    }
}
