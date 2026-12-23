#![allow(clippy::doc_markdown)] // Example tags name catalog IDs, not code.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const UNAVAILABLE: &str =
    "calls: unavailable in a structural snapshot (whole-snapshot call sites: Observed 1)";
const REFUSAL: &str = "calls are unavailable in a structural snapshot (whole-snapshot call sites: Observed 1); a snapshot extracted with --calls required holds resolved calls";
const SEMANTIC: &str =
    "calls: semantic snapshot (whole-snapshot call sites: Candidate 1, Resolved 1)";

/// Run a query over the facts in `snapshot`, under the ID that matches them:
/// some tests edit the file by hand.
fn code(args: &[&str], snapshot: &Path) -> Output {
    let facts: codemap_graph::Snapshot =
        serde_json::from_slice(&std::fs::read(snapshot).expect("read snapshot")).expect("snapshot");
    let sealed = tempfile::NamedTempFile::new().expect("create file");
    std::fs::write(
        sealed.path(),
        codemap::to_json(&facts.sealed()).expect("serialize"),
    )
    .expect("write snapshot");
    Command::new(env!("CARGO_BIN_EXE_stele"))
        .arg("code")
        .args(args)
        .arg("--file")
        .arg(sealed.path())
        .output()
        .expect("run stele")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn answer(args: &[&str], snapshot: &Path) -> String {
    let output = code(args, snapshot);
    assert!(output.status.success(), "{args:?}: {}", stderr(&output));
    stdout(&output)
}

fn last_line(text: &str) -> &str {
    text.lines().last().unwrap_or_default()
}

fn signal_lines<'a>(out: &'a str, kind: &str) -> Vec<&'a str> {
    out.lines().filter(|line| line.contains(kind)).collect()
}

fn git(path: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(path)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
}

fn structural_entry_calls_work() -> (tempfile::TempDir, PathBuf) {
    extracted_entry_calls_work(&[])
}

fn extracted_entry_calls_work(flags: &[&str]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("src/lib.rs"),
        "pub fn entry() { work(); }\npub fn work() {}\n",
    )
    .unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "fixture@example.invalid"]);
    git(&repo, &["config", "user.name", "Synthetic fixture"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "base"]);
    let snapshot = dir.path().join("structural.json");
    let output = Command::new(env!("CARGO_BIN_EXE_stele"))
        .args(["code", "extract"])
        .args(flags)
        .arg("--path")
        .arg(&repo)
        .arg("--out")
        .arg(&snapshot)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    (dir, snapshot)
}

fn semantic_entry_calls_work() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../codemap-topology/tests/fixtures/rust.json")
}

fn without_symbols(snapshot: &Path) -> (tempfile::TempDir, PathBuf) {
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(snapshot).unwrap()).unwrap();
    let nodes = json["nodes"].as_array_mut().unwrap();
    nodes.retain(|node| node["kind"]["kind"] == "File");
    let files = nodes.len();
    json["edges"] = serde_json::json!([]);
    json["report"]["node_counts"] = serde_json::json!({ "file": files });
    json["report"]["edge_counts"] = serde_json::json!({});
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("without-symbols.json");
    std::fs::write(&path, json.to_string()).unwrap();
    (dir, path)
}

/// intent: example calls_only_queries_refuse_structural exemplifies queries_qualify_absence on cli
#[test]
fn calls_only_queries_refuse_on_a_structural_snapshot() {
    let (_dir, snapshot) = structural_entry_calls_work();
    for args in [
        &[
            "impact",
            "work",
            "--direction",
            "upstream",
            "--kinds",
            "calls",
        ][..],
        &["trace", "entry", "work", "--kinds", "calls"],
        &["cycles"],
    ] {
        let output = code(args, &snapshot);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert!(stderr(&output).contains(REFUSAL), "{args:?}: {output:?}");
        let out = stdout(&output);
        for absence in ["no path", "no transitive impact", "no cycles"] {
            assert!(!out.contains(absence), "{args:?}: {out}");
        }
    }
}

/// intent: example processes_refuses_structural exemplifies queries_qualify_absence on cli
#[test]
fn processes_refuses_on_a_structural_snapshot() {
    let (_dir, snapshot) = structural_entry_calls_work();
    let output = code(&["processes"], &snapshot);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let err = stderr(&output);
    assert!(err.contains(REFUSAL), "{err}");
    assert!(!err.contains("note:"), "{err}");
}

