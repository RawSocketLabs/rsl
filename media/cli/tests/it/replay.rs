//! Saved requests go through the ordinary planner and publish only if they still match.

use std::fs::{self, File};
use std::path::Path;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::document::save;
use super::{elementary_sample, folder, run, run_in};

fn check(folder: &TempDir, plan: &Value, dry: bool) -> (String, String, Option<i32>) {
    let file = folder.path().join("saved plan.json");

    // Write compact JSON with reordered keys and run from a different working directory.
    fs::write(&file, serde_json::to_vec(plan).unwrap()).unwrap();
    let mut args = vec!["run", file.to_str().unwrap()];
    if dry {
        args.push("--plan");
    }
    run(&args)
}

fn compare(arguments: &[&str]) {
    let folder = folder(&[arguments[1]]);
    let saved = save(&folder, arguments);
    let out = folder.path().join(arguments[2]);
    let dry = check(&folder, &saved, true);
    assert_eq!(dry.2, Some(0), "{arguments:?} {dry:?}");
    assert!(!out.exists());
    if (arguments[0] == "dash" && !media::DashPlan::DIRECTORY_OUTPUT)
        || (arguments[0] == "hls" && !media::HlsPlan::DIRECTORY_OUTPUT)
    {
        return;
    }
    let actual = check(&folder, &saved, false);
    assert_eq!(actual, dry);
    let direct = format!("direct-{}", arguments[2]);
    let mut direct_args = arguments.to_vec();
    direct_args[2] = &direct;
    let (_, err, status) = run_in(&folder, &direct_args);
    assert_eq!(status, Some(0), "{arguments:?} {err}");
    let direct = folder.path().join(direct);
    let bytes = |path: &Path| fs::read(path).unwrap();
    if out.is_dir() {
        let names = |dir: &Path| {
            let mut files: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .map(|file| file.unwrap().file_name())
                .collect();
            files.sort();
            files
        };
        let files = names(&out);
        assert_eq!(files, names(&direct));
        if arguments[0] == "hls" {
            assert_eq!(files.len(), 2);
            assert!(out.join("index.m3u8").is_file());
            assert!(
                out.join(saved["expected"]["media_name"].as_str().unwrap())
                    .is_file()
            );
        } else {
            assert_eq!(
                files.len(),
                2 + saved["expected"]["segments"].as_array().unwrap().len()
            );
            assert!(out.join("index.mpd").is_file());
            assert!(out.join("init.mp4").is_file());
        }
        for file in files {
            assert_eq!(
                bytes(&out.join(&file)),
                bytes(&direct.join(&file)),
                "{}",
                file.display()
            );
        }
    } else {
        assert_eq!(bytes(&out), bytes(&direct), "{arguments:?}");
    }
}

#[test]
fn time_tracks_fragments_and_thumbnails_round_trip() {
    for command in [
        "cut talk.mp4 edit.mp4 --from 1.000000001 --to 1.9",
        "remux talk.mkv new.mp4 --fragments 0.5",
        "extract talk.mp4 new.ts --video",
        "extract talk.frag.mp4 new.mkv --track 0 --track 1",
        "hls talk.mp4 stream --track 1 --track 0 --segment-duration 0.501",
        "hls talk.mp4 stream --video --mpeg-ts --segment-duration 1",
        "dash talk.mp4 stream --video --segment-duration 1",
        "dash talk.frag.mp4 stream --track 0 --segment-duration 0",
        "thumbnail talk.mp4 frame.jpg --at 1 --keyframe --track 0 --width 60",
        "thumbnail photo.jpg frame.png --width 60 --height 55",
        "convert talk.flac out.wav --track 0 --from 0.1 --to 0.21",
        "convert talk.mp4 av.mp4 --video av1 --audio copy --quantizer 50 --key-interval 3 --audio-track 1 --track 0 --from 0.4 --to 0.6",
        "convert talk.mp4 new.mp4 --video-only h264 --to 0.12 --fragments 0.05",
        "convert talk.mp4 small.mp4 --video h264 --audio copy --width 81 --from 0.1 --to 0.25",
        "convert talk.mp4 odd.webm --video-only av1 --width 81 --to 0.2 --quantizer 0",
    ] {
        compare(&command.split(' ').collect::<Vec<_>>());
    }
}

