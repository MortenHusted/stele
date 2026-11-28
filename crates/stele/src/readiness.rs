//! `stele readiness`: read-only workspace orientation reporting Git state,
//! tracked languages, resolver availability, catalog standing counts, and
//! which Stele capabilities can run right now or what blocks them.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, bail};
use codemap::ExtractOptions;
use codemap::readiness::{
    GitProbe, LanguageProbe, ReadinessState, ResolverStatus, WorkspaceProbe, probe_workspace,
};
use codemap::schema::Language;
use serde::Serialize;
use stele_plan::identity::Repo;
use stele_plan::project::realized_anchors;
use stele_plan::{APPROVALS_FILE, DirReader, RUNS_FILE, Statement, StatementKind, report};

use crate::plan::locate;

#[derive(clap::Args, Debug)]
pub struct ReadinessArgs {
    /// Repository directory to inspect.
    #[arg(long, default_value = ".")]
    path: PathBuf,
    /// Catalog root file. Defaults to `<repo_root>/intent/catalog.stele`.
    #[arg(long)]
    catalog: Option<PathBuf>,
    /// Emit the readiness report as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, Serialize)]
struct ReadinessReport {
    git: GitProbe,
    languages: Vec<LanguageProbe>,
    catalog: CatalogProbe,
    capabilities: Vec<Capability>,
}

#[derive(Debug, Clone, Serialize)]
struct CatalogProbe {
    path: String,
    present: bool,
    approvals_present: bool,
    runs_present: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    statements: Option<StatementCounts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    standings: Option<BTreeMap<String, usize>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    standings_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
struct StatementCounts {
    total: usize,
    intents: usize,
    definitions: usize,
    exceptions: usize,
    channels: usize,
    terms: usize,
}

#[derive(Debug, Clone, Serialize)]
struct Capability {
    name: String,
    status: CapabilityStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum CapabilityStatus {
    Ready,
    Blocked,
}

impl CapabilityStatus {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Blocked => "blocked",
        }
    }
}

/// Inspect workspace readiness, reporting invocation errors as
/// `stele readiness: …` with exit status 2.
pub fn dispatch(args: &ReadinessArgs) -> ExitCode {
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("stele readiness: {error:#}");
            ExitCode::from(2)
        }
    }
}

fn run(args: &ReadinessArgs) -> Result<()> {
    let probe = probe_workspace(&args.path)?;
    let catalog = inspect_catalog(Path::new(&probe.git.repo_root), args.catalog.as_deref())?;
    let capabilities = compute_capabilities(&probe, &catalog);
    let report = ReadinessReport {
        git: probe.git,
        languages: probe.languages,
        catalog,
        capabilities,
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", render_markdown(&report));
    }
    Ok(())
}

fn inspect_catalog(repo_root: &Path, explicit_catalog: Option<&Path>) -> Result<CatalogProbe> {
    let (base, relative) = if let Some(path) = explicit_catalog {
        if !path.is_file() {
            bail!("catalog not found: {}", path.display());
        }
        locate(path)?
    } else {
        let default_rel = "intent/catalog.stele".to_string();
        if !repo_root.join(&default_rel).is_file() {
            return Ok(CatalogProbe {
                path: default_rel,
                present: false,
                approvals_present: false,
                runs_present: false,
                statements: None,
                standings: None,
                standings_note: None,
                error: None,
            });
        }
        (repo_root.to_path_buf(), default_rel)
    };

    let full_path = base.join(&relative);
    let approvals_present = full_path.with_file_name(APPROVALS_FILE).is_file();
    let runs_present = full_path.with_file_name(RUNS_FILE).is_file();

    let statements = match stele_plan::load_catalog(&DirReader(base.clone()), &relative) {
        Ok(statements) => statements,
        Err(error) => {
            return Ok(CatalogProbe {
                path: relative,
                present: true,
                approvals_present,
                runs_present,
                statements: None,
                standings: None,
                standings_note: None,
                error: Some(error),
            });
        }
    };

    let counts = count_statements(&statements);
    let (standings, standings_note) = if approvals_present {
        inspect_standings(&base, &relative, &statements)
    } else {
        (
            None,
            Some(
                "no approvals.stele beside catalog; statements await approval with `stele intent approve`"
                    .into(),
            ),
        )
    };

    Ok(CatalogProbe {
        path: relative,
        present: true,
        approvals_present,
        runs_present,
        statements: Some(counts),
        standings,
        standings_note,
        error: None,
    })
}