#[test]
fn semantic_processes_end_with_the_whole_snapshot_census() {
    let out = answer(&["processes"], &semantic_entry_calls_work());
    assert!(
        out.contains("entry rust:function:src/main.rs#entry (2 steps):"),
        "{out}"
    );
    assert_eq!(last_line(&out), SEMANTIC, "{out}");

    let (_dir, empty) = without_symbols(&semantic_entry_calls_work());
    let out = answer(&["processes"], &empty);
    assert!(out.starts_with("no processes detected"), "{out}");
    assert_eq!(last_line(&out), SEMANTIC, "{out}");
}

/// intent: example exploration_answers_end_with_calls_line exemplifies queries_qualify_absence on cli
#[test]
fn exploration_answers_end_with_the_calls_line() {
    let (_dir, structural) = structural_entry_calls_work();
    for (snapshot, calls) in [
        (structural, UNAVAILABLE),
        (semantic_entry_calls_work(), SEMANTIC),
    ] {
        for (command, heading) in [
            (&["hotspots"][..], "hotspots (non-authoritative"),
            (
                &["refactor", "--god-size", "1"],
                "refactor signals (non-authoritative)",
            ),
            (&["clusters"], "clusters (non-authoritative"),
        ] {
            let out = answer(command, &snapshot);
            assert!(out.starts_with(heading), "{command:?}: {out}");
            assert_eq!(last_line(&out), calls, "{command:?}: {out}");
        }
    }
}

/// intent: example orphans_come_from_resolved_calls exemplifies queries_qualify_absence on cli
#[test]
fn refactor_reports_orphans_only_from_resolved_calls() {
    let (_dir, structural) = structural_entry_calls_work();
    let out = answer(&["refactor", "--god-size", "1"], &structural);
    assert!(
        out.contains("[GodSymbol] rust:function:src/lib.rs#work "),
        "{out}"
    );
    assert!(!out.contains("[Orphan]"), "{out}");
    assert_eq!(last_line(&out), UNAVAILABLE, "{out}");

    let out = answer(&["refactor"], &semantic_entry_calls_work());
    assert_eq!(
        signal_lines(&out, "[Orphan]"),
        [
            "  [Orphan] rust:function:src/main.rs#entry  \u{2014} no resolved in-repo callers",
            "  [Orphan] rust:function:src/main.rs#unused  \u{2014} no resolved in-repo callers",
        ],
        "{out}"
    );
    assert_eq!(last_line(&out), SEMANTIC, "{out}");
}

/// intent: example structural_god_symbol_names_no_fan_out exemplifies queries_qualify_absence on cli
#[test]
fn a_structural_god_symbol_names_no_call_fan_out() {
    let (_dir, measured) = extracted_entry_calls_work(&["--measures"]);
    let out = answer(&["refactor", "--god-cc", "0"], &measured);
    assert_eq!(
        signal_lines(&out, "[GodSymbol]"),
        [
            "  [GodSymbol] rust:function:src/lib.rs#entry  \u{2014} cc 1  sloc 1",
            "  [GodSymbol] rust:function:src/lib.rs#work  \u{2014} cc 1  sloc 1",
        ],
        "{out}"
    );
    assert_eq!(last_line(&out), UNAVAILABLE, "{out}");
}

#[test]
fn processes_help_says_it_needs_resolved_calls() {
    let output = Command::new(env!("CARGO_BIN_EXE_stele"))
        .args(["code", "processes", "--help"])
        .output()
        .expect("run stele");
    assert!(output.status.success(), "{output:?}");
    let help = stdout(&output)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(help.contains("--calls required"), "{help}");
}

#[test]
fn empty_exploration_answers_end_with_the_calls_line() {
    let (_dir, extracted) = structural_entry_calls_work();
    let (_structural, structural) = without_symbols(&extracted);
    let (_semantic, semantic) = without_symbols(&semantic_entry_calls_work());
    for (snapshot, calls) in [(structural, UNAVAILABLE), (semantic, SEMANTIC)] {
        for (command, empty) in [
            ("hotspots", "no hotspots"),
            ("refactor", "no refactor signals"),
            ("clusters", "no clusters"),
        ] {
            let out = answer(&[command], &snapshot);
            assert_eq!(out, format!("{empty}\n{calls}\n"), "{command}");
        }
    }
}

