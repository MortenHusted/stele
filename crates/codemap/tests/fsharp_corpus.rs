//! Scores the F# proof of concept against labels written from public source.
//! `benchmarks/fsharp/README.md` describes the corpus and its preparation.
//!
//! ```sh
//! CODEMAP_FSHARP_CORPUS=FSTOOLKIT_CHECKOUT \
//! CODEMAP_FSHARP_DOTNET=DOTNET_ROOT CODEMAP_FSHARP_HELPER=HELPER_DIR \
//!   cargo test -p codemap --test fsharp_corpus -- --include-ignored --nocapture
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use codemap::schema::{CallSiteCategory, EdgeKind, Language, NodeKind, Snapshot};
use codemap::{ExtractOptions, FSharpProfile, extract_fsharp, to_json, validate};
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
struct Corpus {
    repository: String,
    commit: String,
    tree: String,
    application_oracle: Pin,
    license_file: Pin,
    source_files: BTreeMap<String, String>,
    compilation_order: Vec<String>,
    supported_shapes: Vec<Shape>,
    profile: Profile,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Shape {
    caller_kind: String,
    target_kind: String,
    full: bool,
}

#[derive(Deserialize)]
struct Pin {
    path: String,
    sha256: String,
}

#[derive(Deserialize)]
struct Profile {
    target_framework: String,
    language_version: String,
    defines: Vec<String>,
    sdk_version: String,
    runtime_version: String,
    compiler_version: String,
    helper_sha256: String,
    collect_source_sha256: String,
    reference_count: usize,
    /// The compiler's whole answer, which must not depend on the platform.
    evidence_sha256: String,
    /// Nodes, edges, call sites and report, without the extractor's version.
    facts_sha256: String,
    #[serde(flatten)]
    macos: PlatformPins,
    linux_aarch64: PlatformPins,
}

/// The SDK ships these compiled ahead of time for each platform. The project
/// digest covers `FSharp.Core.dll`, which is one of them.
#[derive(Deserialize)]
#[allow(clippy::struct_field_names)]
struct PlatformPins {
    compiler_service_sha256: String,
    fsharp_core_sha256: String,
    /// Digest of `sha256  name` lines, sorted by name.
    references_sha256: String,
    runtime_sha256: String,
    project_sha256: String,
}

impl Profile {
    const fn platform(&self) -> &PlatformPins {
        if cfg!(target_os = "linux") {
            &self.linux_aarch64
        } else {
            &self.macos
        }
    }
}

#[derive(Deserialize)]
struct Oracle {
    commit: String,
    declarations: Vec<Declaration>,
    sites: Vec<Site>,
}

#[derive(Deserialize)]
struct Declaration {
    path: String,
    line: usize,
    name: String,
    container: String,
    kind: String,
}

#[derive(Deserialize)]
struct Site {
    path: String,
    start_byte: usize,
    end_byte: usize,
    text: String,
    caller: String,
    caller_kind: String,
    target: String,
    target_kind: String,
    target_path: Option<String>,
    full: bool,
}

/// What the proof of concept should do with a label today. The labels state
/// the source, and the descriptor lists the supported shapes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Expect {
    /// A full call of a module function from a module function.
    Edge,
    /// A real dependency whose caller is a member.
    CallerNotANode,
    /// A real dependency whose target is a member or a constructor.
    TargetNotANode,
    /// A parameter, a local, a builder or a type-constraint call.
    NoStaticTarget,
    LibraryFunction,
    /// A .NET member. The proof of concept does not tell it from a member of
    /// the project and records it as Unsupported.
    LibraryMember,
}

impl Expect {
    const fn is_corpus_dependency(self) -> bool {
        matches!(
            self,
            Self::Edge | Self::CallerNotANode | Self::TargetNotANode
        )
    }

    const fn category(self) -> CallSiteCategory {
        match self {
            Self::Edge => CallSiteCategory::Resolved,
            Self::LibraryFunction => CallSiteCategory::StandardLibrary,
            Self::CallerNotANode
            | Self::TargetNotANode
            | Self::NoStaticTarget
            | Self::LibraryMember => CallSiteCategory::Unsupported,
        }
    }
}