fn count_statements(statements: &BTreeMap<String, Statement>) -> StatementCounts {
    let mut counts = StatementCounts {
        total: statements.len(),
        ..StatementCounts::default()
    };
    for statement in statements.values() {
        match statement.kind {
            StatementKind::Intent => counts.intents += 1,
            StatementKind::Definition { .. } => counts.definitions += 1,
            StatementKind::Exception { .. } => counts.exceptions += 1,
            StatementKind::Channel => counts.channels += 1,
            StatementKind::Term { .. } => counts.terms += 1,
        }
    }
    counts
}

enum CodeForStandings {
    Ready(stele_plan::Code),
    Unverified(String),
}

fn inspect_standings(
    root: &Path,
    catalog_rel: &str,
    statements: &BTreeMap<String, Statement>,
) -> (Option<BTreeMap<String, usize>>, Option<String>) {
    let anchors = realized_anchors(statements);
    let code = if anchors.is_empty() {
        None
    } else {
        match build_readiness_code(root, catalog_rel, &anchors) {
            CodeForStandings::Ready(code) => Some(code),
            CodeForStandings::Unverified(note) => return (None, Some(note)),
        }
    };

    match report::standings(root, catalog_rel, code.as_ref()) {
        Ok(Some(standings)) => {
            let mut counts = BTreeMap::new();
            for standing in standings.of.values() {
                *counts.entry(standing.clone()).or_insert(0) += 1;
            }
            (Some(counts), None)
        }
        Ok(None) => (None, None),
        Err(error) => (None, Some(format!("standings unverified: {error}"))),
    }
}

fn build_readiness_code(
    root: &Path,
    catalog_rel: &str,
    anchors: &BTreeSet<&str>,
) -> CodeForStandings {
    let symbol_languages: BTreeSet<&str> = anchors
        .iter()
        .filter_map(|anchor| anchor.split_once(':').map(|(language, _)| language))
        .collect();

    let mut direct_languages = Vec::new();
    let mut unsupported = Vec::new();
    for tag in symbol_languages {
        if let Some(language) = direct_language(tag) {
            direct_languages.push(language);
        } else {
            unsupported.push(tag);
        }
    }
    if !unsupported.is_empty() {
        return CodeForStandings::Unverified(format!(
            "standings unverified: catalog maps {} symbol anchors that need a prepared snapshot",
            unsupported.join(", ")
        ));
    }

    let mut snapshots = Vec::new();
    for language in direct_languages {
        match codemap::extract_worktree(&ExtractOptions {
            path: root.to_path_buf(),
            calls_required: false,
            language,
            measures: false,
            twins: false,
        }) {
            Ok(snapshot) => snapshots.push(snapshot),
            Err(error) => {
                return CodeForStandings::Unverified(format!(
                    "standings unverified: could not inspect {} structure ({error:#})",
                    language.tag()
                ));
            }
        }
    }

    let catalog_path = root.join(catalog_rel);
    let catalog_dir = catalog_path.parent().unwrap_or(root);
    let working_tree = Repo::of_catalog(catalog_dir)
        .ok()
        .and_then(|repo| repo.working_tree().ok());

    CodeForStandings::Ready(stele_plan::Code {
        snapshots,
        working_tree,
    })
}

fn direct_language(tag: &str) -> Option<Language> {
    match tag {
        "rust" => Some(Language::Rust),
        "ruby" => Some(Language::Ruby),
        "php" => Some(Language::Php),
        "go" => Some(Language::Go),
        _ => None,
    }
}

