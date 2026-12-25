//! F# snapshots from one prepared project profile (proof of concept).
//!
//! The profile pins the ordered sources and references, the defines, the
//! language version, the .NET runtime and the helper by content. The helper
//! (`toolchain/fsharp/Collect.fs`) type-checks the project in memory with
//! FSharp.Compiler.Service and names definitions and use sites. Nothing here
//! evaluates `MSBuild`, restores a package or reads a project file. Every name
//! the helper reports is checked against the source text before it is a fact.
//!
//! The child process is not sandboxed. It gets an empty environment and pinned
//! files; an accepted adapter also needs the isolation the JS/TS helper has.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::extract::{ExtractOptions, build_report, read_snapshot_files, read_worktree_files};
use crate::git;
use crate::schema::{
    CallSite, CallSiteCategory, Edge, EdgeKind, FSHARP_POLICY, FSharpInputs, FactSource,
    FileRecord, Language, Node, NodeKind, Provenance, Snapshot, SnapshotIdentity, Span,
    ToolVersions, TypeKind, edge_id, node_id, node_id_disambiguated, sha256_hex, sort_edges,
    sort_nodes, symbol_key,
};

const TIMEOUT: Duration = Duration::from_secs(120);
const RESPONSE_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FSharpProfile {
    pub schema: String,
    pub target_framework: String,
    pub language_version: String,
    pub runtime_version: String,
    /// Every conditional symbol, the ones an SDK would add included.
    pub defines: Vec<String>,
    /// Repository-relative `.fsi` and `.fs` files in compilation order.
    pub sources: Vec<String>,
    /// Reference assemblies in command-line order.
    pub references: Vec<Reference>,
    /// The .NET root, with every file the pinned runtime can load.
    pub runtime: PinnedFiles,
    /// The compiled helper beside the compiler it was built with.
    pub helper: PinnedFiles,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    /// Logical file name, the one that enters the snapshot identity.
    pub path: String,
    pub physical: PathBuf,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedFiles {
    pub directory: PathBuf,
    pub files: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    schema: String,
    runtime: String,
    compiler: String,
    definitions: Vec<Definition>,
    sites: Vec<Site>,
    counts: BTreeMap<String, usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    kind: String,
    scope: Vec<String>,
    name: String,
    at: Location,
    body: Location,
    signature: Option<Location>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Site {
    kind: SiteKind,
    at: Location,
    target: Option<Location>,
    owner: Option<Location>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum SiteKind {
    /// A module function with at least as many arguments as it declares.
    Direct,
    /// A module function with some of its arguments.
    Partial,
    /// A module function used as a value.
    Value,
    /// A module function inside a code quotation, which does not run it.
    Quoted,
    /// Applied in the source, but absent from the type-checked program or
    /// quoted there, such as an argument of `assert` without `DEBUG`.
    Unconfirmed,
    /// A parameter, a local or any other expression that is applied.
    Indirect,
    Member,
    /// A function of FSharp.Core.
    Core,
    /// A function of another referenced assembly.
    External,
}

impl SiteKind {
    /// The observation that counts a site of this kind when it is no call edge.
    const fn withheld_as(self) -> Option<&'static str> {
        match self {
            Self::Direct => Some("fsharp_direct_calls_outside_functions"),
            Self::Partial => Some("fsharp_partial_applications"),
            Self::Value => Some("fsharp_function_value_uses"),
            Self::Quoted => Some("fsharp_quoted_uses"),
            Self::Unconfirmed => Some("fsharp_unconfirmed_calls"),
            Self::Indirect => Some("fsharp_indirect_calls"),
            Self::Member => Some("fsharp_member_calls"),
            Self::Core | Self::External => None,
        }
    }
}

/// Compiler position: 1-based lines, 0-based UTF-16 columns.
#[derive(Deserialize, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Location {
    path: String,
    start_line: usize,
    start_column: usize,
    end_line: usize,
    end_column: usize,
}

/// Extract one prepared F# project, from `HEAD` or from the working tree.
///
/// # Errors
///
/// Fails when a pin differs, the project does not compile under the profile,
/// or the compiler's evidence disagrees with the source text.
pub fn extract_fsharp(
    options: &ExtractOptions,
    dirty: bool,
    profile: &FSharpProfile,
) -> Result<Snapshot> {
    ensure!(
        options.language == Language::FSharp && options.calls_required,
        "--fsharp-profile requires --language fsharp --calls required"
    );
    ensure!(
        !options.measures && !options.twins,
        "F# measures, clones and twins have no accepted policy"
    );
    profile.validate()?;
    let state = if dirty {
        git::gather_worktree(&options.path, Language::FSharp)?
    } else {
        git::gather(&options.path, Language::FSharp)?
    };
    let files: BTreeMap<_, _> = if dirty {
        read_worktree_files(&state)?
    } else {
        read_snapshot_files(&state)?
    }
    .into_iter()
    .collect();
    let sources = profile.read_sources(&files)?;

    profile.verify_tools()?;
    let response = profile.run_helper(&sources)?;
    profile.verify_tools()?;
    let evidence: Evidence = serde_json::from_slice(&response).context("F# helper response")?;
    ensure!(
        evidence.schema == "fsharp-collect/1" && evidence.runtime == profile.runtime_version,
        "the F# helper ran on runtime {}, the profile pins {}",
        evidence.runtime,
        profile.runtime_version
    );

    let mut identity = SnapshotIdentity::build(
        Language::FSharp,
        state.identity.clone(),
        state.commit_sha.clone(),
        state.tree_sha.clone(),
        ToolVersions::default(),
        state.dirty,
    );
    identity.fsharp = Some(FSharpInputs {
        policy: FSHARP_POLICY.to_owned(),
        target_framework: profile.target_framework.clone(),
        language_version: profile.language_version.clone(),
        defines: profile.defines.clone(),
        compiler_version: evidence.compiler.clone(),
        runtime_version: evidence.runtime.clone(),
        project_sha256: profile.project_sha256(&files)?,
        runtime_sha256: profile.runtime.fingerprint()?,
        helper_sha256: profile.helper.fingerprint()?,
        evidence_sha256: sha256_hex(&response),
    });
    let snapshot = Admission::new(identity, &files, &sources).admit(evidence)?;
    crate::validate::validate(&snapshot)?;
    git::verify_unchanged(&state).context("repository changed during F# extraction")?;
    Ok(snapshot)
}

impl FSharpProfile {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == "fsharp-profile/1",
            "unknown F# profile schema"
        );
        ensure!(
            self.defines.windows(2).all(|pair| pair[0] < pair[1])
                && self.defines.iter().all(|define| {
                    !define.is_empty()
                        && define
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_')
                }),
            "F# defines must be sorted, unique identifiers"
        );
        ensure!(
            self.language_version.split('.').count() == 2
                && self.language_version.split('.').all(|part| {
                    !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
                }),
            "the F# language version must be a number such as 10.0, not a moving name"
        );
        ensure!(!self.sources.is_empty(), "the F# profile lists no source");
        let mut seen = BTreeSet::new();
        for path in &self.sources {
            ensure!(seen.insert(path), "F# source listed twice: {path}");
            ensure!(
                Path::new(path)
                    .extension()
                    .is_none_or(|extension| extension != "fsx"),
                "{path} is a script: scripts resolve their own references and are not supported"
            );
        }
        ensure!(
            !self.references.is_empty(),
            "the F# profile lists no reference"
        );
        let mut seen = BTreeSet::new();
        for reference in &self.references {
            ensure!(
                is_logical(&reference.path) && seen.insert(&reference.path),
                "F# reference names must be relative and unique: {}",
                reference.path
            );
        }
        Ok(())
    }

    fn verify_tools(&self) -> Result<()> {
        let version = &self.runtime_version;
        ensure!(
            is_logical(version) && !version.contains('/'),
            "invalid F# runtime version"
        );
        // `dotnet` starts the newest host it finds, so only one may exist.
        self.runtime.verify(
            "dotnet",
            &[
                "host/fxr".to_owned(),
                format!("host/fxr/{version}"),
                format!("shared/Microsoft.NETCore.App/{version}"),
            ],
        )?;
        self.helper.verify("collect.dll", &[String::new()])
    }

    fn read_sources<'a>(
        &'a self,
        files: &'a BTreeMap<String, Vec<u8>>,
    ) -> Result<BTreeMap<&'a str, Source<'a>>> {
        self.sources
            .iter()
            .map(|path| {
                let bytes = files.get(path).with_context(|| {
                    format!("profile source is not in the F# inventory: {path}")
                })?;
                Ok((path.as_str(), Source::read(path, bytes)?))
            })
            .collect()
    }

    fn project_sha256(&self, files: &BTreeMap<String, Vec<u8>>) -> Result<String> {
        let sources: Vec<_> = self
            .sources
            .iter()
            .map(|path| (path, sha256_hex(&files[path])))
            .collect();
        let references: Vec<_> = self
            .references
            .iter()
            .map(|reference| (&reference.path, &reference.sha256))
            .collect();
        Ok(sha256_hex(&serde_json::to_vec(&json!({
            "target_framework": self.target_framework,
            "language_version": self.language_version,
            "defines": self.defines,
            "sources": sources,
            "references": references,
        }))?))
    }

    fn run_helper(&self, sources: &BTreeMap<&str, Source<'_>>) -> Result<Vec<u8>> {
        let ordered: Vec<_> = self
            .sources
            .iter()
            .map(|path| json!({"path": path, "text": sources[path.as_str()].text}))
            .collect();
        let request = serde_json::to_vec(&json!({
            "schema": "fsharp-collect/1",
            "target_framework": self.target_framework,
            "language_version": self.language_version,
            "defines": self.defines,
            "sources": ordered,
            "references": self.references,
        }))?;
        let home = tempfile::tempdir()?;
        let mut command = Command::new(self.runtime.directory.join("dotnet"));
        command
            .arg("exec")
            .arg(self.helper.directory.join("collect.dll"))
            .current_dir(home.path())
            .env_clear()
            .env("HOME", home.path())
            .env("DOTNET_EnableDiagnostics", "0")
            .env("DOTNET_SYSTEM_GLOBALIZATION_INVARIANT", "1");
        run_bounded(&mut command, request)
    }
}

