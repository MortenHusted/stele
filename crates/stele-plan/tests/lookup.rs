//! Catalog lookup: case-insensitive search across IDs, aliases, wording and
//! `realized_by` anchors, reverse references, exact-match ordering, kind
//! filtering, and Markdown/JSON rendering.

use std::collections::BTreeMap;

use stele_plan::{
    load_catalog,
    lookup::{LookupKind, MatchField, lookup},
};

const CATALOG: &str = r#"catalog domain {
  channel cli {
    text: "The command line interface."
  }
  term snapshot {
    text: "A deterministic structural extraction of a pinned repository tree."
    aliases: ["Code snapshot", "Graph"]
    realized_by: ["crates/codemap-graph/src/schema.rs"]
  }
  term snapshot_edge {
    text: "A source-backed relation between two nodes in a snapshot."
    aliases: ["Proven edge"]
    relates: [snapshot]
    realized_by: ["rust:crates/codemap-graph/src/schema.rs#Edge"]
  }
  intent facts_are_deterministic {
    text: "Repeat extraction of a pinned commit produces identical facts."
  }
  definition snapshot_is_deterministic {
    refines: facts_are_deterministic
    terms: [snapshot, snapshot_edge]
    realized_by: ["crates/codemap/src/extract.rs"]
    text: "Extracting the same clean commit twice yields byte-identical snapshot JSON."
  }
  exception dirty_snapshot_differs {
    narrows: snapshot_is_deterministic
    kind: holds_instead
    channels: [cli]
    text: "A dirty working tree snapshot is keyed by its content hash."
  }
}
"#;

fn catalog() -> BTreeMap<String, stele_plan::Statement> {
    let files = BTreeMap::from([("intent/catalog.stele".to_string(), CATALOG.to_string())]);
    load_catalog(&files, "intent/catalog.stele").unwrap()
}

#[test]
fn lookup_matches_id_alias_text_and_realized_by_with_exact_ordering() {
    let cat = catalog();
    let standings = BTreeMap::from([
        ("snapshot".to_string(), "verified".to_string()),
        ("snapshot_edge".to_string(), "verified".to_string()),
        (
            "snapshot_is_deterministic".to_string(),
            "unverified".to_string(),
        ),
    ]);

    let by_id = lookup(&cat, &standings, Some("SNAPSHOT"), None);
    let ids: Vec<&str> = by_id.matches.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "snapshot",
            "dirty_snapshot_differs",
            "snapshot_edge",
            "snapshot_is_deterministic",
        ]
    );
    assert_eq!(by_id.matches[0].standing.as_deref(), Some("verified"));
    assert_eq!(
        by_id.matches[0].matched_in,
        [MatchField::Id, MatchField::Alias]
    );
    assert_eq!(
        by_id.matches[0].referenced_by,
        ["snapshot_edge", "snapshot_is_deterministic"]
    );
    assert_eq!(
        by_id.matches[2].matched_in,
        [MatchField::Id, MatchField::Text]
    );
    assert_eq!(by_id.matches[3].referenced_by, ["dirty_snapshot_differs"]);

    let by_alias = lookup(&cat, &standings, Some("proven edge"), None);
    assert_eq!(by_alias.matches.len(), 1);
    assert_eq!(by_alias.matches[0].id, "snapshot_edge");
    assert_eq!(by_alias.matches[0].matched_in, [MatchField::Alias]);

    let by_anchor = lookup(&cat, &standings, Some("schema.rs#edge"), None);
    assert_eq!(by_anchor.matches.len(), 1);
    assert_eq!(by_anchor.matches[0].id, "snapshot_edge");
    assert_eq!(by_anchor.matches[0].matched_in, [MatchField::RealizedBy]);

    let exact_alias_first = lookup(&cat, &standings, Some("graph"), None);
    let alias_ids: Vec<&str> = exact_alias_first
        .matches
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(alias_ids, ["snapshot", "snapshot_edge"]);
    assert_eq!(
        exact_alias_first.matches[0].matched_in,
        [MatchField::Alias, MatchField::RealizedBy]
    );
    assert_eq!(
        exact_alias_first.matches[1].matched_in,
        [MatchField::RealizedBy]
    );
}

#[test]
fn lookup_filters_by_kind_and_handles_omitted_or_empty_queries() {
    let cat = catalog();
    let empty_standings = BTreeMap::new();

    let all_terms = lookup(&cat, &empty_standings, None, Some(LookupKind::Term));
    let ids: Vec<&str> = all_terms.matches.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["snapshot", "snapshot_edge"]);
    assert!(all_terms.matches.iter().all(|m| m.matched_in.is_empty()));

    let empty_query = lookup(&cat, &empty_standings, Some(""), Some(LookupKind::Term));
    assert_eq!(empty_query.matches, all_terms.matches);
    assert_eq!(empty_query.query, None);

    let none = lookup(&cat, &empty_standings, Some("nonexistent"), None);
    assert_eq!(none.matches, []);
    assert!(none.markdown().contains("No matches for `nonexistent`."));
}

#[test]
fn lookup_renders_markdown_and_json() {
    let cat = catalog();
    let standings = BTreeMap::from([("snapshot_edge".to_string(), "verified".to_string())]);
    let result = lookup(
        &cat,
        &standings,
        Some("Proven edge"),
        Some(LookupKind::Term),
    );

    let md = result.markdown();
    assert!(
        md.contains("1 match for `Proven edge` (kind: `term`)."),
        "{md}"
    );
    assert!(md.contains("### `snapshot_edge` (term): verified"), "{md}");
    assert!(md.contains("- Aliases: `Proven edge`"), "{md}");
    assert!(md.contains("- Relates: `snapshot`"), "{md}");
    assert!(
        md.contains("- Realized by: `rust:crates/codemap-graph/src/schema.rs#Edge`"),
        "{md}"
    );
    assert!(
        md.contains("- Referenced by: `snapshot_is_deterministic`"),
        "{md}"
    );
    assert!(md.contains("- Matched in: alias"), "{md}");

    let json = result.json();
    assert_eq!(json["query"], "Proven edge");
    assert_eq!(json["kind"], "term");
    assert_eq!(json["count"], 1);
    assert_eq!(json["matches"][0]["id"], "snapshot_edge");
    assert_eq!(json["matches"][0]["kind"], "term");
    assert_eq!(json["matches"][0]["standing"], "verified");
    assert_eq!(
        json["matches"][0]["aliases"],
        serde_json::json!(["Proven edge"])
    );
    assert_eq!(
        json["matches"][0]["relates"],
        serde_json::json!(["snapshot"])
    );
    assert_eq!(
        json["matches"][0]["referenced_by"],
        serde_json::json!(["snapshot_is_deterministic"])
    );
    assert_eq!(
        json["matches"][0]["matched_in"],
        serde_json::json!(["alias"])
    );
}
