//! Exercise plans through the same binary as the text examples.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::{elementary_sample, folder, rejected_before_reading, run_in};

pub(super) fn save(folder: &TempDir, arguments: &[&str]) -> Value {
    let (out, error, code) = run_in(folder, &[arguments, &["--plan", "--json"]].concat());
    assert_eq!(code, Some(0), "{arguments:?}: {error}");
    assert!(error.is_empty(), "{error}");
    assert!(out.ends_with('\n'));
    assert!(!folder.path().join(arguments[2]).exists());
    let plan: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(plan["version"], 1);
    for (field, name) in [("input", arguments[1]), ("destination", arguments[2])] {
        let path = Path::new(plan["request"][field].as_str().unwrap());
        assert!(path.is_absolute());
        assert_eq!(path.file_name(), Path::new(name).file_name());
    }
    plan
}

#[test]
fn a_cut_distinguishes_the_requested_time_from_the_actual_track_boundary() {
    let folder = folder(&["talk.mp4"]);
    let plan = save(
        &folder,
        &[
            "cut",
            "talk.mp4",
            "new.mp4",
            "--from",
            "1.000000001",
            "--to",
            "1.9",
        ],
    );
    assert_eq!(
        plan["source"],
        json!({
            "bytes": 13782,
            "sha256": "f4a23a6604a44d68d548f6054a6f252c453d26356d711069effc5be3bd1cef51"
        })
    );
    assert_eq!(
        plan["request"]["task"]["time"]["from"],
        json!({"secs":1, "nanos":1})
    );
    let actual = &plan["expected"];
    assert_eq!(
        actual["range"]["start"],
        json!({"secs":1, "nanos":1_000_000})
    );
    assert_eq!(actual["tracks"], json!([0, 1]));
    assert_eq!(actual["hidden"][0]["bytes"], 67);
    assert_eq!(actual["result"]["format"], "MP4");
    assert_eq!(actual["result"]["path"], Value::Null);
    assert_eq!(actual["result"]["size"], 7242);
    assert_eq!(actual["caveats"][0]["code"], "not_copied");
    assert_eq!(plan["problem"], Value::Null);
}

#[test]
fn a_saved_transport_playlist_names_every_range_and_clock() {
    let folder = folder(&["talk.mp4"]);
    let plan = save(
        &folder,
        &[
            "hls",
            "talk.mp4",
            "stream",
            "--video",
            "--mpeg-ts",
            "--segment-duration",
            "1",
        ],
    );
    assert_eq!(plan["request"]["task"]["tracks"], "video");
    let actual = &plan["expected"];
    assert_eq!(actual["media_name"], "media.ts");
    assert_eq!(actual["initialization"], json!({"start":0,"end":0}));
    assert_eq!(
        actual["segments"],
        json!([
            {"bytes":{"start":0,"end":11280}, "end":{"ticks":90090, "ticks_per_second":90000}},
            {"bytes":{"start":11280,"end":22748}, "end":{"ticks":180_180, "ticks_per_second":90000}}
        ])
    );
    assert!(
        actual["playlist"]
            .as_str()
            .unwrap()
            .contains("#EXT-X-BYTERANGE:11280@0")
    );
    let start = &actual["media"]["caveats"][2];
    assert_eq!(start["code"], "transport_start");
    assert_eq!(
        start["original"],
        json!({"ticks":0, "ticks_per_second":30000})
    );
    assert_eq!(start["dts"], 18000);
    assert_eq!(start["pts"], 24006);
    assert_eq!(start["ticks_per_second"], 90_000);
    let mp4 = save(&folder, &["hls", "talk.mp4", "stream"]);
    assert_eq!(
        mp4["request"]["task"]["segment_duration"],
        json!({"secs":6, "nanos":0})
    );
    assert!(mp4["expected"]["initialization"]["end"].as_u64().unwrap() > 0);
}

#[test]
fn a_copy_saves_its_selection_and_an_elementary_stream_its_pid() {
    let folder = folder(&["talk.mp4"]);
    let plan = save(&folder, &["remux", "talk.mp4", "new.mkv"]);
    assert_eq!(plan["expected"]["result"]["format"], "Matroska");
    fs::write(folder.path().join("in.ts"), elementary_sample()).unwrap();
    let plan = save(
        &folder,
        &[
            "extract",
            "in.ts",
            "video.h264",
            "--track",
            "0",
            "--elementary",
        ],
    );
    assert_eq!(plan["request"]["task"]["tracks"], json!({"numbers":[0]}));
    assert_eq!(
        plan["expected"],
        json!({"track":0, "pid":256, "packets":1, "bytes":6, "ends_at_input":false})
    );
}

