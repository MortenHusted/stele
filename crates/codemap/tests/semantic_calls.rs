//! P2 semantic call-impact gate: rust-analyzer must produce exactly the
//! labelled in-repository call graph while retaining external and standard
//! library calls as non-canonical observations.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use codemap::schema::{CallSiteCategory, EdgeKind, FactSource, Snapshot};
use codemap::{ExtractOptions, extract, to_json};
use serde::Deserialize;

mod common;

#[derive(Debug, Deserialize)]
struct ExpectedCalls {
    canonical_edges: BTreeSet<(String, String)>,
    external_observations: BTreeSet<String>,
    standard_library_observations: BTreeSet<String>,
}

/// This test requires rust-analyzer on PATH. It is ignored by default so
/// `cargo test` stays hermetic; run with `cargo test -- --ignored`.
#[test]
#[ignore = "requires rust-analyzer on PATH"]
fn semantic_mode_matches_the_labelled_call_oracle() {
    let expected: ExpectedCalls =
        serde_json::from_str(include_str!("fixtures/calls_cargo/expected.json"))
            .expect("parse expected call oracle");
    let repo = common::make_calls_cargo_repo().expect("create calls cargo repo");
    let snapshot = extract_semantic(&repo);
    let repo2 = common::make_calls_cargo_repo().expect("create independent calls cargo repo");
    let snapshot2 = extract_semantic(&repo2);
    assert_eq!(
        to_json(&snapshot).expect("serialize first semantic snapshot"),
        to_json(&snapshot2).expect("serialize second semantic snapshot"),
        "semantic extraction must be byte-identical across independent checkouts"
    );
    assert_semantic_oracle(&snapshot, &expected);

    let syntax_snapshot = extract(&ExtractOptions {
        path: PathBuf::from(&repo2),
        calls_required: false,
        measures: false,
        twins: false,
        language: codemap::schema::Language::Rust,
    })
    .expect("syntax extraction");
    assert!(
        syntax_snapshot
            .edges
            .iter()
            .all(|edge| edge.kind != EdgeKind::Calls),
        "syntax mode must emit zero calls edges"
    );
}

const CALLED_NAMES: &str = r#"
mod helpers {
    pub fn generic<T>(value: T) -> T { value }
    pub fn plain(value: u32) -> u32 { value }
}
pub struct Holder;
impl Holder {
    pub fn method<T>(&self, value: T) -> T { value }
}
pub fn turbofish(holder: &Holder, items: &[u32]) -> Vec<u32> {
    let _ = helpers::generic::<u32>(1);
    let _ = holder.method::<u32>(1);
    items.iter().copied().collect::<Vec<_>>()
}
pub fn parenthesised() -> u32 { (helpers::plain)(1) }
pub fn qualified_macro() {
    if cfg!(any(unix, windows)) {}
    std::println!("{}", cfg!(all(unix, not(test))));
}
"#;

#[test]
#[ignore = "requires rust-analyzer on PATH"]
fn calls_are_resolved_at_the_called_name() {
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"called_names\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = \"called_names\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", CALLED_NAMES),
    ]
    .map(|(path, content)| (path.to_owned(), content.to_owned()));
    let snapshot = extract_semantic(&common::make_repo_with(&files).expect("create fixture"));
    let symbol_by_id: BTreeMap<_, _> = snapshot
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node.symbol_key.as_str()))
        .collect();
    let name = |id: &str| symbol_by_id[id].trim_start_matches("rust:src/lib.rs#");
    let edges: BTreeSet<_> = snapshot
        .edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Calls)
        .map(|edge| (name(&edge.from), name(&edge.to)))
        .collect();
    assert_eq!(
        edges,
        BTreeSet::from([
            ("turbofish", "helpers::generic"),
            ("turbofish", "Holder::method"),
            ("parenthesised", "helpers::plain"),
        ])
    );
    let standard_library = observations(&snapshot, CallSiteCategory::StandardLibrary);
    for name in ["collect", "println"] {
        assert!(
            standard_library.contains(name),
            "{name}: {:?}",
            snapshot.call_sites
        );
    }
    assert!(
        snapshot
            .call_sites
            .iter()
            .all(|site| !["all", "any", "not"].contains(&site.raw_name.as_str())),
        "a cfg! predicate is not a call: {:?}",
        snapshot.call_sites
    );
}

fn extract_semantic(repo: &std::path::Path) -> Snapshot {
    extract(&ExtractOptions {
        path: repo.to_path_buf(),
        calls_required: true,
        measures: false,
        twins: false,
        language: codemap::schema::Language::Rust,
    })
    .expect("semantic extraction")
}

fn assert_semantic_oracle(snapshot: &Snapshot, expected: &ExpectedCalls) {
    assert!(
        snapshot.identity.tools.rust_analyzer.is_some(),
        "semantic mode must record rust-analyzer version in identity"
    );

    let symbol_by_id: BTreeMap<_, _> = snapshot
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node.symbol_key.as_str()))
        .collect();
    let calls: Vec<_> = snapshot
        .edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Calls)
        .collect();
    let actual_edges: BTreeSet<_> = calls
        .iter()
        .map(|edge| {
            (
                symbol_by_id[edge.from.as_str()].to_string(),
                symbol_by_id[edge.to.as_str()].to_string(),
            )
        })
        .collect();
    assert_eq!(
        actual_edges, expected.canonical_edges,
        "canonical call edges must match the labelled oracle exactly"
    );
    assert!(calls.iter().all(|edge| {
        edge.provenance.fact_source == FactSource::RustAnalyzer
            && symbol_by_id.contains_key(edge.to.as_str())
    }));

    let external = observations(snapshot, CallSiteCategory::ExternalCrate);
    assert_eq!(
        external, expected.external_observations,
        "observations: {:?}",
        snapshot.call_sites
    );
    assert!(
        external.len() >= 3,
        "oracle must cover three external calls"
    );

    let standard_library = observations(snapshot, CallSiteCategory::StandardLibrary);
    assert_eq!(standard_library, expected.standard_library_observations);
    assert!(
        !standard_library.is_empty(),
        "oracle must cover a standard-library call"
    );
}

fn observations(snapshot: &Snapshot, category: CallSiteCategory) -> BTreeSet<String> {
    snapshot
        .call_sites
        .iter()
        .filter(|call| call.category == category)
        .map(|call| call.raw_name.clone())
        .collect()
}
