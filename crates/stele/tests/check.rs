//! `stele check` gives the same report as the manual sequence it replaces:
//! `stele code evidence`, `stele code checker` and `stele spec check`.

#![allow(clippy::doc_markdown)] // Example tags name catalog IDs, not code.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn stele(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stele"))
        .args(args)
        .output()
        .expect("run stele")
}

/// A validated Rust snapshot with verified calls, from the topology tests.
fn snapshot() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../codemap-topology/tests/fixtures/rust.json")
}

/// The report of the manual steps, and what projecting the evidence said.
fn manual(checker: &str, snapshot: &Path, json: bool) -> (Output, String) {
    let directory = tempfile::tempdir().expect("tempdir");
    let evidence = directory.path().join("evidence.stele");
    let rules = directory.path().join(format!("{checker}.stele"));
    let projected = stele(&[
        "code",
        "evidence",
        "--file",
        snapshot.to_str().unwrap(),
        "--checker",
        checker,
        "--out",
        evidence.to_str().unwrap(),
    ]);
    assert!(projected.status.success(), "{projected:?}");
    let printed = stele(&["code", "checker", checker, "--out", rules.to_str().unwrap()]);
    assert!(printed.status.success(), "{printed:?}");
    let mut args = vec![
        "spec",
        "check",
        rules.to_str().unwrap(),
        evidence.to_str().unwrap(),
    ];
    if json {
        args.push("--json");
    }
    let notes = String::from_utf8(projected.stderr).expect("UTF-8 output");
    (stele(&args), notes)
}

/// The fixture with its report changed, written where `stele` can read it.
fn altered(change: impl FnOnce(&mut serde_json::Value)) -> tempfile::NamedTempFile {
    let text = std::fs::read_to_string(snapshot()).expect("read fixture");
    let mut value = serde_json::from_str(&text).expect("JSON snapshot");
    change(&mut value);
    let file = tempfile::NamedTempFile::new().expect("create file");
    let changed: codemap_graph::Snapshot = serde_json::from_value(value).expect("snapshot");
    let text = serde_json::to_string(&changed.sealed()).expect("serialize");
    std::fs::write(file.path(), text).expect("write snapshot");
    file
}

fn check(checker: &str, snapshot: &Path, more: &[&str]) -> (Option<i32>, String, String) {
    let mut args = vec!["check", checker, "--snapshot", snapshot.to_str().unwrap()];
    args.extend(more);
    let output = stele(&args);
    (
        output.status.code(),
        String::from_utf8(output.stdout).expect("UTF-8 output"),
        String::from_utf8(output.stderr).expect("UTF-8 output"),
    )
}

/// intent: example check_equals_manual_steps exemplifies check_matches_manual_steps on cli
#[test]
fn one_step_matches_the_manual_sequence_byte_for_byte() {
    let snapshot = snapshot();
    for checker in ["architecture", "symbols"] {
        for json in [false, true] {
            let (expected, notes) = manual(checker, &snapshot, json);
            let mut args = vec!["check", checker, "--snapshot", snapshot.to_str().unwrap()];
            if json {
                args.push("--json");
            }
            let actual = stele(&args);
            assert_eq!(actual.status.code(), expected.status.code(), "{checker}");
            assert_eq!(actual.stdout, expected.stdout, "{checker} json={json}");
            let said = String::from_utf8(actual.stderr).expect("UTF-8 output");
            assert!(!said.is_empty(), "{checker} json={json}");
            assert!(notes.starts_with(&said), "{notes}\n{said}");
        }
    }
}