impl PinnedFiles {
    /// Every pinned file has its content, `entry` is one of them, and each
    /// `closed` directory holds pinned files only, so a process started from
    /// `entry` cannot load a file nobody pinned.
    fn verify(&self, entry: &str, closed: &[String]) -> Result<()> {
        ensure!(self.files.contains_key(entry), "{entry} is not pinned");
        for (path, digest) in &self.files {
            ensure!(is_logical(path), "invalid pinned path: {path}");
            let bytes = std::fs::read(self.directory.join(path))
                .with_context(|| format!("read pinned file {path}"))?;
            ensure!(sha256_hex(&bytes) == *digest, "pinned file changed: {path}");
        }
        for directory in closed {
            for item in std::fs::read_dir(self.directory.join(directory))? {
                let name = item?.file_name();
                let name = name.to_str().context("pinned file name")?;
                let path = if directory.is_empty() {
                    name.to_owned()
                } else {
                    format!("{directory}/{name}")
                };
                ensure!(
                    self.files.contains_key(&path) || closed.contains(&path),
                    "unpinned file beside pinned ones: {path}"
                );
            }
        }
        Ok(())
    }

    fn fingerprint(&self) -> Result<String> {
        Ok(sha256_hex(&serde_json::to_vec(&self.files)?))
    }
}