/// intent: example context_counts_edges_by_kind exemplifies queries_qualify_absence on cli
#[test]
fn structural_context_counts_edges_by_kind_and_says_calls_are_unavailable() {
    let (_dir, snapshot) = structural_entry_calls_work();
    let out = answer(&["context", "work"], &snapshot);
    assert!(out.contains("fan-in: contains 1  fan-out: none"), "{out}");
    assert_eq!(last_line(&out), UNAVAILABLE, "{out}");
}

#[test]
fn structural_impact_over_all_kinds_answers_and_says_calls_are_unavailable() {
    let (_dir, snapshot) = structural_entry_calls_work();
    let out = answer(&["impact", "work", "--direction", "upstream"], &snapshot);
    assert!(out.contains("rust:file:src/lib.rs"), "{out}");
    assert_eq!(last_line(&out), UNAVAILABLE, "{out}");
}

/// intent: example semantic_answer_ends_with_census exemplifies queries_qualify_absence on cli
#[test]
fn semantic_impact_ends_with_the_whole_snapshot_census() {
    let out = answer(
        &["impact", "work", "--direction", "upstream"],
        &semantic_entry_calls_work(),
    );
    assert!(out.contains("rust:function:src/main.rs#entry"), "{out}");
    assert_eq!(last_line(&out), SEMANTIC, "{out}");
}

/// intent: example empty_answer_is_no_path_in_observed_graph exemplifies queries_qualify_absence on cli
#[test]
fn an_empty_semantic_answer_is_no_path_in_the_observed_graph() {
    let out = answer(
        &[
            "impact",
            "unused",
            "--direction",
            "upstream",
            "--kinds",
            "calls",
        ],
        &semantic_entry_calls_work(),
    );
    assert!(out.contains("(no path in the observed graph)"), "{out}");
    assert_eq!(last_line(&out), SEMANTIC, "{out}");
}

#[test]
fn semantic_trace_qualifies_its_path_and_its_absence() {
    let out = answer(
        &["trace", "entry", "work", "--kinds", "calls"],
        &semantic_entry_calls_work(),
    );
    assert!(out.contains("rust:function:src/main.rs#work"), "{out}");
    assert_eq!(last_line(&out), SEMANTIC, "{out}");

    let output = code(
        &["trace", "unused", "work", "--kinds", "calls"],
        &semantic_entry_calls_work(),
    );
    assert!(!output.status.success(), "{output:?}");
    let err = stderr(&output);
    assert!(err.contains("in the observed graph; "), "{err}");
    assert!(err.contains(SEMANTIC), "{err}");
}

#[test]
fn semantic_cycles_end_with_the_whole_snapshot_census() {
    let out = answer(&["cycles"], &semantic_entry_calls_work());
    assert!(out.contains("in the observed graph"), "{out}");
    assert_eq!(last_line(&out), SEMANTIC, "{out}");
}

#[test]
fn answers_without_calls_carry_no_calls_line() {
    let (_dir, structural) = structural_entry_calls_work();
    for snapshot in [structural, semantic_entry_calls_work()] {
        let out = answer(
            &[
                "impact",
                "work",
                "--direction",
                "upstream",
                "--kinds",
                "contains",
            ],
            &snapshot,
        );
        assert!(!out.lines().any(|line| line.starts_with("calls:")), "{out}");
    }
}

/// intent: example parse_errors_on_calls_line exemplifies queries_qualify_absence on cli
#[test]
fn parse_errors_appear_on_the_calls_line() {
    let mut snapshot: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(semantic_entry_calls_work()).unwrap())
            .unwrap();
    snapshot["report"]["parse_errors"] = 2.into();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("parse-errors.json");
    std::fs::write(&path, serde_json::to_string(&snapshot).unwrap()).unwrap();
    let out = answer(&["impact", "work", "--direction", "upstream"], &path);
    assert_eq!(
        last_line(&out),
        "calls: semantic snapshot (whole-snapshot call sites: Candidate 1, Resolved 1; 2 parse errors)",
        "{out}"
    );
}