#[test]
fn the_requested_width_and_the_encoded_width_can_differ() {
    let folder = folder(&["talk.mp4"]);
    let original = save(
        &folder,
        &[
            "convert",
            "talk.mp4",
            "small.mp4",
            "--video-only",
            "h264",
            "--to",
            "0.1",
            "--width",
            "81",
        ],
    );
    assert_eq!(original["request"]["task"]["width"], 81);
    let picture = &original["expected"]["result"]["tracks"][0]["setups"][0];
    assert_eq!(picture["width"], 80);
    assert_eq!(picture["height"], 46);
    for width in [json!(0), json!(1), json!(62), json!("81")] {
        let mut edited = original.clone();
        edited["request"]["task"]["width"] = width;
        let (out, error, status) = check(&folder, &edited, false);
        assert_ne!(status, Some(0), "{edited}");
        assert_eq!(out, "");
        assert_ne!(error, "");
        assert!(!folder.path().join("small.mp4").exists());
    }
}

#[test]
fn omitting_a_width_is_distinct_from_serializing_null() {
    let folder = folder(&["talk.mp4"]);
    let mut plan = save(
        &folder,
        &[
            "convert",
            "talk.mp4",
            "original.mp4",
            "--video-only",
            "h264",
            "--to",
            "0.1",
        ],
    );
    assert!(plan["request"]["task"].get("width").is_none());
    assert_eq!(check(&folder, &plan, true).2, Some(0));
    plan["request"]["task"]["width"] = Value::Null;
    let (out, error, status) = check(&folder, &plan, false);
    assert_ne!(status, Some(0));
    assert_eq!(out, "");
    assert!(error.contains("incomplete plan options"), "{error}");
    assert!(!folder.path().join("original.mp4").exists());
}

#[test]
fn elementary_output_keeps_non_option_names_and_refuses_to_replace_a_file() {
    let folder = folder(&[]);
    fs::write(folder.path().join("in.ts"), elementary_sample()).unwrap();
    let name = "clip $(unused) & file.h264";
    let saved = save(
        &folder,
        &["extract", "in.ts", name, "--track", "0", "--elementary"],
    );
    assert_eq!(check(&folder, &saved, false).2, Some(0));
    let path = folder.path().join(name);
    assert_eq!(fs::read(&path).unwrap(), [0, 0, 0, 1, 9, 0xf0]);
    fs::write(&path, b"someone else's file").unwrap();
    let (out, err, code) = check(&folder, &saved, false);
    assert_eq!(code, Some(1));
    assert_eq!(out, "");
    assert!(err.contains("exists"), "{err}");
    assert_eq!(fs::read(path).unwrap(), b"someone else's file");
}

#[test]
fn same_length_change_even_outside_the_tracks_refuses_to_publish() {
    let folder = folder(&["talk.mp4"]);
    let saved = save(&folder, &["remux", "talk.mp4", "new.mkv"]);
    let path = folder.path().join("talk.mp4");
    let mut file = fs::read(&path).unwrap();

    // The final byte belongs to an ignored udta box.
    *file.last_mut().unwrap() ^= 1;
    fs::write(path, file).unwrap();
    let changed = save(&folder, &["remux", "talk.mp4", "new.mkv"]);
    assert_eq!(changed["expected"], saved["expected"]);
    assert_ne!(changed["source"]["sha256"], saved["source"]["sha256"]);
    for dry in [true, false] {
        let (out, error, code) = check(&folder, &saved, dry);
        assert_eq!(code, Some(1));
        assert_eq!(out, "");
        assert!(error.contains("SHA-256"), "{error}");
        assert!(!folder.path().join("new.mkv").exists());
    }
}

