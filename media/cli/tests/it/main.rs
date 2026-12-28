//! Runs the program as a user would.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use tempfile::TempDir;

/// The program, in the folder with the clips of `media`.
fn rmedia(arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rmedia"));
    let clips = Path::new(env!("CARGO_MANIFEST_DIR")).join("../media/tests/clips");
    command.args(arguments).current_dir(clips);
    command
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
    let folder = folder(&["talk.mp4", "talk.frag.mp4", "talk.mkv"]);
    let readme = include_str!("../../README.md");
    let examples = readme.split("```console\n$ rmedia ").skip(1);
    let mut count = 0;
    for example in examples {
        let (command, rest) = example.split_once('\n').expect("a command");
        let (expected, _) = rest.split_once("```").expect("an end");
        let arguments: Vec<_> = command.split(' ').collect();
        let expected = (expected.to_owned(), String::new(), Some(0));
        assert_eq!(run_in(&folder, &arguments), expected, "{command}");
        count += 1;
    }
    assert_eq!(count, 9);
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
    let expected =
        "rmedia: can't open README.md: it is not an MP4, QuickTime, Matroska or WebM file\n";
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
    let (reader, writer) = std::io::pipe().expect("a pipe");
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