/// intent: example check_open_claim_exits_one exemplifies exit_status_contract on cli
#[test]
fn an_open_expectation_exits_one_and_names_it() {
    let snapshot = snapshot();
    let output = stele(&["check", "symbols", "--snapshot", snapshot.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains("[FAIL] coverage_is_admitted"), "{report}");
}

#[test]
fn a_claim_about_absent_calls_is_listed_only_when_the_call_graph_is_admitted() {
    let snapshot = snapshot();
    for (checker, claims) in [
        ("symbols", &["no_observed_unreached_symbols"][..]),
        (
            "architecture",
            &[
                "no_observed_test_only_production_files",
                "no_observed_unreferenced_production_files",
            ],
        ),
    ] {
        for json in [&[][..], &["--json"]] {
            let (status, report, notes) = check(checker, &snapshot, json);
            assert_eq!(status, Some(1), "{report}");
            assert!(report.contains("coverage_is_admitted"), "{report}");
            for claim in claims {
                assert!(!report.contains(claim), "{report}");
            }
            assert!(notes.contains("where the minimum is 1000"), "{notes}");
            assert!(!notes.contains("no --min-call-coverage"), "{notes}");

            let lowered = [&["--min-call-coverage-per-mille", "0"], json].concat();
            let (_, report, notes) = check(checker, &snapshot, &lowered);
            for claim in claims {
                assert!(report.contains(claim), "{report}");
            }
            assert_eq!(notes, "");
        }
    }
}

#[test]
fn a_parse_error_is_named_as_beyond_any_threshold() {
    let snapshot = altered(|snapshot| {
        let file = snapshot["files"][0]["rel_path"].clone();
        let file = file.as_str().expect("a path");
        snapshot["report"]["parse_errors"] = 1.into();
        snapshot["report"]["parse_error_files"] = serde_json::json!({ file: 1 });
    });
    let (status, report, notes) = check(
        "symbols",
        snapshot.path(),
        &["--min-call-coverage-per-mille", "0"],
    );
    assert_eq!(status, Some(1), "{report}{notes}");
    assert!(
        !report.contains("no_observed_unreached_symbols"),
        "{report}"
    );
    assert!(notes.contains("parse errors: 1 (src/"), "{notes}");
    assert!(
        notes.contains("no --min-call-coverage-per-mille value admits it"),
        "{notes}"
    );
}

/// intent: example check_error_exits_two exemplifies exit_status_contract on cli
#[test]
fn errors_exit_two_with_the_reason() {
    let snapshot = snapshot();
    let output = stele(&[
        "check",
        "hotspots",
        "--snapshot",
        snapshot.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("stele check: "));

    let not_a_repository = tempfile::tempdir().expect("tempdir");
    let output = stele(&[
        "check",
        "symbols",
        "--path",
        not_a_repository.path().to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("stele check: "));
}

/// intent: example check_refuses_without_resolver exemplifies missing_resolver_refuses on cli
#[test]
fn a_check_that_needs_calls_refuses_without_the_resolver() {
    let repository = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(repository.path().join("src")).unwrap();
    std::fs::write(
        repository.path().join("Cargo.toml"),
        "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        repository.path().join("src/lib.rs"),
        "pub fn answer() -> u32 {\n    42\n}\n",
    )
    .unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.email=stele@example.com",
            "-c",
            "user.name=stele",
            "commit",
            "-qm",
            "start",
        ],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(repository.path())
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?}");
    }

    // A PATH without the toolchain, so no rust-analyzer can be found
    // whether or not this machine has one installed.
    let output = Command::new(env!("CARGO_BIN_EXE_stele"))
        .args(["check", "symbols", "--path"])
        .arg(repository.path())
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("run stele");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("stele check: "), "{stderr}");
    assert!(
        stderr.contains("rust-analyzer is not available"),
        "{stderr}"
    );
}

#[test]
fn it_needs_exactly_one_source_of_facts() {
    assert_eq!(stele(&["check", "symbols"]).status.code(), Some(2));
    let snapshot = snapshot();
    let both = stele(&[
        "check",
        "symbols",
        "--path",
        ".",
        "--snapshot",
        snapshot.to_str().unwrap(),
    ]);
    assert_eq!(both.status.code(), Some(2));
}
