//! rust-analyzer is asked at the called name of a turbofish callee, a
//! parenthesised callee and a path-qualified macro, and the predicate inside
//! `cfg!(..)` is not a call.

use std::collections::{BTreeMap, BTreeSet};

use codemap::schema::{CallSiteCategory, EdgeKind, Language};
use codemap::{ExtractOptions, extract};

mod common;

const SOURCE: &str = r#"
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
        ("src/lib.rs", SOURCE),
    ]
    .map(|(path, content)| (path.to_owned(), content.to_owned()));
    let snapshot = extract(&ExtractOptions {
        path: common::make_repo_with(&files).expect("create fixture"),
        calls_required: true,
        measures: false,
        twins: false,
        language: Language::Rust,
    })
    .expect("semantic extraction");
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
    for called in ["collect", "println"] {
        assert!(
            snapshot
                .call_sites
                .iter()
                .any(|site| site.raw_name == called
                    && site.category == CallSiteCategory::StandardLibrary),
            "{called}: {:?}",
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