#[test]
fn encoding_options_include_the_effective_defaults_and_unknown_lengths_stay_unknown() {
    let folder = folder(&["talk.flac", "talk.mp4"]);
    let opus = save(&folder, &["convert", "talk.flac", "voice.opus"]);
    assert_eq!(opus["request"]["task"]["bitrate"], 64000);
    assert_eq!(opus["expected"]["bytes"], 16439);
    let flac = save(&folder, &["convert", "talk.flac", "voice.flac"]);
    assert_eq!(flac["expected"].get("bytes"), Some(&Value::Null));
    let video = save(
        &folder,
        &[
            "convert", "talk.mp4", "new.mp4", "--video", "h264", "--audio", "copy", "--to", "0.1",
        ],
    );
    let task = &video["request"]["task"];
    assert_eq!(task["quantizer"], 26);
    assert_eq!(task["key_interval"], 60);
    assert!(task.get("width").is_none());
    assert_eq!(task["copy_audio"], "all");
    assert_eq!(video["expected"]["tracks"], json!([0, 1]));
    let shot = save(
        &folder,
        &[
            "thumbnail",
            "talk.mp4",
            "frame.jpg",
            "--width",
            "42",
            "--keyframe",
            "--at",
            "1",
        ],
    );
    assert_eq!(shot["request"]["task"]["quality"], 90);
    assert_eq!(shot["expected"]["width"], 42);
    assert_eq!(
        shot["expected"]["shown"]["at"],
        json!({"secs":0,"nanos":500_500_000})
    );
    assert_eq!(
        shot["expected"]["shown"]["instead_of"],
        json!({"secs":1,"nanos":0})
    );
}

#[test]
fn recoverable_output_reports_the_eventual_failure() {
    let folder = folder(&["photo.jpg"]);
    let photo = fs::read(folder.path().join("photo.jpg")).unwrap();
    fs::write(
        folder.path().join("half.jpg"),
        &photo[..photo.len() * 3 / 4],
    )
    .unwrap();
    let plan = save(&folder, &["thumbnail", "half.jpg", "preview.png"]);
    assert_eq!(plan["expected"]["shown"], "image");
    assert_eq!(plan["problem"], "the image is damaged in the source");
}

#[test]
fn only_named_plans_can_be_saved() {
    let folder = folder(&["talk.mp4"]);
    let args = ["remux", "talk.mp4", "new.mkv", "--json"];
    let (out, error, code) = run_in(&folder, &args);
    assert_eq!(code, Some(2));
    assert!(out.is_empty() && error.contains("--plan"));
    assert!(!folder.path().join("new.mkv").exists());
    for args in [
        ["hls", "-", "stream", "--plan", "--json"],
        ["remux", "-", "new.mkv", "--plan", "--json"],
        ["remux", "talk.mp4", "-", "--plan", "--json"],
    ] {
        rejected_before_reading(
            &folder,
            &args,
            "error: a JSON plan needs names for both input and output. For pipes use --plan alone\n",
            2,
        );
    }
}

#[cfg(unix)]
#[test]
fn paths_round_trip_control_characters_and_refuse_non_unicode() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let folder = folder(&["talk.mp4"]);
    let name = "film\u{202e}name.mkv";
    let (out, error, code) = run_in(&folder, &["remux", "talk.mp4", name, "--plan", "--json"]);
    assert_eq!(code, Some(0), "{error}");
    assert!(!out.contains('\u{202e}'));
    let plan: Value = serde_json::from_str(&out).unwrap();
    assert!(
        plan["request"]["destination"]
            .as_str()
            .unwrap()
            .ends_with(name)
    );
    let output = super::rmedia(&["remux", "talk.mp4", "--json", "--plan"])
        .current_dir(folder.path())
        .arg(OsStr::from_bytes(b"\xff.mkv"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stdout, b"");
    assert!(String::from_utf8(output.stderr).unwrap().contains("UTF-8"));
}

#[test]
fn absolute_names_preserve_missing_sources_and_directory_requirements() {
    let folder = folder(&["talk.mp4"]);
    for dest in ["out.mp4/.", "out.mp4/", "out.mp4/./", "out.mp4/.."] {
        let (out, error, code) = run_in(&folder, &["remux", "talk.mp4", dest, "--plan", "--json"]);
        assert_eq!(code, Some(2), "{dest}: {out} {error}");
        assert_eq!(out, "");
        assert!(error.contains("file name"), "{error}");
    }
    let (out, error, code) = run_in(
        &folder,
        &["remux", "missing.mp4", "out.mp4", "--plan", "--json"],
    );
    assert_eq!(code, Some(1));
    assert_eq!(out, "");
    assert!(error.contains("missing.mp4"), "{error}");
}