fn compute_capabilities(probe: &WorkspaceProbe, catalog: &CatalogProbe) -> Vec<Capability> {
    let has_head = probe.git.head.is_some();
    let dirty = probe.git.dirty;

    let direct_syntax: Vec<&str> = probe
        .languages
        .iter()
        .filter(|lang| matches!(lang.syntax_extract, ReadinessState::Ready))
        .map(|lang| lang.language.as_str())
        .collect();
    let measured: Vec<&str> = probe
        .languages
        .iter()
        .filter(|lang| lang.measures)
        .map(|lang| lang.language.as_str())
        .collect();
    let resolver_ready: Vec<&str> = probe
        .languages
        .iter()
        .filter(|lang| matches!(lang.resolver, ResolverStatus::Ready { .. }))
        .map(|lang| lang.language.as_str())
        .collect();
    let resolver_blockers: Vec<String> = probe
        .languages
        .iter()
        .filter_map(|lang| match &lang.resolver {
            ResolverStatus::Ready { .. } => None,
            ResolverStatus::Missing { reason } | ResolverStatus::NeedsProfile { reason } => {
                Some(format!("{}: {reason}", lang.language))
            }
        })
        .collect();

    let calls_ctx = CallsContext {
        has_head,
        dirty,
        has_languages: !probe.languages.is_empty(),
        resolver_ready: &resolver_ready,
        resolver_blockers: &resolver_blockers,
    };
    let syntax_cap = syntax_capability(probe, has_head, dirty, &direct_syntax);
    let calls_cap = calls_capability(
        &calls_ctx,
        "code_extract_calls",
        "working tree is dirty; clean worktree required for default `stele code extract` (pass `--dirty` for working tree)",
    );
    let arch_cap = calls_capability(
        &calls_ctx,
        "check_architecture",
        "working tree is dirty; clean worktree required for default `stele check` (use `stele code extract --dirty --calls required` with `stele check architecture --snapshot <file> --allow-dirty`)",
    );
    let symbols_cap = calls_capability(
        &calls_ctx,
        "check_symbols",
        "working tree is dirty; clean worktree required for default `stele check` (use `stele code extract --dirty --calls required` with `stele check symbols --snapshot <file> --allow-dirty`)",
    );
    let hotspots_cap = hotspots_capability(probe, has_head, dirty, &measured);
    let intent_cap = catalog_capability("intent_report", catalog);
    let plan_cap = catalog_capability("plan_check", catalog);

    vec![
        syntax_cap,
        calls_cap,
        arch_cap,
        symbols_cap,
        hotspots_cap,
        intent_cap,
        plan_cap,
    ]
}

fn syntax_capability(
    probe: &WorkspaceProbe,
    has_head: bool,
    dirty: bool,
    direct_syntax: &[&str],
) -> Capability {
    if !has_head {
        return blocked(
            "code_extract_syntax",
            "repository has no commits (HEAD is unborn)",
        );
    }
    if probe.languages.is_empty() {
        return blocked(
            "code_extract_syntax",
            "no tracked source files in a supported language",
        );
    }
    if direct_syntax.is_empty() {
        let reasons: Vec<String> = probe
            .languages
            .iter()
            .filter_map(|lang| match &lang.syntax_extract {
                ReadinessState::Ready => None,
                ReadinessState::NeedsProfile { reason } => {
                    Some(format!("{}: {reason}", lang.language))
                }
            })
            .collect();
        return blocked("code_extract_syntax", reasons.join("; "));
    }
    if dirty {
        return blocked(
            "code_extract_syntax",
            "working tree is dirty; clean worktree required for default `stele code extract` (pass `--dirty` for working tree)",
        );
    }
    ready("code_extract_syntax", None)
}

struct CallsContext<'a> {
    has_head: bool,
    dirty: bool,
    has_languages: bool,
    resolver_ready: &'a [&'a str],
    resolver_blockers: &'a [String],
}