#[test]
fn an_altered_segment_end_or_warning_keeps_the_whole_directory_unpublished() {
    let folder = folder(&["talk.mp4"]);
    let original = save(
        &folder,
        &[
            "hls",
            "talk.mp4",
            "vod",
            "--mpeg-ts",
            "--video",
            "--segment-duration",
            "1",
        ],
    );
    for change in [
        "/expected/segments/0/end/ticks",
        "/expected/media/caveats/2/pts",
        "/expected/segments/1/bytes/start",
    ] {
        let mut saved = original.clone();
        let value = saved.pointer_mut(change).unwrap();
        *value = json!(value.as_u64().unwrap() + 1);
        let (out, error, status) = check(&folder, &saved, false);
        assert_eq!(status, Some(1));
        assert_eq!(out, "");
        assert!(error.contains("planned output"), "{error}");
        assert!(!folder.path().join("vod").exists());
    }
}

#[test]
fn malformed_requests_and_invalid_media_options_do_not_write() {
    let folder = folder(&["talk.mp4"]);
    let valid = save(
        &folder,
        &[
            "convert",
            "talk.mp4",
            "new.mp4",
            "--video-only",
            "h264",
            "--to",
            "0.1",
        ],
    );
    for (pointer, invalid) in [
        ("/version", json!(2)),
        ("/request/input", json!("talk.mp4")),
        ("/request/destination", json!("-")),
        ("/request/task/action", json!("run")),
        ("/request/task/codec", json!("\u{202e}bogus")),
        ("/request/task/quantizer", json!(52)),
        ("/request/task/key_interval", json!(0)),
        ("/request/task/copy_audio", json!({"numbers":[]})),
        ("/request/task/time/to/nanos", json!(1_000_000_000)),
        ("/source/sha256", json!("short")),
        ("/problem", json!("surprise")),
    ] {
        let mut plan = valid.clone();
        *plan.pointer_mut(pointer).unwrap() = invalid;
        let (out, error, status) = check(&folder, &plan, false);
        assert_eq!(out, "", "{pointer}");
        assert!(!error.contains('\u{202e}'), "{error:?}");
        assert_ne!(status, Some(0), "{pointer}");
        assert!(!folder.path().join("new.mp4").exists());
    }
    let mut extra = valid.clone();
    extra["request"]["task"]["executable"] = json!("unknown");
    assert_eq!(check(&folder, &extra, false).2, Some(1));
    let mut missing = valid;
    missing["request"]["task"]
        .as_object_mut()
        .unwrap()
        .remove("fragments");
    assert_eq!(check(&folder, &missing, false).2, Some(1));
    assert!(!folder.path().join("new.mp4").exists());
}

#[test]
fn duplicate_instructions_malformed_json_and_oversize_plans_are_rejected() {
    let folder = folder(&["talk.mp4"]);
    let saved = save(&folder, &["remux", "talk.mp4", "new.mkv"]);
    let path = folder.path().join("invalid.json");
    let command = ["run", "invalid.json"];
    let repeated = saved
        .to_string()
        .replace("\"action\":", "\"action\":\"remux\",\"action\":");
    for json in [repeated, format!("{saved} trailing"), String::from("{")] {
        fs::write(&path, json).unwrap();
        let (out, error, code) = run_in(&folder, &command);
        assert_eq!(code, Some(1), "{error}");
        assert_eq!(out, "");
        assert!(error.contains("invalid JSON plan"), "{error}");
    }
    File::create(path)
        .unwrap()
        .set_len(16 * 1024 * 1024 + 1)
        .unwrap();
    let (out, error, code) = run_in(&folder, &command);
    assert_eq!(code, Some(1));
    assert_eq!(out, "");
    assert!(error.contains("16 MiB"), "{error}");
    assert!(!folder.path().join("new.mkv").exists());
}

#[test]
fn replay_keeps_a_recoverable_result_and_the_failure_status() {
    let folder = folder(&["photo.jpg"]);
    let photo = folder.path().join("photo.jpg");
    let image = fs::read(&photo).unwrap();
    fs::write(photo, &image[..image.len() * 3 / 4]).unwrap();
    let saved = save(&folder, &["thumbnail", "photo.jpg", "partial.png"]);
    assert_eq!(check(&folder, &saved, true).2, Some(0));
    assert!(!folder.path().join("partial.png").exists());
    let (out, error, code) = check(&folder, &saved, false);
    assert_eq!(code, Some(1));
    assert!(out.contains("damaged picture"));
    assert!(error.contains(saved["problem"].as_str().unwrap()));
    assert!(folder.path().join("partial.png").exists());
}