impl Site {
    fn expect(&self) -> Expect {
        assert!(self.full, "no partial application is labelled yet");
        match self.target_kind.as_str() {
            "function" if self.caller_kind == "function" => Expect::Edge,
            "function" => Expect::CallerNotANode,
            "member" | "constructor" => Expect::TargetNotANode,
            "library_function" => Expect::LibraryFunction,
            "library_member" => Expect::LibraryMember,
            "parameter" | "local_function" | "computation_builder" | "trait_call" => {
                Expect::NoStaticTarget
            }
            other => panic!("unknown target kind {other}"),
        }
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn pinned(name: &str) -> (Corpus, Oracle) {
    let read = |path: &str| std::fs::read(root().join(path)).unwrap();
    let descriptor = read(&format!("benchmarks/fsharp/{name}.json"));
    let corpus: Corpus = serde_json::from_slice(&descriptor).unwrap();
    let oracle = read(&corpus.application_oracle.path);
    assert_eq!(digest(&oracle), corpus.application_oracle.sha256);
    (corpus, serde_json::from_slice(&oracle).unwrap())
}

fn short(name: &str) -> &str {
    let name = name.rsplit_once('.').map_or(name, |(_, last)| last);
    name.trim_matches(['(', ')'])
}

#[test]
fn the_oracle_is_pinned_and_labels_the_direct_dependents_of_bind() {
    let (corpus, oracle) = pinned("fstoolkit");
    assert_eq!(oracle.commit, corpus.commit);
    assert_eq!(
        digest(&std::fs::read(root().join("benchmarks/fsharp/LICENSE.fstoolkit")).unwrap()),
        corpus.license_file.sha256
    );
    assert_eq!(
        digest(&std::fs::read(root().join("toolchain/fsharp/Collect.fs")).unwrap()),
        corpus.profile.collect_source_sha256
    );
    let mut labelled = Vec::new();
    for site in &oracle.sites {
        let shape = Shape {
            caller_kind: site.caller_kind.clone(),
            target_kind: site.target_kind.clone(),
            full: site.full,
        };
        assert_eq!(
            corpus.supported_shapes.contains(&shape),
            site.expect() == Expect::Edge
        );
        labelled.push(shape);
    }
    for (index, shape) in corpus.supported_shapes.iter().enumerate() {
        assert!(labelled.contains(shape), "a shape without a label");
        assert!(!corpus.supported_shapes[..index].contains(shape));
    }
    let bind: BTreeSet<_> = oracle
        .sites
        .iter()
        .filter(|site| site.target_kind == "function" && short(&site.target) == "bind")
        .map(|site| {
            (
                site.caller.as_str(),
                site.caller_kind.as_str(),
                site.expect(),
            )
        })
        .collect();
    assert_eq!(
        bind,
        [
            ("Result.(>>=)", "function", Expect::Edge),
            ("ResultBuilder.Bind", "member", Expect::CallerNotANode),
        ]
        .into()
    );
    let binder = oracle
        .sites
        .iter()
        .find(|site| site.caller == "Result.bind")
        .unwrap();
    assert_eq!(binder.text, "binder");
    assert_eq!(binder.expect(), Expect::NoStaticTarget);
}

fn git(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .current_dir(directory)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn prepared(corpus: &Corpus) -> FSharpProfile {
    let variable = |name| std::env::var_os(name).unwrap_or_else(|| panic!("{name}"));
    let pinned = &corpus.profile;
    let output = Command::new("python3")
        .arg("-I")
        .arg(root().join("toolchain/fsharp/profile.py"))
        .arg(variable("CODEMAP_FSHARP_DOTNET"))
        .args([&pinned.sdk_version, &pinned.runtime_version])
        .arg(variable("CODEMAP_FSHARP_HELPER"))
        .arg(&pinned.language_version)
        .arg(pinned.defines.join(","))
        .args(&corpus.compilation_order)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let profile: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let helper = &profile["helper"]["files"];
    assert_eq!(helper["collect.dll"], pinned.helper_sha256.as_str());
    assert_eq!(
        helper["FSharp.Compiler.Service.dll"],
        pinned.platform().compiler_service_sha256.as_str()
    );
    let references: BTreeMap<_, _> = profile["references"]
        .as_array()
        .unwrap()
        .iter()
        .map(|reference| (reference["path"].as_str().unwrap(), &reference["sha256"]))
        .collect();
    assert_eq!(
        *references["FSharp.Core.dll"],
        pinned.platform().fsharp_core_sha256.as_str()
    );
    assert_eq!(references.len(), pinned.reference_count);
    let listing: Vec<_> = references
        .iter()
        .map(|(name, sha256)| format!("{}  {name}", sha256.as_str().unwrap()))
        .collect();
    let listing = listing.join("\n") + "\n";
    assert_eq!(
        digest(listing.as_bytes()),
        pinned.platform().references_sha256
    );
    serde_json::from_value(profile).unwrap()
}

fn extract(checkout: &Path, profile: &FSharpProfile) -> Snapshot {
    let options = ExtractOptions {
        path: checkout.to_owned(),
        calls_required: true,
        language: Language::FSharp,
        measures: false,
        twins: false,
    };
    extract_fsharp(&options, false, profile).unwrap()
}

/// Both snapshots of one pinned tree, from two independent checkouts.
fn two_snapshots(corpus: &Corpus, checkout: &str) -> [Snapshot; 2] {
    let snapshots = extract_twice(corpus, checkout);
    let [snapshot, again] = &snapshots;
    assert!(
        to_json(snapshot).unwrap() == to_json(again).unwrap(),
        "snapshots differ"
    );
    let identity = snapshot.identity.fsharp.as_ref().unwrap();
    let pins = corpus.profile.platform();
    assert_eq!(identity.runtime_sha256, pins.runtime_sha256);
    assert_eq!(identity.project_sha256, pins.project_sha256);
    assert_eq!(identity.evidence_sha256, corpus.profile.evidence_sha256);
    assert_eq!(identity.system_sha256.is_some(), cfg!(target_os = "linux"));
    let facts = (&snapshot.nodes, &snapshot.edges, &snapshot.call_sites);
    let facts = serde_json::to_string(&(facts, &snapshot.report)).unwrap();
    let facts = facts.replace(&snapshot.identity.extractor_version, "");
    assert_eq!(digest(facts.as_bytes()), corpus.profile.facts_sha256);
    snapshots
}

fn extract_twice(corpus: &Corpus, checkout: &str) -> [Snapshot; 2] {
    let first = PathBuf::from(std::env::var_os(checkout).expect("checkout"));
    assert_eq!(git(&first, &["rev-parse", "HEAD"]), corpus.commit);
    assert_eq!(git(&first, &["rev-parse", "HEAD^{tree}"]), corpus.tree);
    for (path, sha256) in &corpus.source_files {
        assert_eq!(digest(&std::fs::read(first.join(path)).unwrap()), *sha256);
    }
    let second = tempfile::tempdir().unwrap();
    git(second.path(), &["init", "-q"]);
    git(
        second.path(),
        &["fetch", "-q", "--depth=1", first.to_str().unwrap(), "HEAD"],
    );
    git(second.path(), &["checkout", "-q", "--detach", "FETCH_HEAD"]);
    git(
        second.path(),
        &["remote", "add", "origin", &corpus.repository],
    );
    let profile = prepared(corpus);
    std::thread::scope(|scope| {
        [first.as_path(), second.path()]
            .map(|checkout| scope.spawn(|| extract(checkout, &profile)))
            .map(|extraction| extraction.join().unwrap())
    })
}

type Call<'a> = (&'a str, usize, &'a str, &'a str, &'a str);

/// Every call edge as (path, offset, caller, target path, target).
fn emitted(snapshot: &Snapshot) -> BTreeSet<Call<'_>> {
    let nodes: BTreeMap<_, _> = snapshot.nodes.iter().map(|node| (&node.id, node)).collect();
    snapshot
        .edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Calls)
        .map(|edge| {
            let target = nodes[&edge.to];
            (
                edge.provenance.rel_path.as_str(),
                edge.provenance.span.start_byte,
                nodes[&edge.from].name.as_str(),
                target.provenance.rel_path.as_str(),
                target.name.as_str(),
            )
        })
        .collect()
}

/// Every labelled edge, in the shape of [`emitted`].
fn expected(oracle: &Oracle) -> BTreeSet<Call<'_>> {
    oracle
        .sites
        .iter()
        .filter(|site| site.expect() == Expect::Edge)
        .map(|site| {
            (
                site.path.as_str(),
                site.start_byte,
                short(&site.caller),
                site.target_path.as_deref().unwrap(),
                short(&site.target),
            )
        })
        .collect()
}