fn calls_capability(ctx: &CallsContext<'_>, name: &str, dirty_message: &str) -> Capability {
    if !ctx.has_head {
        return blocked(name, "repository has no commits (HEAD is unborn)");
    }
    if !ctx.has_languages {
        return blocked(name, "no tracked source files in a supported language");
    }
    if ctx.resolver_ready.is_empty() {
        let detail = ctx.resolver_blockers.join("; ");
        if ctx.dirty {
            return blocked(name, format!("{dirty_message}; {detail}"));
        }
        return blocked(name, detail);
    }
    if ctx.dirty {
        return blocked(name, dirty_message);
    }
    let note = if ctx.resolver_blockers.is_empty() {
        None
    } else {
        Some(format!(
            "ready for {}; blocked for {}",
            ctx.resolver_ready.join(", "),
            ctx.resolver_blockers.join("; ")
        ))
    };
    ready(name, note)
}

fn hotspots_capability(
    probe: &WorkspaceProbe,
    has_head: bool,
    dirty: bool,
    measured: &[&str],
) -> Capability {
    if !has_head {
        return blocked(
            "check_hotspots",
            "repository has no commits (HEAD is unborn)",
        );
    }
    if probe.languages.is_empty() {
        return blocked(
            "check_hotspots",
            "no tracked source files in a supported language",
        );
    }
    if measured.is_empty() {
        let tracked: Vec<&str> = probe
            .languages
            .iter()
            .map(|lang| lang.language.as_str())
            .collect();
        return blocked(
            "check_hotspots",
            format!(
                "no tracked language supports measures (tracked: {})",
                tracked.join(", ")
            ),
        );
    }
    if dirty {
        return blocked(
            "check_hotspots",
            "working tree is dirty; clean worktree required for default `stele check hotspots` (use `stele code extract --dirty --measures` with `stele check hotspots --snapshot <file> --allow-dirty`)",
        );
    }
    ready("check_hotspots", None)
}

fn catalog_capability(name: &str, catalog: &CatalogProbe) -> Capability {
    if !catalog.present {
        return blocked(
            name,
            format!(
                "no catalog found at `{}`; onboard with the `stele-onboard` skill",
                catalog.path
            ),
        );
    }
    if let Some(error) = &catalog.error {
        return blocked(name, format!("catalog error: {error}"));
    }
    ready(name, None)
}

fn ready(name: &str, reason: Option<String>) -> Capability {
    Capability {
        name: name.to_string(),
        status: CapabilityStatus::Ready,
        reason,
    }
}

fn blocked(name: &str, reason: impl Into<String>) -> Capability {
    Capability {
        name: name.to_string(),
        status: CapabilityStatus::Blocked,
        reason: Some(reason.into()),
    }
}

fn render_markdown(report: &ReadinessReport) -> String {
    let mut out = String::new();
    let total_files: usize = report.languages.iter().map(|lang| lang.tracked_files).sum();
    let ready_count = report
        .capabilities
        .iter()
        .filter(|cap| cap.status == CapabilityStatus::Ready)
        .count();
    let blocked_count = report.capabilities.len() - ready_count;

    let _ = writeln!(out, "# Workspace readiness\n");
    let _ = writeln!(
        out,
        "Languages: {} tracked ({} {}) | Catalog: {} | Capabilities: {} ready, {} blocked\n",
        report.languages.len(),
        total_files,
        plural(total_files, "file", "files"),
        catalog_summary_inline(&report.catalog),
        ready_count,
        blocked_count,
    );

    let _ = writeln!(out, "## Git\n");
    let _ = writeln!(out, "- Root: `{}`", report.git.repo_root);
    match &report.git.head {
        Some(head) => {
            let _ = writeln!(out, "- HEAD: `{head}`");
        }
        None => {
            let _ = writeln!(out, "- HEAD: none (unborn)");
        }
    }
    let _ = writeln!(
        out,
        "- Worktree: {}\n",
        if report.git.dirty { "dirty" } else { "clean" }
    );

    render_languages_section(&mut out, &report.languages);
    render_catalog_section(&mut out, &report.catalog);

    let _ = writeln!(out, "## Capabilities\n");
    for cap in &report.capabilities {
        match &cap.reason {
            Some(reason) => {
                let _ = writeln!(out, "- `{}`: {} ({reason})", cap.name, cap.status.as_str());
            }
            None => {
                let _ = writeln!(out, "- `{}`: {}", cap.name, cap.status.as_str());
            }
        }
    }

    out
}

