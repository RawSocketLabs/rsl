//! Drive the real CLI against disposable repositories, without touching the checkout.
#![cfg(feature = "publisher")]
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init(root: &Path) {
    git(root, &["init", "-q"]);
    for (key, fallback) in [
        ("user.name", "Fixture"),
        ("user.email", "fixture@example.invalid"),
    ] {
        let result = Command::new("git")
            .args(["config", "--get", key])
            .output()
            .unwrap();
        let value = if result.status.success() {
            std::str::from_utf8(&result.stdout).unwrap().trim()
        } else {
            fallback
        };
        git(root, &["config", "--local", key, value]);
    }
}

fn commit(root: &Path) {
    git(root, &["add", "contracts"]);
    git(root, &["commit", "-qm", "test: freeze history"]);
}

fn cli(root: &Path, args: &[&str], code: i32) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_contract"))
        .current_dir(root)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let report = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(code), "{report}");
    assert!(report.starts_with(&format!("{{\"status\":{code},")));
    report
}

const CHECK: &[&str] = &["check", "--base", "HEAD", "--publish"];

#[test]
fn publication_and_tamper_detection() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init(root);
    cli(root, CHECK, 2);
    let contracts = root.join("contracts");
    fs::create_dir(&contracts).unwrap();
    fs::write(root.join("seed"), "initial").unwrap();
    git(root, &["add", "seed"]);
    commit(root);
    assert!(cli(root, &["check", "--base", "HEAD"], 0).contains("unpublished"));
    cli(root, CHECK, 2);
    for d in contract_fixture::catalog() {
        let (name, version) = (d.name, d.version);
        cli(root, &["snapshot", name], 0);
        cli(root, &["snapshot", name], 2);
        fs::write(
            contracts.join(name).join("support.toml"),
            format!("supported = [{version}]\n"),
        )
        .unwrap();
    }
    let report = cli(root, CHECK, 0);
    assert!(report.contains("byte limit uncovered"));
    assert!(report.contains("Target v2: FromStr 6 examples checked"));
    assert!(report.contains("UserId: conversion behavior beyond declared bounds unverified"));
    assert!(report.contains("no wire formats covered"));
    commit(root);
    cli(root, CHECK, 0);
    git(root, &["diff", "--exit-code"]);
    let event = contract_fixture::EventContract::descriptor();
    let path = contracts
        .join(event.name)
        .join(format!("v{}.json", event.version));
    let bytes = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        bytes.replacen("\"unsigned\":64", "\"unsigned\":128", 1),
    )
    .unwrap();
    assert!(cli(root, CHECK, 2).contains("frozen snapshot"));
    fs::write(&path, &bytes).unwrap();
    fs::rename(&contracts, root.join("absent")).unwrap();
    assert!(cli(root, CHECK, 2).contains("deleted"));
}

#[test]
fn incompatible_base_and_explicit_retirement() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init(root);
    let path = root.join("contracts/Interval");
    fs::create_dir_all(&path).unwrap();
    let policy = path.join("support.toml");
    let v2 = include_str!("../../../contracts/Interval/v2.json");
    fs::write(
        path.join("v1.json"),
        v2.replace("\"version\":2", "\"version\":1")
            .replace("ms", "s"),
    )
    .unwrap();
    fs::write(&policy, "supported = [1]").unwrap();
    commit(root);
    assert!(cli(root, &["check", "--base", "HEAD"], 1).contains("unit changed"));
    for d in contract_fixture::catalog() {
        let name = d.name;
        let versions = if name == "Interval" {
            format!("1,{}", d.version)
        } else {
            d.version.to_string()
        };
        cli(root, &["snapshot", name], 0);
        fs::write(
            root.join("contracts").join(name).join("support.toml"),
            format!("supported = [{versions}]"),
        )
        .unwrap();
    }
    assert!(cli(root, CHECK, 1).contains("unit changed"));
    fs::write(
        &policy,
        format!(
            "supported = [{}]",
            contract_fixture::DelayContract::descriptor().version
        ),
    )
    .unwrap();
    assert!(cli(root, CHECK, 2).contains("separate reviewed change"));
    fs::write(&policy, "supported = []").unwrap();
    git(root, &["add", "contracts/Interval/support.toml"]);
    git(root, &["commit", "-qm", "test: retire v1"]);
    fs::write(
        &policy,
        format!(
            "supported = [{}]",
            contract_fixture::DelayContract::descriptor().version
        ),
    )
    .unwrap();
    cli(root, CHECK, 0);
}

#[test]
fn assignment_consults_unpublished_base_and_preserves_ambiguous_input() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init(root);
    let path = root.join("types.rs");
    fs::write(&path, "enum State { #[variant(id = 3)] Count(u32) }").unwrap();
    git(root, &["add", "types.rs"]);
    git(root, &["commit", "-qm", "test: previous state"]);
    let args = ["assign", "types.rs", "State", "--base", "HEAD"];
    for source in [
        "enum State { Paused(u32) }",
        "\u{feff}enum State { Paused(u32) }",
        "#!/bin/rust\nenum State { Paused(u32) }",
    ] {
        fs::write(&path, source).unwrap();
        cli(root, &args, 2);
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
    }
    fs::write(
        &path,
        "enum State { #[variant(id = 3)] Count(u32), Paused }",
    )
    .unwrap();
    cli(root, &args, 0);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "enum State { #[variant(id = 3)] Count(u32), #[variant(id = 4)] Paused }"
    );
}

#[test]
fn reservations_are_shared_and_append_only() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init(root);
    fs::create_dir(root.join("contracts")).unwrap();
    let path = root.join("contracts/retired.txt");
    fs::write(&path, "Source 9\n").unwrap();
    commit(root);
    let check = ["check", "--base", "HEAD"];
    cli(root, &check, 0);
    fs::write(&path, "Source 9\nSource 1\n").unwrap();
    assert!(cli(root, &check, 1).contains("Source field 1: permanently reserved"));
    fs::write(&path, "Source 3\n").unwrap();
    assert!(cli(root, &check, 2).contains("append-only"));
}