#[cfg(unix)]
#[test]
fn appending_stdout_to_the_plan_or_a_hard_link_is_refused_before_publication() {
    let folder = folder(&["talk.mp4"]);
    let saved = save(&folder, &["remux", "talk.mp4", "new.mkv"]);
    let path = folder.path().join("job.json");
    let alias = folder.path().join("same");
    let bytes = serde_json::to_vec(&saved).unwrap();
    fs::write(&path, &bytes).unwrap();
    fs::hard_link(&path, &alias).unwrap();
    for name in [&path, &alias] {
        for flags in [&[][..], &["--plan"][..]] {
            let file = fs::OpenOptions::new().append(true).open(name).unwrap();
            let output = super::rmedia(&["run", "job.json"])
                .args(flags)
                .current_dir(folder.path())
                .stdout(file)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1));
            assert!(
                String::from_utf8(output.stderr)
                    .unwrap()
                    .contains("saved plan")
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert!(!folder.path().join("new.mkv").exists());
        }
    }
}

#[test]
fn outcome_keys_are_unique_even_in_nested_arrays_and_after_unescaping() {
    let folder = folder(&["talk.mp4"]);
    let plan = save(&folder, &["remux", "talk.mp4", "new.mkv"]).to_string();
    for (name, shadow) in [
        ("caveats", r#""caveats":[],"#),
        ("message", r#""mess\u0061ge":"false","#),
        ("size", r#""size":0,"#),
    ] {
        let key = format!("\"{name}\":");
        let duplicate = plan.replacen(&key, &format!("{shadow}{key}"), 1);
        assert_ne!(plan, duplicate);
        fs::write(folder.path().join("plan.json"), duplicate).unwrap();
        let (out, error, code) = run_in(&folder, &["run", "plan.json"]);
        assert_eq!(code, Some(1), "{error}");
        assert_eq!(out, "");
        assert!(error.contains("duplicate field"), "{error}");
        assert!(!folder.path().join("new.mkv").exists());
    }
}

#[test]
fn replay_needs_file_names_and_rejects_excessive_track_lists() {
    let folder = folder(&["talk.mp4"]);
    let original = save(
        &folder,
        &["extract", "talk.mp4", "video.mp4", "--track", "0"],
    );
    for suffix in ["/.", "/"] {
        let mut plan = original.clone();
        plan["request"]["destination"] = json!(format!(
            "{}{suffix}",
            plan["request"]["destination"].as_str().unwrap()
        ));
        assert_ne!(check(&folder, &plan, true).2, Some(0));
    }
    let mut plan = original;
    plan["request"]["task"]["tracks"]["numbers"] = json!(vec![0; 4097]);
    let (out, error, status) = check(&folder, &plan, false);
    assert_eq!(status, Some(1));
    assert_eq!(out, "");
    assert!(error.contains("4096"), "{error}");
    assert!(!folder.path().join("video.mp4").exists());
}

#[test]
fn positional_arrays_cannot_replace_named_fields() {
    let folder = folder(&["talk.mp4"]);
    let plan = save(&folder, &["remux", "talk.mp4", "new.mkv"]);
    let mut wrong = plan.clone();
    wrong["source"] = json!([plan["source"]["bytes"], plan["source"]["sha256"]]);
    assert_eq!(check(&folder, &wrong, true).2, Some(1));
    let mut wrong = plan;
    wrong["expected"]["segments"] = Value::Null;
    assert_eq!(check(&folder, &wrong, true).2, Some(1));
    let plan = save(&folder, &["hls", "talk.mp4", "vod"]);
    for (key, a, b) in [
        ("", "bytes", "end"),
        ("/end", "ticks", "ticks_per_second"),
        ("/bytes", "start", "end"),
    ] {
        let mut wrong = plan.clone();
        let pair = wrong
            .pointer_mut(&format!("/expected/segments/0{key}"))
            .unwrap();
        *pair = json!([pair[a], pair[b]]);
        assert_eq!(check(&folder, &wrong, true).2, Some(1), "{key}");
    }
}

#[cfg(unix)]
#[test]
fn errors_must_not_be_appended_to_the_source_plan_or_existing_destination() {
    let folder = folder(&["talk.mp4"]);
    let saved = save(&folder, &["remux", "talk.mp4", "new.mkv"]);
    let path = folder.path().join("job.json");
    let destination = folder.path().join("new.mkv");
    fs::write(&destination, b"occupied").unwrap();
    fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    for flags in [&[][..], &["--plan"][..]] {
        let output = super::rmedia(&["run", "job.json"])
            .args(flags)
            .current_dir(folder.path())
            .stdout(
                fs::OpenOptions::new()
                    .append(true)
                    .open(&destination)
                    .unwrap(),
            )
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .contains("destination")
        );
        assert_eq!(fs::read(&destination).unwrap(), b"occupied");
    }
    let mut invalid = saved.clone();
    invalid["source"]["sha256"] = json!("short");
    let mut excessive = saved.clone();
    excessive["expected"]["tracks"] = json!(vec![0; 4097]);
    for plan in [saved, invalid, excessive] {
        fs::write(&path, serde_json::to_vec(&plan).unwrap()).unwrap();
        for name in ["job.json", "talk.mp4", "new.mkv"] {
            let original = folder.path().join(name);
            let bytes = fs::read(&original).unwrap();
            let alias = original.with_extension("alias");
            if !alias.exists() {
                fs::hard_link(original, &alias).unwrap();
            }
            for flags in [&[][..], &["--plan"][..]] {
                for both in [true, false] {
                    let file = fs::OpenOptions::new().append(true).open(&alias).unwrap();
                    let mut command = super::rmedia(&["run", "job.json"]);
                    if both {
                        command.stdout(file.try_clone().unwrap());
                    }
                    let output = command
                        .current_dir(folder.path())
                        .args(flags)
                        .stderr(file)
                        .output()
                        .unwrap();
                    assert_eq!(output.status.code(), Some(1));
                    assert_eq!(output.stdout, b"");
                    assert_eq!(fs::read(&alias).unwrap(), bytes);
                    assert_eq!(fs::read(&destination).unwrap(), b"occupied");
                }
            }
        }
    }
}

#[test]
fn excessive_track_counts_stop_before_parsing_the_rest_of_the_document() {
    let folder = folder(&[]);
    for prefix in [
        r#"{"request":{"task":{"tracks":{"numbers":["#,
        r#"{"expected":{"tracks":["#,
        r#"{"expected":{"media":{"tracks":["#,
    ] {
        let mut text = String::from(prefix);
        text.push_str(&"0,".repeat(4097));
        text.push_str("bad input");
        fs::write(folder.path().join("job.json"), text).unwrap();
        let (out, error, code) = run_in(&folder, &["run", "job.json"]);
        assert_eq!(code, Some(1));
        assert_eq!(out, "");
        assert!(error.contains("4096"), "{error}");
    }
}

#[test]
fn the_planned_file_cannot_claim_more_tracks_than_the_reader_supports() {
    let folder = folder(&[]);
    for prefix in [
        r#"{"expected":{"result":{"tracks":["#,
        r#"{"expected":{"media":{"result":{"tracks":["#,
        r#"{"expected":{"hidden":["#,
        r#"{"expected":{"media":{"hidden":["#,
    ] {
        let text = format!("{prefix}{}bad input", "{},".repeat(4097));
        fs::write(folder.path().join("job.json"), text).unwrap();
        let (out, error, code) = run_in(&folder, &["run", "job.json"]);
        assert_eq!(code, Some(1));
        assert_eq!(out, "");
        assert!(error.contains("4096"), "{error}");
    }
}

#[cfg(unix)]
#[test]
fn a_later_error_cannot_discard_an_already_named_source() {
    let folder = folder(&["talk.mp4"]);
    let plan = save(&folder, &["remux", "talk.mp4", "new.mkv"]);
    let source = folder.path().join("talk.mp4");
    let bytes = fs::read(&source).unwrap();
    let input = &plan["request"]["input"];
    let mut large = plan.to_string();
    large.pop();
    large.push_str(&" ".repeat((16 << 20) + 1 - large.len()));
    large.push('}');
    for json in [
        large,
        format!(r#"{{"request":{{"input":{input},"destination":2}}}}"#),
        format!(r#"{{"request":{{"destination":2,"input":{input}}}}}"#),
        format!(r#"{{"request":{{"destination":1e400,"input":{input}}}}}"#),
        format!(r#"{{"request":{{"input":{input},"task":"#),
    ] {
        fs::write(folder.path().join("job.json"), json).unwrap();
        for flags in [&[][..], &["--plan"][..]] {
            let output = super::rmedia(&["run", "job.json"])
                .args(flags)
                .current_dir(folder.path())
                .stderr(fs::OpenOptions::new().append(true).open(&source).unwrap())
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1));
            assert_eq!(output.stdout, b"");
            assert_eq!(fs::read(&source).unwrap(), bytes);
            assert!(!folder.path().join("new.mkv").exists());
        }
    }
}

#[test]
fn streaming_comparison_requires_exact_types_fields_and_array_lengths() {
    let folder = folder(&["talk.mp4"]);
    let valid = save(
        &folder,
        &["hls", "talk.mp4", "vod", "--segment-duration", "0.5"],
    );
    let mut shorter = valid.clone();
    shorter["expected"]["segments"]
        .as_array_mut()
        .unwrap()
        .pop();
    let mut longer = valid.clone();
    longer["expected"]["segments"]
        .as_array_mut()
        .unwrap()
        .push(valid["expected"]["segments"][0].clone());
    let mut extra = valid.clone();
    extra["expected"]["segments"][0]["bytes"]["unexpected"] = Value::Null;
    let mut missing = valid.clone();
    missing["expected"]["media"]["result"]
        .as_object_mut()
        .unwrap()
        .remove("path");
    let mut float = valid.clone();
    float["expected"]["media"]["result"]["size"] = json!(
        valid["expected"]["media"]["result"]["size"]
            .as_f64()
            .unwrap()
    );
    let mut added = valid.clone();
    added["expected"]["media"]["caveats"]
        .as_array_mut()
        .unwrap()
        .push(json!({}));
    for wrong in [shorter, longer, extra, missing, float, added] {
        assert_ne!(wrong, valid);
        let (out, error, status) = check(&folder, &wrong, false);
        assert_eq!(status, Some(1));
        assert_eq!(out, "");
        assert!(error.contains("planned output"), "{error}");
        assert!(!folder.path().join("vod").exists());
    }
}

#[test]
fn reject_wide_objects_and_excessive_options_before_building_the_job() {
    let folder = folder(&["talk.mp4"]);
    let plan = save(&folder, &["remux", "talk.mp4", "out.mkv"]);
    for field in ["request", "expected"] {
        let mut wrong = plan.clone();
        for i in 0..65 {
            wrong[field][i.to_string()] = Value::Null;
        }
        let (_, error, code) = check(&folder, &wrong, false);
        assert_eq!(code, Some(1));
        assert!(error.contains("too many fields"), "{error}");
        assert!(!folder.path().join("out.mkv").exists());
    }
}

#[cfg(unix)]
#[test]
fn diagnostics_to_files_require_identifiable_independent_paths() {
    let folder = folder(&["talk.mp4"]);
    let mut plan = save(&folder, &["remux", "talk.mp4", "new.mkv"]);
    let destination = folder.path().join("new.mkv");
    fs::write(&destination, b"keep").unwrap();
    let path = folder.path().join("job.json");
    let log = folder.path().join("log");
    let run_with_errors = |errors: &Path| {
        let output = super::rmedia(&["run", "job.json"])
            .current_dir(folder.path())
            .stderr(
                fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(errors)
                    .unwrap(),
            )
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(output.stdout, b"");
    };
    // If the plan itself cannot be read, neither request path is known.
    run_with_errors(&destination);
    assert_eq!(fs::read(&destination).unwrap(), b"keep");
    let (_, error, status) = run_in(&folder, &["run", "job.json"]);
    assert_eq!(status, Some(1));
    assert_ne!(error, "");

    let name = &plan["request"]["destination"];
    fs::write(
        &path,
        format!(r#"{{"request":{{"input":1e400,"destination":{name}}}}}"#),
    )
    .unwrap();
    run_with_errors(&destination);
    assert_eq!(fs::read(&destination).unwrap(), b"keep");
    run_with_errors(&log);
    assert_eq!(fs::read(&log).unwrap(), b"");
    assert!(
        run_in(&folder, &["run", "job.json"])
            .1
            .contains("invalid JSON plan")
    );

    // Identifiable but rejected plans can still be diagnosed to a log.
    plan["source"]["sha256"] = json!("short");
    fs::write(&path, plan.to_string()).unwrap();
    run_with_errors(&log);
    assert!(fs::read_to_string(log).unwrap().contains("SHA-256"));
}

#[test]
fn dash_recomputes_the_xml_the_offsets_and_every_segment_before_publishing() {
    let folder = folder(&["talk.frag.mp4"]);
    let plan = save(
        &folder,
        &[
            "dash",
            "talk.frag.mp4",
            "episode",
            "--track",
            "0",
            "--segment-duration",
            "1",
        ],
    );
    let task = &plan["request"]["task"];
    assert_eq!(
        task,
        &json!({
            "action": "dash",
            "tracks": {"numbers": [0]},
            "segment_duration": {"secs": 1, "nanos": 0}
        })
    );
    let expected = &plan["expected"];
    assert_eq!(
        expected["segments"][1]["end"],
        json!({"ticks": 60060, "ticks_per_second": 30000})
    );
    assert_eq!(expected["presentation_time_offset"], 2002);
    assert_eq!(expected["media"]["tracks"], json!([0]));
    assert_eq!(expected["bandwidth"], 25_887);
    assert!(
        expected["manifest"]
            .as_str()
            .unwrap()
            .contains(r#"media="$Number$.m4s""#)
    );
    for (field, change) in [
        ("/expected/manifest", json!("<MPD/>")),
        ("/expected/presentation_time_offset", json!(2001)),
        ("/expected/initialization/end", json!(0)),
        ("/expected/segments/1/end/ticks", json!(60059)),
        ("/expected/segments/1/bytes/start", json!(0)),
        ("/request/task/tracks", json!({"numbers":[0,0]})),
        ("/request/task/tracks", json!("subtitles")),
    ] {
        let mut altered = plan.clone();
        *altered.pointer_mut(field).unwrap() = change;
        for dry in [true, false] {
            if !dry && !media::DashPlan::DIRECTORY_OUTPUT {
                continue;
            }
            let (out, err, code) = check(&folder, &altered, dry);
            assert_ne!(code, Some(0), "{field}: {err}");
            assert_eq!(out, "");
            assert!(!folder.path().join("episode").exists());
        }
    }
    assert_eq!(check(&folder, &plan, true).2, Some(0));
    if media::DashPlan::DIRECTORY_OUTPUT {
        assert_eq!(check(&folder, &plan, false).2, Some(0));
        let mpd = fs::read_to_string(folder.path().join("episode/index.mpd")).unwrap();
        assert_eq!(expected["manifest"], mpd);
    }
}

#[test]
fn dash_replays_audio_alone_or_paired_with_exact_coded_and_audible_times() {
    for (flags, paired) in [
        (&[][..], true),
        (&["--track", "1", "--track", "0"], true),
        (&["--audio"], false),
    ] {
        let folder = folder(&["talk.mp4"]);
        let mut args = vec!["dash", "talk.mp4", "show", "--segment-duration", "1"];
        args.extend(flags);
        let plan = save(&folder, &args);
        let expected = &plan["expected"];
        let audio = &expected["audio"];
        assert_eq!(expected.get("media").is_some(), paired);
        assert_eq!(audio["media"]["tracks"], json!([1]));
        assert_eq!(audio["first_timestamp"], if paired { 2184 } else { 0 });
        assert_eq!(
            audio["presentation_time_offset"],
            if paired { 3208 } else { 1024 }
        );
        assert_eq!(
            audio["playback_span"],
            json!({"ticks":96_000,"ticks_per_second":48_000})
        );
        assert_eq!(audio["segments"][1]["end"]["ticks"], 97_024);
        assert_eq!(
            audio["segments"][0]["bytes"]["start"],
            audio["initialization"]["end"]
        );

        for (field, change) in [
            ("/expected/audio/first_timestamp", json!(7)),
            ("/expected/audio/presentation_time_offset", json!(1)),
            ("/expected/audio/playback_span/ticks", json!(96_001)),
            ("/expected/audio/segments/1/end/ticks", json!(97_023)),
            ("/expected/audio/segments/1/bytes/end", json!(0)),
            ("/expected/audio/media/tracks", json!([0])),
            ("/expected/audio/segments/0/end", json!([49_152, 48_000])),
            ("/expected/audio/bandwidth", json!(1)),
            ("/request/task/tracks", json!({"numbers":[1,0,1]})),
        ] {
            let mut altered = plan.clone();
            *altered.pointer_mut(field).unwrap() = change;
            let (out, err, code) = check(&folder, &altered, !media::DashPlan::DIRECTORY_OUTPUT);
            assert_ne!(code, Some(0), "{field}: {err}");
            assert_eq!(out, "");
            assert!(!folder.path().join("show").exists());
        }
        let (out, err, status) = check(&folder, &plan, true);
        assert_eq!(status, Some(0), "{err}");
        assert!(out.contains("audio-init.mp4"));
        assert!(!folder.path().join("show").exists());
        if media::DashPlan::DIRECTORY_OUTPUT {
            assert_eq!(check(&folder, &plan, false).2, Some(0));
            let mpd = fs::read_to_string(folder.path().join("show/index.mpd")).unwrap();
            assert_eq!(expected["manifest"], mpd);
            assert!(folder.path().join("show/audio-2.m4s").is_file());
        }
    }
}

#[test]
fn subtitle_export_replays_only_the_requested_clock_and_byte_count() {
    let dir = folder(&[]);
    fs::write(dir.path().join("lecture.mkv"), super::subtitle::sample()).unwrap();
    let whole = save(
        &dir,
        &["extract", "lecture.mkv", "notes.srt", "--subtitles"],
    );
    assert!(whole["request"]["task"].get("time").is_none());
    assert_eq!(whole["expected"]["cues"], 3);
    assert_eq!(check(&dir, &whole, true).2, Some(0));
    let saved = save(
        &dir,
        &[
            "extract",
            "lecture.mkv",
            "notes.vtt",
            "--track",
            "0",
            "--from",
            "0.5",
            "--to",
            "1.75",
        ],
    );
    let file = dir.path().join("notes.vtt");
    assert_eq!(
        saved["request"]["task"]["time"]["from"],
        json!({"secs": 0,"nanos": 500_000_000})
    );
    assert_eq!(
        saved["expected"],
        json!({
            "track":0, "format":"WebVTT", "bytes":105, "cues":2,
            "first":{"secs":0, "nanos":0}, "end":{"secs":1, "nanos":250_000_000},
        })
    );
    for (path, changed) in [
        ("/expected/bytes", json!(104)),
        ("/request/task/time", Value::Null),
        ("/request/task/time/from", Value::Null),
    ] {
        let mut wrong = saved.clone();
        *wrong.pointer_mut(path).unwrap() = changed;
        assert_ne!(check(&dir, &wrong, false).2, Some(0), "{path}");
        assert!(!file.exists());
    }
    let dry = check(&dir, &saved, true);
    assert_eq!(dry.2, Some(0), "{dry:?}");
    assert!(!file.exists());
    assert_eq!(check(&dir, &saved, false), dry);
    assert_eq!(fs::read_to_string(file).unwrap(), super::subtitle::CLIPPED);
}