fn render_languages_section(out: &mut String, languages: &[LanguageProbe]) {
    let _ = writeln!(out, "## Languages\n");
    if languages.is_empty() {
        let _ = writeln!(out, "No tracked source files in a supported language.\n");
        return;
    }
    let _ = writeln!(
        out,
        "| Language | Tracked files | Syntax extract | Measures | Resolver |"
    );
    let _ = writeln!(out, "| --- | ---: | --- | --- | --- |");
    for lang in languages {
        let syntax = match &lang.syntax_extract {
            ReadinessState::Ready => "ready".to_string(),
            ReadinessState::NeedsProfile { reason } => format!("needs profile ({reason})"),
        };
        let resolver = match &lang.resolver {
            ResolverStatus::Ready { detail } => format!("ready ({detail})"),
            ResolverStatus::Missing { reason } => format!("missing ({reason})"),
            ResolverStatus::NeedsProfile { reason } => format!("needs profile ({reason})"),
        };
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} |",
            lang.language,
            lang.tracked_files,
            syntax,
            yes_no(lang.measures),
            resolver,
        );
    }
    let _ = writeln!(out);
}

fn render_catalog_section(out: &mut String, catalog: &CatalogProbe) {
    let _ = writeln!(out, "## Catalog\n");
    if catalog.present {
        let _ = writeln!(out, "- Path: `{}` (present)", catalog.path);
        let _ = writeln!(
            out,
            "- Ledgers: approvals={}, runs={}",
            yes_no(catalog.approvals_present),
            yes_no(catalog.runs_present)
        );
        if let Some(error) = &catalog.error {
            let _ = writeln!(out, "- Error: {error}");
        }
        if let Some(counts) = &catalog.statements {
            let _ = writeln!(
                out,
                "- Statements: {} total ({} intent, {} definition, {} exception, {} channel, {} term)",
                counts.total,
                counts.intents,
                counts.definitions,
                counts.exceptions,
                counts.channels,
                counts.terms,
            );
        }
        if let Some(standings) = &catalog.standings {
            let parts: Vec<String> = standings
                .iter()
                .map(|(standing, count)| format!("{count} {standing}"))
                .collect();
            let _ = writeln!(out, "- Standings: {}", parts.join(", "));
        }
        if let Some(note) = &catalog.standings_note {
            let _ = writeln!(out, "- Standings note: {note}");
        }
        let _ = writeln!(out);
    } else {
        let _ = writeln!(out, "- Path: `{}` (not found)\n", catalog.path);
    }
}

fn catalog_summary_inline(catalog: &CatalogProbe) -> String {
    if !catalog.present {
        return "none".to_string();
    }
    if catalog.error.is_some() {
        return "error".to_string();
    }
    let Some(counts) = &catalog.statements else {
        return "present".to_string();
    };
    let base = format!(
        "{} {}",
        counts.total,
        plural(counts.total, "statement", "statements")
    );
    match &catalog.standings {
        Some(standings) if !standings.is_empty() => {
            let parts: Vec<String> = standings
                .iter()
                .map(|(standing, count)| format!("{count} {standing}"))
                .collect();
            format!("{base} ({})", parts.join(", "))
        }
        _ => base,
    }
}

const fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

const fn plural<'a>(count: usize, singular: &'a str, plural: &'a str) -> &'a str {
    if count == 1 { singular } else { plural }
}