fn is_logical(path: &str) -> bool {
    !path.contains(['\\', '\0']) && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn run_bounded(command: &mut Command, request: Vec<u8>) -> Result<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("start the F# helper")?;
    let mut stdin = child.stdin.take().context("helper stdin")?;
    let stdout = child.stdout.take().context("helper stdout")?;
    let stderr = child.stderr.take().context("helper stderr")?;
    let read = |stream: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            stream
                .take(RESPONSE_LIMIT + 1)
                .read_to_end(&mut bytes)
                .map(|_| bytes)
        })
    };
    let writer = std::thread::spawn(move || stdin.write_all(&request));
    let stdout = read(Box::new(stdout));
    let stderr = read(Box::new(stderr));
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            bail!("the F# helper did not finish in {} s", TIMEOUT.as_secs());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let written = writer.join().expect("helper writer");
    let output = stdout.join().expect("helper reader")?;
    let errors = stderr.join().expect("helper reader")?;
    ensure!(
        status.success(),
        "F# helper: {}",
        String::from_utf8_lossy(&errors).trim()
    );
    written.context("send the F# request")?;
    ensure!(
        output.len() as u64 <= RESPONSE_LIMIT,
        "F# helper response is too large"
    );
    Ok(output)
}

/// One source file whose compiler positions map to exact bytes.
struct Source<'a> {
    text: &'a str,
    line_starts: Vec<usize>,
}