/// (labelled dependents, those that are call edges in the snapshot).
type Found<'a> = BTreeMap<&'a str, (usize, usize)>;

/// Functions whose labelled dependents are partly or wholly missing from the
/// graph: an upstream query answers with too few names, or with none.
fn short_answers<'a>(oracle: &'a Oracle, edges: &BTreeSet<Call>) -> Found<'a> {
    let mut dependents = Found::new();
    for site in &oracle.sites {
        if site.target_kind == "function" {
            let (total, found) = dependents.entry(short(&site.target)).or_default();
            *total += 1;
            *found += usize::from(
                edges
                    .iter()
                    .any(|(path, start, ..)| *path == site.path && *start == site.start_byte),
            );
        }
    }
    dependents
        .into_iter()
        .filter(|(_, (total, found))| found < total)
        .collect()
}

/// The nodes other than files are exactly the labelled functions and modules,
/// each spanning the line of its name. The span starts at the documentation
/// comment, so its first line is not the line of the name.
fn check_nodes(oracle: &Oracle, snapshot: &Snapshot) {
    let mut nodes: BTreeMap<_, _> = snapshot
        .nodes
        .iter()
        .filter(|node| node.kind != NodeKind::File)
        .map(|node| {
            let (_, name) = node.symbol_key.split_once('#').unwrap();
            let place = &node.provenance;
            ((place.rel_path.as_str(), name.to_owned()), node)
        })
        .collect();
    for declaration in &oracle.declarations {
        let kind = match declaration.kind.as_str() {
            "function" => NodeKind::Function,
            "module" => NodeKind::Module,
            _ => continue,
        };
        let scope = declaration.container.replace('.', "::");
        let name = declaration.name.trim_matches(['(', ')']);
        let name = format!("{scope}::{name}");
        let node = nodes
            .remove(&(declaration.path.as_str(), name.clone()))
            .unwrap_or_else(|| panic!("{name} is not a node"));
        assert_eq!(node.kind, kind, "{name}");
        let span = &node.provenance.span;
        assert!(
            (span.start_line as usize..=span.end_line as usize).contains(&declaration.line),
            "{name} spans {span:?}"
        );
    }
    assert!(nodes.is_empty(), "unlabelled nodes: {:?}", nodes.keys());
}

