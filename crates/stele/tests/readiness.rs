//! Integration tests for `stele readiness`.

#![allow(clippy::doc_markdown)] // Example tags name catalog IDs, not code.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

fn stele(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stele"))
        .args(args)
        .output()
        .expect("run stele")
}

fn stele_without_toolchain(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stele"))
        .args(args)
        .env("PATH", "/usr/bin:/bin")
        .env_remove("CODEMAP_RUBY_TOOL_BUNDLE")
        .env_remove("CODEMAP_PHP_TOOL_BUNDLE")
        .env_remove("CODEMAP_GO_TOOL_BUNDLE")
        .output()
        .expect("run stele")
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_rust_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn answer() -> u32 {\n    42\n}\n",
    )
    .unwrap();
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["add", "-A"]);
    git(
        dir.path(),
        &[
            "-c",
            "user.email=stele@example.com",
            "-c",
            "user.name=stele",
            "commit",
            "-qm",
            "start",
        ],
    );
    dir
}

fn capability<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["capabilities"]
        .as_array()
        .expect("capabilities array")
        .iter()
        .find(|cap| cap["name"] == name)
        .unwrap_or_else(|| panic!("missing capability {name}: {report}"))
}

/// intent: example readiness_reports_blockers_and_ready_checks exemplifies readiness_reports_capabilities on cli
#[test]
fn clean_rust_repo_without_resolver_reports_exact_blockers_and_ready_hotspots() {
    let repo = init_rust_repo();
    let path = repo.path().to_str().unwrap();

    let json_out = stele_without_toolchain(&["readiness", "--path", path, "--json"]);
    assert_eq!(json_out.status.code(), Some(0), "{json_out:?}");
    assert_eq!(json_out.stderr, b"");

    let report: Value = serde_json::from_slice(&json_out.stdout).expect("valid JSON");
    assert_eq!(report["git"]["dirty"], false);
    assert!(report["git"]["head"].as_str().is_some());

    let languages = report["languages"].as_array().expect("languages array");
    assert_eq!(languages.len(), 1);
    assert_eq!(languages[0]["language"], "rust");
    assert_eq!(languages[0]["tracked_files"], 1);
    assert_eq!(languages[0]["measures"], true);
    assert_eq!(languages[0]["syntax_extract"]["state"], "ready");
    assert_eq!(languages[0]["resolver"]["status"], "missing");
    assert!(
        languages[0]["resolver"]["reason"]
            .as_str()
            .unwrap()
            .contains("rust-analyzer")
    );

    assert_eq!(report["catalog"]["present"], false);

    assert_eq!(
        capability(&report, "code_extract_syntax")["status"],
        "ready"
    );
    assert_eq!(capability(&report, "check_hotspots")["status"], "ready");

    for name in ["code_extract_calls", "check_architecture", "check_symbols"] {
        let cap = capability(&report, name);
        assert_eq!(cap["status"], "blocked", "{name}: {cap}");
        assert!(
            cap["reason"].as_str().unwrap().contains("rust-analyzer"),
            "{name}: {cap}"
        );
    }
    for name in ["intent_report", "plan_check"] {
        let cap = capability(&report, name);
        assert_eq!(cap["status"], "blocked", "{name}: {cap}");
        assert!(
            cap["reason"].as_str().unwrap().contains("stele-onboard"),
            "{name}: {cap}"
        );
    }

    let text_out = stele_without_toolchain(&["readiness", "--path", path]);
    assert_eq!(text_out.status.code(), Some(0), "{text_out:?}");
    let text = String::from_utf8_lossy(&text_out.stdout);
    assert!(text.contains("Languages: 1 tracked (1 file)"), "{text}");
    assert!(text.contains("Worktree: clean"), "{text}");
    assert!(
        text.contains("| rust | 1 | ready | yes | missing"),
        "{text}"
    );
    assert!(text.contains("`check_hotspots`: ready"), "{text}");
    assert!(text.contains("`check_architecture`: blocked"), "{text}");
    assert!(text.contains("`check_symbols`: blocked"), "{text}");
}

#[test]
fn dirty_worktree_reports_dirty_and_clean_requirement() {
    let repo = init_rust_repo();
    std::fs::write(
        repo.path().join("src/lib.rs"),
        "pub fn answer() -> u32 {\n    43\n}\n",
    )
    .unwrap();
    let path = repo.path().to_str().unwrap();

    let json_out = stele_without_toolchain(&["readiness", "--path", path, "--json"]);
    assert_eq!(json_out.status.code(), Some(0), "{json_out:?}");
    let report: Value = serde_json::from_slice(&json_out.stdout).expect("valid JSON");
    assert_eq!(report["git"]["dirty"], true);

    for name in [
        "code_extract_syntax",
        "code_extract_calls",
        "check_architecture",
        "check_symbols",
        "check_hotspots",
    ] {
        let cap = capability(&report, name);
        assert_eq!(cap["status"], "blocked", "{name}: {cap}");
        let reason = cap["reason"].as_str().unwrap();
        assert!(
            reason.contains("dirty") && reason.contains("clean worktree"),
            "{name}: {reason}"
        );
    }

    let text_out = stele_without_toolchain(&["readiness", "--path", path]);
    assert_eq!(text_out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&text_out.stdout);
    assert!(text.contains("Worktree: dirty"), "{text}");
}