impl<'a> Source<'a> {
    fn read(path: &str, bytes: &'a [u8]) -> Result<Self> {
        let text =
            std::str::from_utf8(bytes).with_context(|| format!("{path} is not UTF-8 text"))?;
        ensure!(
            !text.starts_with('\u{feff}'),
            "{path} starts with a byte order mark, which shifts compiler positions"
        );
        ensure!(
            !text.replace("\r\n", "\n").contains('\r'),
            "{path} has a bare carriage return, which shifts compiler positions"
        );
        for line in text.lines() {
            let directive = line.trim_start().strip_prefix('#').map(str::trim_start);
            ensure!(
                !directive.is_some_and(|rest| {
                    let number = rest.strip_prefix("line").unwrap_or(rest);
                    number
                        .split_whitespace()
                        .next()
                        .is_some_and(|word| word.bytes().all(|byte| byte.is_ascii_digit()))
                }),
                "{path} has a #line directive, which changes compiler positions"
            );
        }
        let line_starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(index, _)| index + 1))
            .collect();
        Ok(Self { text, line_starts })
    }

    /// The byte offset and byte column of a compiler position.
    fn offset(&self, line: usize, column: usize) -> Option<(usize, usize)> {
        let start = *self.line_starts.get(line.checked_sub(1)?)?;
        let line = self.text[start..].split('\n').next()?;
        let mut units = 0;
        for (bytes, character) in line.char_indices() {
            if units >= column {
                return (units == column).then_some((start + bytes, bytes));
            }
            units += character.len_utf16();
        }
        (units == column).then_some((start + line.len(), line.len()))
    }
}

/// A name without the marks that change between declaration and use:
/// ``spaced name``, `(+.)` and the `~` of a prefix operator.
fn plain_name(text: &str) -> &str {
    text.trim_matches(['`', '(', ')', ' '])
        .trim_start_matches('~')
}

struct Admission<'a> {
    identity: SnapshotIdentity,
    files: &'a BTreeMap<String, Vec<u8>>,
    sources: &'a BTreeMap<&'a str, Source<'a>>,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

impl<'a> Admission<'a> {
    const fn new(
        identity: SnapshotIdentity,
        files: &'a BTreeMap<String, Vec<u8>>,
        sources: &'a BTreeMap<&'a str, Source<'a>>,
    ) -> Self {
        Self {
            identity,
            files,
            sources,
            nodes: Vec::new(),
            edges: Vec::new(),
        }
    }

