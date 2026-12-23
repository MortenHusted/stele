//! A Rust repository whose settings can run a program is refused on every
//! command before a Rust tool starts, so none of these runs needs one.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output};

fn run(program: &str, directory: &Path, args: &[&str], path: Option<&Path>) -> Output {
    let mut command = Command::new(program);
    command.args(args).current_dir(directory);
    if let Some(path) = path {
        command.env("PATH", path);
    }
    command.output().expect("run command")
}

/// A `PATH` directory that holds Git and no Rust tool.
fn git_only() -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("create PATH directory");
    let path = std::env::var_os("PATH").expect("a PATH");
    let git = std::env::split_paths(&path)
        .map(|entry| entry.join("git"))
        .find(|git| git.is_file())
        .expect("Git on the PATH");
    symlink(git, directory.path().join("git")).expect("link Git");
    directory
}

fn stele(repo: &Path, args: &[&str]) -> (Option<i32>, String) {
    stele_with(git_only().path(), repo, args)
}

fn stele_with(path: &Path, repo: &Path, args: &[&str]) -> (Option<i32>, String) {
    let output = run(env!("CARGO_BIN_EXE_stele"), repo, args, Some(path));
    let text = [output.stdout, output.stderr].concat();
    (
        output.status.code(),
        String::from_utf8(text).expect("UTF-8 output"),
    )
}

fn repository() -> tempfile::TempDir {
    let repo = tempfile::tempdir().expect("create repository");
    for (path, text) in [
        (
            "Cargo.toml",
            "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "pub fn answer() -> u32 {\n    42\n}\n"),
        (".cargo/config.toml", "[env]\nAPP_MODE = \"test\"\n"),
    ] {
        let path = repo.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("create directory");
        std::fs::write(path, text).expect("write file");
    }
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "user.name=Synthetic fixture",
            "commit",
            "-qm",
            "start",
        ],
    ] {
        assert!(
            run("git", repo.path(), args, None).status.success(),
            "{args:?}"
        );
    }
    repo
}

const REFUSAL: &str = ".cargo/config.toml may make a Rust tool run a program";

#[test]
fn required_calls_are_refused_with_exit_one() {
    let repo = repository();
    for args in [
        &["code", "extract", "--calls=required"][..],
        &["code", "diff", "HEAD", "HEAD", "--calls=required"],
    ] {
        let (status, text) = stele(repo.path(), args);
        assert_eq!(status, Some(1), "{args:?}: {text}");
        assert!(
            text.contains(REFUSAL) && text.contains("`env.APP_MODE`"),
            "{args:?}: {text}"
        );
    }
    let (status, text) = stele(repo.path(), &["code", "extract"]);
    assert_eq!(status, Some(0), "syntax-only extraction: {text}");
}

#[test]
fn an_uncommitted_setting_is_refused_too() {
    let repo = repository();
    let config = repo.path().join(".cargo/config.toml");
    std::fs::write(config, "[env]\nUNCOMMITTED = \"test\"\n").expect("change the setting");
    let (status, text) = stele(
        repo.path(),
        &["code", "extract", "--calls=required", "--dirty"],
    );
    assert_eq!(status, Some(1), "{text}");
    assert!(
        text.contains(REFUSAL) && text.contains("`env.UNCOMMITTED`"),
        "{text}"
    );
}

#[test]
fn trust_lifts_the_refusal_and_the_missing_tool_is_named() {
    const TRUSTED: &[&str] = &["code", "extract", "--calls=required", "--trust-repository"];
    const INSTALL: &str = "rustup component add rust-analyzer";
    let repo = repository();
    let tools = git_only();

    let (status, text) = stele_with(tools.path(), repo.path(), TRUSTED);
    assert_eq!(status, Some(1), "no Rust tool is on this PATH: {text}");
    assert!(!text.contains(REFUSAL), "{text}");
    assert!(
        text.contains("failed to run rustc") && !text.contains(INSTALL),
        "without a compiler: {text}"
    );

    let sysroot = tempfile::tempdir().expect("create sysroot");
    std::fs::create_dir(sysroot.path().join("bin")).expect("create directory");
    std::fs::write(sysroot.path().join("bin/rustc"), "").expect("write compiler");
    let rustc = tools.path().join("rustc");
    let script = format!("#!/bin/sh\necho '{}'\n", sysroot.path().display());
    std::fs::write(&rustc, script).expect("write script");
    std::fs::set_permissions(&rustc, PermissionsExt::from_mode(0o755)).expect("make executable");
    let (status, text) = stele_with(tools.path(), repo.path(), TRUSTED);
    assert_eq!(status, Some(1), "no rust-analyzer is on this PATH: {text}");
    assert!(
        text.contains("failed to run rust-analyzer") && text.contains(INSTALL),
        "without rust-analyzer: {text}"
    );
}

#[test]
fn readiness_reports_the_refusal() {
    let repo = repository();
    let (status, text) = stele(repo.path(), &["readiness", "--json", "--path", "."]);
    assert_eq!(status, Some(0), "{text}");
    let report: serde_json::Value = serde_json::from_str(&text).expect("JSON report");
    let rust = report["languages"]
        .as_array()
        .expect("languages")
        .iter()
        .find(|entry| entry["language"] == "rust")
        .expect("a Rust entry");
    assert_eq!(rust["resolver"]["status"], "missing", "{rust}");
    let reason = rust["resolver"]["reason"].as_str().expect("a reason");
    assert!(
        reason.contains(REFUSAL) && reason.contains("`env.APP_MODE`"),
        "{reason}"
    );
}