#[test]
#[ignore = "needs the prepared F# compiler and the pinned public checkout"]
fn the_public_corpus_scores_as_recorded() {
    let (corpus, oracle) = pinned("fstoolkit");
    let [snapshot, _] = two_snapshots(&corpus, "CODEMAP_FSHARP_CORPUS");
    let bytes = to_json(&snapshot).unwrap();
    validate(&snapshot).unwrap();
    let identity = snapshot.identity.fsharp.as_ref().unwrap();
    assert_eq!(identity.target_framework, corpus.profile.target_framework);
    assert_eq!(identity.compiler_version, corpus.profile.compiler_version);

    let edges = emitted(&snapshot);
    let expected = expected(&oracle);
    let false_edges: Vec<_> = edges.difference(&expected).collect();
    let missed_edges: Vec<_> = expected.difference(&edges).collect();

    let recorded: BTreeMap<_, _> = snapshot
        .call_sites
        .iter()
        .map(|site| {
            let span = &site.span;
            (
                (site.rel_path.as_str(), span.start_byte, span.end_byte),
                site.category,
            )
        })
        .collect();
    let labelled: BTreeMap<_, _> = oracle
        .sites
        .iter()
        .map(|site| ((site.path.as_str(), site.start_byte, site.end_byte), site))
        .collect();
    let unlabelled: Vec<_> = recorded
        .keys()
        .filter(|key| !labelled.contains_key(*key))
        .collect();
    let mut unrecorded = Vec::new();
    let mut by_expectation: BTreeMap<Expect, usize> = BTreeMap::new();
    for (key, site) in &labelled {
        *by_expectation.entry(site.expect()).or_default() += 1;
        let Some(category) = recorded.get(key) else {
            unrecorded.push(site.text.as_str());
            continue;
        };
        assert_eq!(*category, site.expect().category(), "{}", site.text);
    }

    let short_answers = short_answers(&oracle, &edges);
    check_nodes(&oracle, &snapshot);
    let dependencies = labelled
        .values()
        .filter(|site| site.expect().is_corpus_dependency())
        .count();
    println!(
        "snapshot {} ({} bytes, sha256 {})",
        snapshot.identity.snapshot_id,
        bytes.len(),
        digest(bytes.as_bytes())
    );
    println!(
        "edges {}, false {false_edges:?}, missed {missed_edges:?}",
        edges.len()
    );
    println!(
        "edges found of labelled corpus dependencies: {}/{dependencies}",
        expected.intersection(&edges).count()
    );
    println!(
        "sites recorded {}/{}, unrecorded {unrecorded:?}, unlabelled {unlabelled:?}",
        labelled.len() - unrecorded.len(),
        labelled.len()
    );
    println!("labels {by_expectation:?}");
    println!("functions with missing dependents (total, found) {short_answers:?}");

    assert_eq!(false_edges, [] as [&Call; 0]);
    assert_eq!(missed_edges, [] as [&Call; 0]);
    assert_eq!(unlabelled, [] as [&(&str, usize, usize); 0]);
    // Known gaps. A change that closes one must change its line here.
    assert_eq!((edges.len(), dependencies), (11, 24));
    assert_eq!(unrecorded, ["TryCreate"]);
    assert_eq!(
        short_answers,
        [
            ("bind", (2, 1)),
            ("map", (3, 2)),
            ("ofChoice", (1, 0)),
            ("zip", (1, 0)),
        ]
        .into()
    );
}