    fn admit(mut self, evidence: Evidence) -> Result<Snapshot> {
        let mut counts = evidence.counts;
        let mut count = |name: &str| *counts.entry(name.to_owned()).or_default() += 1;
        for (path, bytes) in self.files {
            self.file_node(path, bytes);
            if Path::new(path).extension().is_some_and(|e| e == "fsx") {
                count("fsharp_script_files");
            } else if !self.sources.contains_key(path.as_str()) {
                count("fsharp_unprofiled_files");
            }
        }
        let (names, callables) = self.definitions(&evidence.definitions)?;

        let mut call_sites = Vec::new();
        for site in &evidence.sites {
            let (span, text) = self.source_text(&site.at)?;
            let names_target = match &site.target {
                Some(target) => plain_name(text).ends_with(plain_name(self.source_text(target)?.1)),
                None => true,
            };
            let category = match site.kind {
                _ if !names_target => {
                    count("fsharp_unmatched_names");
                    CallSiteCategory::Unsupported
                }
                SiteKind::Direct => {
                    let target = site.target.as_ref().and_then(|target| names.get(target));
                    let owner = site.owner.as_ref().and_then(|owner| callables.get(owner));
                    if let (Some(&target), Some(&owner)) = (target, owner) {
                        self.edge(EdgeKind::Calls, owner, target, &site.at.path, span);
                        CallSiteCategory::Resolved
                    } else {
                        CallSiteCategory::Unsupported
                    }
                }
                SiteKind::Partial | SiteKind::Value => CallSiteCategory::Candidate,
                SiteKind::Quoted
                | SiteKind::Unconfirmed
                | SiteKind::Indirect
                | SiteKind::Member => CallSiteCategory::Unsupported,
                SiteKind::Core => CallSiteCategory::StandardLibrary,
                SiteKind::External => CallSiteCategory::ExternalCrate,
            };
            if names_target
                && category != CallSiteCategory::Resolved
                && let Some(name) = site.kind.withheld_as()
            {
                count(name);
            }
            call_sites.push(CallSite {
                rel_path: site.at.path.clone(),
                span,
                raw_name: text.to_owned(),
                category,
                arguments: Vec::new(),
            });
        }
        let key = |site: &CallSite| {
            (
                site.rel_path.clone(),
                site.span.start_byte,
                site.span.end_byte,
            )
        };
        call_sites.sort_by_key(key);
        ensure!(
            call_sites
                .windows(2)
                .all(|pair| key(&pair[0]) != key(&pair[1])),
            "the compiler reported one F# site twice"
        );

        sort_nodes(&mut self.nodes);
        sort_edges(&mut self.edges);
        let files: Vec<_> = self
            .files
            .iter()
            .map(|(path, bytes)| FileRecord {
                rel_path: path.clone(),
                sha256: sha256_hex(bytes),
                byte_len: bytes.len(),
            })
            .collect();
        let report = build_report(&files, &self.nodes, &self.edges, &call_sites, 0, 0, counts);
        Ok(Snapshot {
            php: None,
            identity: self.identity,
            files,
            nodes: self.nodes,
            edges: self.edges,
            call_sites,
            measures: Vec::new(),
            file_measures: Vec::new(),
            clone_groups: Vec::new(),
            twin_pairs: Vec::new(),
            report,
        }
        .sealed())
    }

