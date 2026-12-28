//! Runs the program as a user would.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::thread;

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
    assert_eq!(count, 10);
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

/// It would be a pity to download a film for that.
#[test]
fn what_can_not_be_made_is_found_before_anything_is_read() {
    let folder = folder(&["talk.mp4"]);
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
    ] {
        // Nothing ever comes through this pipe, and it does not end.
        let (reader, _writer) = io::pipe().expect("a pipe");
        let mut command = rmedia(arguments);
        let command = command.current_dir(folder.path()).stdin(reader);
        let output = command.output().expect("it runs");
        let error = String::from_utf8(output.stderr).expect("text");
        assert_eq!((&error[..], output.status.code()), (expected, Some(exit)));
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

/// `>` empties a file before `rmedia` can do anything about it, but `>>` does not.
#[cfg(unix)]
#[test]
fn a_file_is_not_written_into_itself() {
    let folder = folder(&["talk.mp4"]);
    let path = folder.path().join("talk.mp4");
    let before = fs::read(&path).expect("read");
    for source in ["talk.mp4", "-"] {
        let mut command = rmedia(&["remux", source, "-"]);
        let command = command.current_dir(folder.path());
        let command = command.stdin(File::open(&path).expect("opened"));
        let end = File::options().append(true).open(&path).expect("opened");
        let output = command.stdout(end).output().expect("it runs");
        let error = String::from_utf8(output.stderr).expect("text");
        let expected = "rmedia: the new file would be written into the one that it is made of\n";
        assert_eq!((&error[..], output.status.code()), (expected, Some(1)));
        assert_eq!(fs::read(&path).expect("read"), before);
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
        "rmedia: can't open README.md: it is not an MP4, QuickTime, Matroska, WebM or FLAC file\n";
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
