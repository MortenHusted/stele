//! Read-only workspace readiness probe: Git state, tracked source inventory per
//! language, measure policy availability, and pinned resolver checks.
//!
//! Never spawns an LSP server, runs extraction, or mutates the working tree or
//! index.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;

use crate::rust_settings::{RepositoryTrust, RustWorkspace};
use crate::schema::{Language, measures_policy};
use crate::{git, go_lsp, js_ts_inventory, php_lsp, ruby_lsp, rust_analyzer};

const ALL_LANGUAGES: [Language; 8] = [
    Language::Cpp,
    Language::FSharp,
    Language::Go,
    Language::JsTs,
    Language::Php,
    Language::Python,
    Language::Ruby,
    Language::Rust,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspaceProbe {
    pub git: GitProbe,
    pub languages: Vec<LanguageProbe>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitProbe {
    pub repo_root: String,
    pub head: Option<String>,
    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LanguageProbe {
    pub language: String,
    pub tracked_files: usize,
    pub syntax_extract: ReadinessState,
    pub measures: bool,
    pub resolver: ResolverStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ReadinessState {
    Ready,
    NeedsProfile { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ResolverStatus {
    Ready { detail: String },
    Missing { reason: String },
    NeedsProfile { reason: String },
}

/// Inspect Git state, tracked source counts per language, and read-only
/// resolver availability for the repository containing `path`.
pub fn probe_workspace(path: &Path) -> Result<WorkspaceProbe> {
    let repo_root = git::repo_root(path)
        .with_context(|| format!("{} is not inside a git repository", path.display()))?;
    let root_path = Path::new(&repo_root);
    let head = git::run(root_path, &["rev-parse", "HEAD"])
        .ok()
        .filter(|sha| !sha.is_empty());
    let dirty = git::is_dirty(root_path)?;

    let files_by_language = collect_tracked_languages(root_path, head.is_some())?;
    let languages = files_by_language
        .into_iter()
        .filter_map(|(tag, (language, mut files))| {
            files.sort();
            files.dedup();
            (!files.is_empty()).then(|| LanguageProbe {
                language: tag.to_string(),
                tracked_files: files.len(),
                syntax_extract: syntax_readiness(language),
                measures: measures_policy(language).is_some(),
                resolver: probe_resolver(language, root_path),
            })
        })
        .collect();

    Ok(WorkspaceProbe {
        git: GitProbe {
            repo_root,
            head,
            dirty,
        },
        languages,
    })
}

fn collect_tracked_languages(
    root_path: &Path,
    has_head: bool,
) -> Result<BTreeMap<&'static str, (Language, Vec<String>)>> {
    let tracked = git::run(root_path, &["ls-files", "-z"])?;
    let mut files_by_language: BTreeMap<&'static str, (Language, Vec<String>)> = BTreeMap::new();
    for raw in tracked.split('\0').filter(|entry| !entry.is_empty()) {
        let rel = raw.replace('\\', "/");
        if let Some(language) = classify_tracked_file(&rel) {
            files_by_language
                .entry(language.tag())
                .or_insert_with(|| (language, Vec::new()))
                .1
                .push(rel);
        }
    }
    if has_head && let Some((_, files)) = files_by_language.get_mut(Language::JsTs.tag()) {
        let _ = js_ts_inventory::filter(root_path, Some("HEAD"), files);
    }
    Ok(files_by_language)
}

fn classify_tracked_file(rel: &str) -> Option<Language> {
    ALL_LANGUAGES.into_iter().find(|&language| {
        git::is_source_path(language, rel) && !git::outside_source_tree(language, rel)
    })
}

fn syntax_readiness(language: Language) -> ReadinessState {
    match language {
        Language::Rust | Language::Ruby | Language::Php | Language::Go => ReadinessState::Ready,
        Language::Cpp => ReadinessState::NeedsProfile {
            reason: "requires explicit `--language cpp` (and `--cpp-profile <file>` for semantic calls)".into(),
        },
        Language::JsTs => ReadinessState::NeedsProfile {
            reason: "requires explicit `--language js-ts` (and `--js-ts-project` with `--js-ts-environment` for semantic calls)".into(),
        },
        Language::Python => ReadinessState::NeedsProfile {
            reason: "requires `--python-parser <file>` or `--python-native <file>` with `--language python`".into(),
        },
        Language::FSharp => ReadinessState::NeedsProfile {
            reason: "experimental; requires `--fsharp-profile <file>` with `--language fsharp --calls required`".into(),
        },
    }
}

fn probe_resolver(language: Language, repo_root: &Path) -> ResolverStatus {
    match language {
        Language::Rust => probe_rust_resolver(repo_root),
        Language::Ruby => probe_ruby_resolver(),
        Language::Php => probe_php_resolver(),
        Language::Go => probe_go_resolver(),
        Language::Cpp => ResolverStatus::NeedsProfile {
            reason: "requires `--cpp-profile <file>` with `--language cpp --calls required`".into(),
        },
        Language::JsTs => ResolverStatus::NeedsProfile {
            reason: "requires `--js-ts-project <tsconfig>` and `--js-ts-environment <file>` with `--language js-ts --calls required`".into(),
        },
        Language::Python => ResolverStatus::NeedsProfile {
            reason: "requires `--python-parser <file>` or `--python-native <file>` with `--language python`".into(),
        },
        Language::FSharp => ResolverStatus::NeedsProfile {
            reason: "experimental; requires `--fsharp-profile <file>` with `--language fsharp --calls required`".into(),
        },
    }
}

fn probe_rust_resolver(repo_root: &Path) -> ResolverStatus {
    let workspace = match RustWorkspace::open(repo_root, RepositoryTrust::Checked) {
        Ok(workspace) => workspace,
        Err(refusal) => {
            return ResolverStatus::Missing {
                reason: format!("{refusal:#}"),
            };
        }
    };
    match rust_analyzer::detect_at(&workspace) {
        rust_analyzer::Availability::Present(detail) => ResolverStatus::Ready { detail },
        rust_analyzer::Availability::Absent(reason) => ResolverStatus::Missing {
            reason: format!("rust-analyzer is not available for the pinned toolchain: {reason}"),
        },
    }
}

fn probe_ruby_resolver() -> ResolverStatus {
    match ruby_lsp::detect() {
        ruby_lsp::Availability::Present(path) => ResolverStatus::Ready {
            detail: path.display().to_string(),
        },
        ruby_lsp::Availability::Absent => ResolverStatus::Missing {
            reason: "CODEMAP_RUBY_TOOL_BUNDLE is not set".into(),
        },
        ruby_lsp::Availability::Unavailable(reason) => ResolverStatus::Missing { reason },
    }
}

fn probe_php_resolver() -> ResolverStatus {
    match php_lsp::detect() {
        php_lsp::Availability::Present(path) => ResolverStatus::Ready {
            detail: path.display().to_string(),
        },
        php_lsp::Availability::Absent => ResolverStatus::Missing {
            reason: "CODEMAP_PHP_TOOL_BUNDLE is not set or does not match the pinned composer.lock"
                .into(),
        },
    }
}

fn probe_go_resolver() -> ResolverStatus {
    match go_lsp::detect() {
        go_lsp::Availability::Present(path) => ResolverStatus::Ready {
            detail: path.display().to_string(),
        },
        go_lsp::Availability::Absent => ResolverStatus::Missing {
            reason: "CODEMAP_GO_TOOL_BUNDLE is not set or does not match the pinned go.sum".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_repo(dir: &Path) {
        git::run(dir, &["init", "-q"]).unwrap();
        git::run(dir, &["config", "user.email", "test@example.com"]).unwrap();
        git::run(dir, &["config", "user.name", "test"]).unwrap();
    }

    fn commit_all(dir: &Path, message: &str) {
        git::run(dir, &["add", "-A"]).unwrap();
        git::run(dir, &["commit", "-qm", message]).unwrap();
    }

    #[test]
    fn refuses_non_git_directory() {
        let dir = tempfile::tempdir().unwrap();
        let error = probe_workspace(dir.path()).unwrap_err();
        assert!(
            format!("{error:#}").contains("not inside a git repository"),
            "{error:#}"
        );
    }

    #[test]
    fn counts_tracked_languages_with_inventory_exclusions_and_sorted_tags() {
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());

        std::fs::create_dir_all(repo.path().join("src")).unwrap();
        std::fs::create_dir_all(repo.path().join("vendor/dep")).unwrap();
        std::fs::create_dir_all(repo.path().join("testdata/case")).unwrap();
        std::fs::create_dir_all(repo.path().join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(repo.path().join("web")).unwrap();
        std::fs::create_dir_all(repo.path().join("scripts")).unwrap();

        std::fs::write(repo.path().join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        std::fs::write(repo.path().join("src/main.go"), "package main\n").unwrap();
        std::fs::write(repo.path().join("vendor/dep/dep.go"), "package dep\n").unwrap();
        std::fs::write(repo.path().join("testdata/case/in.go"), "package case\n").unwrap();
        std::fs::write(repo.path().join("web/app.ts"), "export const x = 1;\n").unwrap();
        std::fs::write(
            repo.path().join("node_modules/pkg/index.js"),
            "module.exports = 1;\n",
        )
        .unwrap();
        std::fs::write(repo.path().join("scripts/tool.py"), "def f(): pass\n").unwrap();
        commit_all(repo.path(), "initial");

        let probe = probe_workspace(repo.path()).unwrap();
        assert!(probe.git.head.is_some());
        assert!(!probe.git.dirty);

        let summary: Vec<(&str, usize, bool)> = probe
            .languages
            .iter()
            .map(|lang| (lang.language.as_str(), lang.tracked_files, lang.measures))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("go", 1, true),
                ("js_ts", 1, false),
                ("python", 1, false),
                ("rust", 1, true),
            ]
        );
        assert!(matches!(
            probe.languages[0].syntax_extract,
            ReadinessState::Ready
        ));
        assert!(matches!(
            probe.languages[1].syntax_extract,
            ReadinessState::NeedsProfile { .. }
        ));
        assert!(matches!(
            probe.languages[1].resolver,
            ResolverStatus::NeedsProfile { .. }
        ));
        assert!(matches!(
            probe.languages[2].resolver,
            ResolverStatus::NeedsProfile { .. }
        ));
    }

    #[test]
    fn reports_unborn_head_and_dirty_worktree() {
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        std::fs::write(repo.path().join("lib.rs"), "fn f() {}\n").unwrap();

        let probe = probe_workspace(repo.path()).unwrap();
        assert!(probe.git.head.is_none());
        assert!(probe.git.dirty);
        assert_eq!(probe.languages, []);
    }
}