    /// Adds a node per definition. Returns the node at each declared name, and
    /// the function that owns each body.
    #[allow(clippy::type_complexity)]
    fn definitions<'e>(
        &mut self,
        definitions: &'e [Definition],
    ) -> Result<(BTreeMap<&'e Location, usize>, BTreeMap<&'e Location, usize>)> {
        let mut names = BTreeMap::new();
        let mut callables = BTreeMap::new();
        let mut containers = BTreeMap::new();
        for definition in definitions {
            let kind = match definition.kind.as_str() {
                "module" => NodeKind::Module,
                "union" => NodeKind::Type(TypeKind::Union),
                "union_case" => NodeKind::UnionCase,
                "function" => NodeKind::Function,
                other => bail!("unknown F# definition kind {other}"),
            };
            let path = definition.at.path.as_str();
            let (_, written) = self.source_text(&definition.at)?;
            let name = written.trim_matches(['`', '(', ')', ' ']);
            ensure!(
                name == definition.name || definition.name.starts_with("op_"),
                "the compiler names {} where the source says {written}",
                definition.name
            );
            let (span, _) = self.source_text(&definition.body)?;
            let index = self.nodes.len();
            let mut id = node_id(Language::FSharp, kind, path, &definition.scope, name);
            if self.nodes.iter().any(|node| node.id == id) {
                id = node_id_disambiguated(
                    Language::FSharp,
                    kind,
                    path,
                    &definition.scope,
                    name,
                    span.start_byte,
                );
            }
            self.nodes.push(Node {
                python: None,
                id,
                kind,
                name: name.to_owned(),
                symbol_key: symbol_key(Language::FSharp, path, &definition.scope, name),
                provenance: self.provenance(path, span),
            });
            let container = containers
                .get(&(path, definition.scope.clone()))
                .copied()
                .unwrap_or_else(|| self.file_index(path));
            self.edge(EdgeKind::Contains, container, index, path, span);
            // The signature declares the same symbol. It is a second location
            // of this node, not a second node.
            if let Some(signature) = &definition.signature {
                let (span, declared) = self.source_text(signature)?;
                ensure!(declared == written, "signature and implementation differ");
                let file = self.file_index(&signature.path);
                self.edge(EdgeKind::Implements, index, file, &signature.path, span);
            }
            if matches!(kind, NodeKind::Module | NodeKind::Type(_)) {
                let mut scope = definition.scope.clone();
                scope.push(name.to_owned());
                containers.insert((path, scope), index);
            }
            if kind == NodeKind::Function {
                callables.insert(&definition.body, index);
            }
            ensure!(
                names.insert(&definition.at, index).is_none(),
                "the compiler reported one F# definition twice"
            );
        }
        Ok((names, callables))
    }

    fn file_node(&mut self, path: &str, bytes: &[u8]) {
        let lines = bytes.split(|byte| *byte == b'\n').count() - 1;
        let column = bytes
            .iter()
            .rev()
            .take_while(|byte| **byte != b'\n')
            .count();
        let span = Span::from_ts(0, bytes.len(), (0, 0), (lines, column));
        self.nodes.push(Node {
            python: None,
            id: node_id(Language::FSharp, NodeKind::File, path, &[], ""),
            kind: NodeKind::File,
            name: path.to_owned(),
            symbol_key: format!("{}file:{path}", Language::FSharp.id_prefix()),
            provenance: self.provenance(path, span),
        });
    }

    /// File nodes come first, in inventory order.
    fn file_index(&self, path: &str) -> usize {
        self.files
            .keys()
            .position(|file| file == path)
            .expect("source_text checked the path")
    }

    fn source_text(&self, at: &Location) -> Result<(Span, &'a str)> {
        let source = self.sources.get(at.path.as_str()).with_context(|| {
            format!("the compiler named a file outside the profile: {}", at.path)
        })?;
        let range = source
            .offset(at.start_line, at.start_column)
            .zip(source.offset(at.end_line, at.end_column))
            .filter(|(start, end)| start.0 < end.0);
        let Some(((start, start_col), (end, end_col))) = range else {
            bail!("invalid compiler range in {}:{}", at.path, at.start_line);
        };
        let span = Span::from_ts(
            start,
            end,
            (at.start_line - 1, start_col),
            (at.end_line - 1, end_col),
        );
        Ok((span, &source.text[start..end]))
    }

    fn edge(&mut self, kind: EdgeKind, from: usize, to: usize, path: &str, span: Span) {
        let (from, to) = (self.nodes[from].id.clone(), self.nodes[to].id.clone());
        self.edges.push(Edge {
            id: edge_id(kind, &from, &to, span.start_byte),
            kind,
            from,
            to,
            provenance: self.provenance(path, span),
        });
    }

    fn provenance(&self, path: &str, span: Span) -> Provenance {
        Provenance {
            repository: self.identity.repository.id.clone(),
            commit_sha: self.identity.commit_sha.clone(),
            rel_path: path.to_owned(),
            span,
            file_hash: sha256_hex(&self.files[path]),
            extractor_version: self.identity.extractor_version.clone(),
            fact_source: FactSource::FSharpCompiler,
            confidence: u8::MAX,
        }
    }
}
