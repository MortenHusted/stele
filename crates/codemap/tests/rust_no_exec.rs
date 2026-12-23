//! Live checks of the fixed rust-analyzer policy, with executable positive controls.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use codemap::schema::{EdgeKind, Language, Snapshot};
use codemap::{ExtractOptions, RepositoryTrust, extract, extract_with_trust};

mod common;

#[test]
#[ignore = "requires rust-analyzer and rust-src on PATH"]
fn semantic_extraction_does_not_execute_build_scripts_or_proc_macros() {
    let files: Vec<(String, String)> = [
        ("Cargo.toml", "[workspace]\nmembers = [\"app\", \"policy_macro\"]\nresolver = \"2\"\n"),
        ("Cargo.lock", "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\"policy_macro\"]\n\n[[package]]\nname = \"policy_macro\"\nversion = \"0.1.0\"\n"),
        (".gitignore", "/target\n"),
        ("app/Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\npolicy_macro = { path = \"../policy_macro\" }\n"),
        ("app/build.rs", "fn main() { std::fs::write(\"build-script-ran\", b\"ran\").unwrap(); }\n"),
        ("app/src/lib.rs", "policy_macro::mark!();\npub fn value() -> u32 { 7 }\npub fn caller() -> u32 { value() }\n"),
        ("policy_macro/Cargo.toml", "[package]\nname = \"policy_macro\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[lib]\nproc-macro = true\n"),
        ("policy_macro/src/lib.rs", "extern crate proc_macro;\n#[proc_macro]\npub fn mark(_: proc_macro::TokenStream) -> proc_macro::TokenStream {\nstd::fs::write(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/proc-macro-ran\"), b\"ran\").unwrap();\nproc_macro::TokenStream::new()\n}\n"),
    ]
    .into_iter()
    .map(|(path, content)| (path.to_owned(), content.to_owned()))
    .collect();

    let control = common::make_repo_with(&files).expect("create executable control");
    let output = Command::new("cargo")
        .args(["check", "--locked", "--offline", "-p", "app"])
        .current_dir(&control)
        .output()
        .expect("run synthetic positive control");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(control.join("app/build-script-ran").is_file());
    assert!(control.join("policy_macro/proc-macro-ran").is_file());

    let repo = common::make_repo_with(&files).expect("create fresh semantic fixture");
    let snapshot = extract(&ExtractOptions {
        path: repo.clone(),
        calls_required: true,
        measures: false,
        twins: false,
        language: Language::Rust,
    })
    .expect("semantic extraction with the fixed policy");
    assert!(!repo.join("app/build-script-ran").exists());
    assert!(!repo.join("policy_macro/proc-macro-ran").exists());
    let id = |key: &str| {
        &snapshot
            .nodes
            .iter()
            .find(|node| node.symbol_key == key)
            .expect(key)
            .id
    };
    let caller = id("rust:app/src/lib.rs#caller");
    let value = id("rust:app/src/lib.rs#value");
    assert!(
        snapshot.edges.iter().any(|edge| {
            edge.kind == EdgeKind::Calls && &edge.from == caller && &edge.to == value
        }),
        "the refusal check must still produce a resolved ordinary call"
    );

    for setting in [
        "[build]\nrustc = \"tools/rustc\"\n",
        "[build]\nrustc-wrapper = \"tools/rustc\"\n",
        "[build]\nrustc-workspace-wrapper = \"tools/rustc\"\n",
    ] {
        let snapshot = assert_only_cargo_runs_the_configured_program(setting)
            .expect("an overridden setting does not stop extraction");
        assert!(
            snapshot
                .edges
                .iter()
                .any(|edge| edge.kind == EdgeKind::Calls),
            "extraction must still resolve a call: {setting}"
        );
    }
    let refusal = assert_only_cargo_runs_the_configured_program(
        "[env]\nPATH = { value = \"tools\", relative = true, force = true }\n",
    )
    .expect_err("a setting that reaches every tool is refused");
    let refusal = format!("{refusal:#}");
    assert!(
        refusal.contains(".cargo/config.toml") && refusal.contains("`env.PATH`"),
        "{refusal}"
    );
}

#[test]
#[ignore = "requires rust-analyzer and rust-src on PATH"]
fn a_trusted_repository_is_extracted_with_the_setting_that_was_refused() {
    let options = ExtractOptions {
        path: repo_with_cargo_config("[env]\nAPP_MODE = \"test\"\n"),
        calls_required: true,
        measures: false,
        twins: false,
        language: Language::Rust,
    };
    let refusal = extract(&options).expect_err("the setting is refused by default");
    assert!(
        format!("{refusal:#}").contains("`env.APP_MODE`"),
        "{refusal:#}"
    );
    let snapshot =
        extract_with_trust(&options, RepositoryTrust::Trusted).expect("trust lifts the refusal");
    assert!(
        snapshot
            .edges
            .iter()
            .any(|edge| edge.kind == EdgeKind::Calls)
    );
}

/// `setting` makes Cargo start `tools/rustc`, which records that it ran.
fn assert_only_cargo_runs_the_configured_program(setting: &str) -> anyhow::Result<Snapshot> {
    let control = repo_with_cargo_config(setting);
    let mut cargo = Command::new("cargo");
    cargo
        .args(["check", "--offline"])
        .current_dir(&control)
        .env("CARGO_HOME", control.join("target/cargo-home"))
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env_remove("RUSTC");
    if setting.starts_with("[env]") {
        // Under rustup, Cargo reads this `PATH` only to find a bare name.
        cargo.env("RUSTC", "rustc");
    }
    cargo.output().expect("run configured positive control");
    assert!(
        control.join("tools/rustc.ran").is_file(),
        "Cargo must run the configured program: {setting}"
    );

    let repo = repo_with_cargo_config(setting);
    let snapshot = extract(&ExtractOptions {
        path: repo.clone(),
        calls_required: true,
        measures: false,
        twins: false,
        language: Language::Rust,
    });
    assert!(
        !repo.join("tools/rustc.ran").exists(),
        "extraction ran the configured program: {setting}"
    );
    snapshot
}

fn repo_with_cargo_config(setting: &str) -> PathBuf {
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n",
        ),
        (".gitignore", "/target\n*.ran\n"),
        (".cargo/config.toml", setting),
        (
            "src/lib.rs",
            "pub fn value() -> u32 { 7 }\npub fn caller() -> u32 { value() }\n",
        ),
        ("tools/rustc", "#!/bin/sh\n: > \"$0.ran\"\nexit 1\n"),
    ]
    .map(|(path, content)| (path.to_owned(), content.to_owned()));
    let repo = common::make_repo_with(&files).expect("create configured fixture");
    std::fs::set_permissions(repo.join("tools/rustc"), PermissionsExt::from_mode(0o755))
        .expect("make the configured program executable");
    let commit = Command::new("git")
        .args(["commit", "--quiet", "--all", "--amend", "--no-edit"])
        .current_dir(&repo)
        .status()
        .expect("commit the executable bit");
    assert!(commit.success());
    repo
}