/// intent: example readiness_reports_catalog_standings exemplifies readiness_reports_capabilities on cli
#[test]
fn repo_with_catalog_and_approvals_reports_statement_and_standing_counts() {
    let repo = init_rust_repo();
    std::fs::create_dir(repo.path().join("intent")).unwrap();
    std::fs::write(
        repo.path().join("intent/catalog.stele"),
        concat!(
            "catalog demo {\n",
            "  channel cli {\n",
            "    text: \"Command line interface.\"\n",
            "  }\n",
            "  term answer_value {\n",
            "    aliases: [\"magic number\"]\n",
            "    realized_by: [\"rust:src/lib.rs#answer\"]\n",
            "    text: \"The canonical constant returned by the library.\"\n",
            "  }\n",
            "  intent returns_answer {\n",
            "    text: \"The library returns the canonical answer.\"\n",
            "  }\n",
            "  definition answer_is_42 {\n",
            "    refines: returns_answer\n",
            "    terms: [answer_value]\n",
            "    realized_by: [\"rust:src/lib.rs#answer\"]\n",
            "    text: \"answer() returns 42.\"\n",
            "  }\n",
            "}\n",
        ),
    )
    .unwrap();
    let catalog = repo.path().join("intent/catalog.stele");
    let approve = stele(&[
        "intent",
        "approve",
        "cli",
        "answer_value",
        "returns_answer",
        "answer_is_42",
        "--by",
        "tester",
        "--catalog",
        catalog.to_str().unwrap(),
    ]);
    assert_eq!(approve.status.code(), Some(0), "{approve:?}");

    git(repo.path(), &["add", "-A"]);
    git(
        repo.path(),
        &[
            "-c",
            "user.email=stele@example.com",
            "-c",
            "user.name=stele",
            "commit",
            "-qm",
            "add catalog",
        ],
    );

    let path = repo.path().to_str().unwrap();
    let json_out = stele(&["readiness", "--path", path, "--json"]);
    assert_eq!(json_out.status.code(), Some(0), "{json_out:?}");
    let report: Value = serde_json::from_slice(&json_out.stdout).expect("valid JSON");

    assert_eq!(report["catalog"]["present"], true);
    assert_eq!(report["catalog"]["approvals_present"], true);
    assert_eq!(report["catalog"]["runs_present"], false);
    assert_eq!(report["catalog"]["statements"]["total"], 4);
    assert_eq!(report["catalog"]["statements"]["channels"], 1);
    assert_eq!(report["catalog"]["statements"]["terms"], 1);
    assert_eq!(report["catalog"]["statements"]["intents"], 1);
    assert_eq!(report["catalog"]["statements"]["definitions"], 1);
    assert_eq!(report["catalog"]["statements"]["exceptions"], 0);
    assert_eq!(report["catalog"]["standings"]["verified"], 1);
    assert_eq!(report["catalog"]["standings"]["unverified"], 2);

    assert_eq!(capability(&report, "intent_report")["status"], "ready");
    assert_eq!(capability(&report, "plan_check")["status"], "ready");

    let text_out = stele(&["readiness", "--path", path]);
    assert_eq!(text_out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&text_out.stdout);
    assert!(
        text.contains(
            "Statements: 4 total (1 intent, 1 definition, 0 exception, 1 channel, 1 term)"
        ),
        "{text}"
    );
    assert!(
        text.contains("Standings: 2 unverified, 1 verified"),
        "{text}"
    );
}

#[test]
fn non_git_directory_exits_two_with_prefix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = stele(&["readiness", "--path", dir.path().to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("stele readiness: "), "{stderr}");
}

#[test]
fn missing_explicit_catalog_exits_two_with_prefix() {
    let repo = init_rust_repo();
    let missing = repo.path().join("missing/catalog.stele");
    let output = stele(&[
        "readiness",
        "--path",
        repo.path().to_str().unwrap(),
        "--catalog",
        missing.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("stele readiness: "), "{stderr}");
    assert!(stderr.contains("catalog not found"), "{stderr}");
}

#[test]
fn catalog_with_prepared_profile_anchor_reports_standings_unverified_cleanly() {
    let repo = init_rust_repo();
    std::fs::create_dir(repo.path().join("scripts")).unwrap();
    std::fs::write(
        repo.path().join("scripts/tool.py"),
        "def run():\n    return 1\n",
    )
    .unwrap();
    std::fs::create_dir(repo.path().join("intent")).unwrap();
    std::fs::write(
        repo.path().join("intent/catalog.stele"),
        concat!(
            "catalog demo {\n",
            "  term script_entry {\n",
            "    realized_by: [\"python:scripts/tool.py#run\"]\n",
            "    text: \"Python tool entry point.\"\n",
            "  }\n",
            "}\n",
        ),
    )
    .unwrap();
    let catalog = repo.path().join("intent/catalog.stele");
    let approve = stele(&[
        "intent",
        "approve",
        "script_entry",
        "--by",
        "tester",
        "--catalog",
        catalog.to_str().unwrap(),
    ]);
    assert_eq!(approve.status.code(), Some(0), "{approve:?}");

    git(repo.path(), &["add", "-A"]);
    git(
        repo.path(),
        &[
            "-c",
            "user.email=stele@example.com",
            "-c",
            "user.name=stele",
            "commit",
            "-qm",
            "add python catalog",
        ],
    );

    let path = repo.path().to_str().unwrap();
    let json_out = stele(&["readiness", "--path", path, "--json"]);
    assert_eq!(json_out.status.code(), Some(0), "{json_out:?}");
    let report: Value = serde_json::from_slice(&json_out.stdout).expect("valid JSON");
    assert_eq!(report["catalog"]["present"], true);
    assert!(report["catalog"]["standings"].is_null());
    assert!(
        report["catalog"]["standings_note"]
            .as_str()
            .unwrap()
            .contains("prepared snapshot"),
        "{report}"
    );
}
