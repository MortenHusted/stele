//! Coverage gap analysis: three-state classification of files and
//! declarations, prefix/exclude filtering with fail-closed typo checks, and
//! deterministic Markdown and JSON rendering.

use std::collections::BTreeMap;

use codemap_graph::{FileRecord, Node, NodeKind, Snapshot, schema::TypeKind};
use stele_plan::{
    ExceptionKind, Statement, StatementKind,
    gaps::{Coverage, CoverageCounts, GapOptions, UnmappedSymbol, gaps},
};

fn base_snapshot() -> Snapshot {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../codemap-topology/tests/fixtures/rust.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn multi_file_snapshot() -> Snapshot {
    let mut snapshot = base_snapshot();

    let unused_idx = snapshot
        .nodes
        .iter()
        .position(|node| node.name == "unused")
        .unwrap();
    let mut greeter = snapshot.nodes.remove(unused_idx);
    let mut hello = greeter.clone();
    greeter.kind = NodeKind::Type(TypeKind::Struct);
    greeter.name = "Greeter".into();
    greeter.id = "rust:type:src/main.rs#Greeter".into();
    greeter.symbol_key = "rust:src/main.rs#Greeter".into();
    hello.kind = NodeKind::Method;
    hello.name = "hello".into();
    hello.id = "rust:method:src/main.rs#Greeter::hello".into();
    hello.symbol_key = "rust:src/main.rs#Greeter::hello".into();
    let span = &mut hello.provenance.span;
    (
        span.start_byte,
        span.end_byte,
        span.start_line,
        span.end_line,
    ) = (220, 260, 23, 26);

    let mut import_ref = greeter.clone();
    import_ref.kind = NodeKind::ImportRef;
    import_ref.name = "std::fmt".into();
    import_ref.id = "rust:importref:src/main.rs#std::fmt".into();
    import_ref.symbol_key = "rust:src/main.rs#std::fmt".into();

    snapshot.files.push(FileRecord {
        rel_path: "src/lib.rs".into(),
        sha256: "lib-hash".into(),
        byte_len: 120,
    });
    let template = snapshot
        .nodes
        .iter()
        .find(|node| node.name == "entry")
        .unwrap()
        .clone();
    let mut lib_file = snapshot
        .nodes
        .iter()
        .find(|node| node.kind == NodeKind::File)
        .unwrap()
        .clone();
    lib_file.id = "rust:file:src/lib.rs".into();
    lib_file.name = "src/lib.rs".into();
    lib_file.symbol_key = "rust:src/lib.rs#src/lib.rs".into();
    lib_file.provenance.rel_path = "src/lib.rs".into();

    let mut lib_b = template.clone();
    lib_b.id = "rust:function:src/lib.rs#beta".into();
    lib_b.name = "beta".into();
    lib_b.symbol_key = "rust:src/lib.rs#beta".into();
    lib_b.provenance.rel_path = "src/lib.rs".into();
    lib_b.provenance.span.start_byte = 50;
    lib_b.provenance.span.end_byte = 100;
    lib_b.provenance.span.start_line = 12;
    lib_b.provenance.span.end_line = 18;

    let mut lib_a = template.clone();
    lib_a.id = "rust:function:src/lib.rs#alpha".into();
    lib_a.name = "alpha".into();
    lib_a.symbol_key = "rust:src/lib.rs#alpha".into();
    lib_a.provenance.rel_path = "src/lib.rs".into();
    lib_a.provenance.span.start_byte = 10;
    lib_a.provenance.span.end_byte = 40;
    lib_a.provenance.span.start_line = 3;
    lib_a.provenance.span.end_line = 8;

    snapshot.files.push(FileRecord {
        rel_path: "tests/helper.rs".into(),
        sha256: "helper-hash".into(),
        byte_len: 80,
    });
    let mut helper = template;
    helper.id = "rust:function:tests/helper.rs#setup".into();
    helper.name = "setup".into();
    helper.symbol_key = "rust:tests/helper.rs#setup".into();
    helper.provenance.rel_path = "tests/helper.rs".into();
    helper.provenance.span.start_byte = 0;
    helper.provenance.span.end_byte = 60;
    helper.provenance.span.start_line = 1;
    helper.provenance.span.end_line = 5;

    snapshot
        .nodes
        .extend([greeter, hello, import_ref, lib_file, lib_b, lib_a, helper]);
    snapshot
}

fn definition(id: &str, realized_by: &[&str]) -> (String, Statement) {
    (
        id.into(),
        Statement {
            id: id.into(),
            text: format!("{id} holds."),
            file: "intent/catalog.stele".into(),
            line: 1,
            kind: StatementKind::Definition {
                refines: "goal".into(),
                terms: Vec::new(),
            },
            realized_by: realized_by.iter().map(|s| (*s).to_string()).collect(),
        },
    )
}

fn exception(id: &str, realized_by: &[&str]) -> (String, Statement) {
    (
        id.into(),
        Statement {
            id: id.into(),
            text: format!("{id} exception."),
            file: "intent/catalog.stele".into(),
            line: 2,
            kind: StatementKind::Exception {
                narrows: "entry_def".into(),
                kind: ExceptionKind::HoldsInstead,
                channels: vec!["cli".into()],
            },
            realized_by: realized_by.iter().map(|s| (*s).to_string()).collect(),
        },
    )
}

fn term(id: &str, realized_by: &[&str]) -> (String, Statement) {
    (
        id.into(),
        Statement {
            id: id.into(),
            text: format!("{id} vocabulary."),
            file: "intent/catalog.stele".into(),
            line: 3,
            kind: StatementKind::Term {
                aliases: vec![id.into()],
                relates: Vec::new(),
            },
            realized_by: realized_by.iter().map(|s| (*s).to_string()).collect(),
        },
    )
}

#[test]
fn classifies_exact_enclosing_file_and_unmapped_coverage_across_statement_kinds() {
    let snapshot = multi_file_snapshot();
    let catalog = BTreeMap::from([
        definition("entry_def", &["rust:src/main.rs#entry"]),
        term("greeter_term", &["rust:src/main.rs#Greeter"]),
        exception("lib_exc", &["src/lib.rs"]),
    ]);

    let report = gaps(&catalog, &[snapshot], &GapOptions::default()).unwrap();

    assert_eq!(Coverage::MappedExact.as_str(), "mapped_exact");
    assert_eq!(Coverage::MappedByFile.as_str(), "mapped_by_file");
    assert_eq!(Coverage::Unmapped.as_str(), "unmapped");

    assert_eq!(
        report.files,
        CoverageCounts {
            mapped_exact: 1,
            mapped_by_file: 1,
            unmapped: 1,
            total: 3,
        }
    );
    assert_eq!(
        report.symbols,
        CoverageCounts {
            mapped_exact: 3,
            mapped_by_file: 2,
            unmapped: 3,
            total: 8,
        }
    );
    assert_eq!(report.unmapped_files, vec!["tests/helper.rs"]);
    assert_eq!(
        report.unmapped_symbols,
        BTreeMap::from([
            (
                "src/main.rs".into(),
                vec![
                    UnmappedSymbol {
                        symbol_key: "rust:src/main.rs#demo".into(),
                        name: "demo".into(),
                        kind: "module".into(),
                        line: 1,
                    },
                    UnmappedSymbol {
                        symbol_key: "rust:src/main.rs#work".into(),
                        name: "work".into(),
                        kind: "function".into(),
                        line: 11,
                    },
                ],
            ),
            (
                "tests/helper.rs".into(),
                vec![UnmappedSymbol {
                    symbol_key: "rust:tests/helper.rs#setup".into(),
                    name: "setup".into(),
                    kind: "function".into(),
                    line: 1,
                }],
            ),
        ])
    );
    assert_eq!(
        report.mapped_by_file_symbols,
        BTreeMap::from([(
            "src/lib.rs".into(),
            vec![
                UnmappedSymbol {
                    symbol_key: "rust:src/lib.rs#alpha".into(),
                    name: "alpha".into(),
                    kind: "function".into(),
                    line: 3,
                },
                UnmappedSymbol {
                    symbol_key: "rust:src/lib.rs#beta".into(),
                    name: "beta".into(),
                    kind: "function".into(),
                    line: 12,
                },
            ],
        )])
    );
}

#[test]
fn missing_symbol_anchor_does_not_mark_file_as_mapped_exact() {
    let snapshot = base_snapshot();
    let catalog = BTreeMap::from([definition("ghost_def", &["rust:src/main.rs#ghost"])]);

    let report = gaps(&catalog, &[snapshot], &GapOptions::default()).unwrap();

    assert_eq!(
        report.files,
        CoverageCounts {
            mapped_exact: 0,
            mapped_by_file: 0,
            unmapped: 1,
            total: 1,
        }
    );
    assert_eq!(report.unmapped_files, vec!["src/main.rs"]);
    assert_eq!(report.symbols.unmapped, 4);
}

#[test]
fn file_with_both_file_anchor_and_exact_symbol_anchor_separates_declaration_states() {
    let snapshot = base_snapshot();
    let catalog = BTreeMap::from([definition(
        "mixed_def",
        &["src/main.rs", "rust:src/main.rs#entry"],
    )]);

    let report = gaps(&catalog, &[snapshot], &GapOptions::default()).unwrap();

    assert_eq!(
        report.files,
        CoverageCounts {
            mapped_exact: 1,
            mapped_by_file: 0,
            unmapped: 0,
            total: 1,
        }
    );
    assert_eq!(
        report.symbols,
        CoverageCounts {
            mapped_exact: 1,
            mapped_by_file: 3,
            unmapped: 0,
            total: 4,
        }
    );
    assert_eq!(report.unmapped_files, Vec::<String>::new());
    assert_eq!(report.unmapped_symbols, BTreeMap::new());
    assert_eq!(report.mapped_by_file_symbols["src/main.rs"].len(), 3);
}

#[test]
fn prefix_and_exclude_scope_filtering_and_fail_closed_validation() {
    let snapshot = multi_file_snapshot();
    let catalog = BTreeMap::from([definition("entry_def", &["rust:src/main.rs#entry"])]);

    let scoped = gaps(
        &catalog,
        std::slice::from_ref(&snapshot),
        &GapOptions {
            prefixes: vec!["src/".into()],
            excludes: vec!["src/lib.rs".into()],
        },
    )
    .unwrap();
    assert_eq!(scoped.prefixes, vec!["src/"]);
    assert_eq!(scoped.excludes, vec!["src/lib.rs"]);
    assert_eq!(scoped.excluded_files, 1);
    assert_eq!(scoped.files.total, 1);
    assert_eq!(scoped.files.mapped_exact, 1);
    assert_eq!(scoped.symbols.total, 5);

    let exclude_dir = gaps(
        &catalog,
        std::slice::from_ref(&snapshot),
        &GapOptions {
            prefixes: Vec::new(),
            excludes: vec!["tests".into()],
        },
    )
    .unwrap();
    assert_eq!(exclude_dir.excluded_files, 1);
    assert_eq!(exclude_dir.files.total, 2);
    assert_eq!(exclude_dir.unmapped_files, vec!["src/lib.rs"]);

    for bad_exclude in ["", "  ", "/src/", "src\\lib.rs", "../tests/", "a/../b"] {
        let err = gaps(
            &catalog,
            std::slice::from_ref(&snapshot),
            &GapOptions {
                prefixes: Vec::new(),
                excludes: vec![bad_exclude.into()],
            },
        )
        .unwrap_err();
        assert!(
            err.contains("--exclude"),
            "expected --exclude error for {bad_exclude:?}, got {err}"
        );
    }

    for bad_prefix in ["", "/src", "src\\main.rs", "..", "src/../lib"] {
        let err = gaps(
            &catalog,
            std::slice::from_ref(&snapshot),
            &GapOptions {
                prefixes: vec![bad_prefix.into()],
                excludes: Vec::new(),
            },
        )
        .unwrap_err();
        assert!(
            err.contains("--prefix"),
            "expected --prefix error for {bad_prefix:?}, got {err}"
        );
    }

    let typo_exclude = gaps(
        &catalog,
        std::slice::from_ref(&snapshot),
        &GapOptions {
            prefixes: Vec::new(),
            excludes: vec!["test/".into()],
        },
    )
    .unwrap_err();
    assert!(
        typo_exclude.contains("matches no file"),
        "expected unmatched exclude error, got {typo_exclude}"
    );

    let typo_prefix = gaps(
        &catalog,
        std::slice::from_ref(&snapshot),
        &GapOptions {
            prefixes: vec!["crates/".into()],
            excludes: Vec::new(),
        },
    )
    .unwrap_err();
    assert!(
        typo_prefix.contains("matches no file"),
        "expected unmatched prefix error, got {typo_prefix}"
    );

    let partial_stem = gaps(
        &catalog,
        &[snapshot],
        &GapOptions {
            prefixes: vec!["src/ma".into()],
            excludes: Vec::new(),
        },
    )
    .unwrap_err();
    assert!(partial_stem.contains("matches no file"), "{partial_stem}");
}

#[test]
fn markdown_and_json_outputs_are_deterministic_and_report_counts_first() {
    let snapshot = multi_file_snapshot();
    let catalog = BTreeMap::from([
        definition("entry_def", &["rust:src/main.rs#entry"]),
        term("greeter_term", &["rust:src/main.rs#Greeter"]),
        exception("lib_exc", &["src/lib.rs"]),
    ]);

    let report = gaps(
        &catalog,
        &[snapshot],
        &GapOptions {
            prefixes: vec!["src/".into()],
            excludes: Vec::new(),
        },
    )
    .unwrap();

    let md = report.markdown();
    let summary_pos = md.find("## Summary").unwrap();
    let unmapped_files_pos = md.find("## Unmapped files").unwrap();
    let unmapped_decls_pos = md.find("## Unmapped declarations").unwrap();
    let file_covered_pos = md.find("## Declarations mapped only by file").unwrap();
    assert!(summary_pos < unmapped_files_pos);
    assert!(unmapped_files_pos < unmapped_decls_pos);
    assert!(unmapped_decls_pos < file_covered_pos);
    assert!(md.contains("Scope: prefix `src/`."), "{md}");
    assert!(
        md.contains("- Files: 1 mapped exact, 1 mapped by file, 0 unmapped (2 total)"),
        "{md}"
    );
    assert!(
        md.contains("- Declarations: 3 mapped exact, 2 mapped by file, 2 unmapped (7 total)"),
        "{md}"
    );
    assert!(
        md.contains("### `src/main.rs`\n\n- `rust:src/main.rs#demo` (module, line 1)\n- `rust:src/main.rs#work` (function, line 11)\n"),
        "{md}"
    );
    assert!(
        md.contains("### `src/lib.rs`\n\n- `rust:src/lib.rs#alpha` (function, line 3)\n- `rust:src/lib.rs#beta` (function, line 12)\n"),
        "{md}"
    );

    assert_eq!(
        report.json(),
        serde_json::json!({
            "scope": {
                "prefixes": ["src/"],
                "excludes": [],
                "excluded_files": 0,
            },
            "files": {
                "mapped_exact": 1,
                "mapped_by_file": 1,
                "unmapped": 0,
                "total": 2,
            },
            "symbols": {
                "mapped_exact": 3,
                "mapped_by_file": 2,
                "unmapped": 2,
                "total": 7,
            },
            "unmapped_files": [],
            "unmapped_symbols": {
                "src/main.rs": [
                    {
                        "symbol_key": "rust:src/main.rs#demo",
                        "name": "demo",
                        "kind": "module",
                        "line": 1,
                    },
                    {
                        "symbol_key": "rust:src/main.rs#work",
                        "name": "work",
                        "kind": "function",
                        "line": 11,
                    },
                ],
            },
            "mapped_by_file_symbols": {
                "src/lib.rs": [
                    {
                        "symbol_key": "rust:src/lib.rs#alpha",
                        "name": "alpha",
                        "kind": "function",
                        "line": 3,
                    },
                    {
                        "symbol_key": "rust:src/lib.rs#beta",
                        "name": "beta",
                        "kind": "function",
                        "line": 12,
                    },
                ],
            },
        })
    );
}

#[test]
fn ties_on_the_same_line_sort_by_symbol_key() {
    let mut snapshot = base_snapshot();
    let mut first = snapshot
        .nodes
        .iter()
        .find(|node| node.name == "work")
        .unwrap()
        .clone();
    let mut second: Node = first.clone();
    first.name = "zeta".into();
    first.symbol_key = "rust:src/main.rs#zeta".into();
    first.id = "rust:function:src/main.rs#zeta".into();
    first.provenance.span.start_line = 15;
    second.name = "alpha".into();
    second.symbol_key = "rust:src/main.rs#alpha".into();
    second.id = "rust:function:src/main.rs#alpha".into();
    second.provenance.span.start_line = 15;
    snapshot.nodes.retain(|node| node.kind == NodeKind::File);
    snapshot.nodes.extend([first, second]);

    let report = gaps(&BTreeMap::new(), &[snapshot], &GapOptions::default()).unwrap();
    let keys: Vec<&str> = report.unmapped_symbols["src/main.rs"]
        .iter()
        .map(|s| s.symbol_key.as_str())
        .collect();
    assert_eq!(keys, ["rust:src/main.rs#alpha", "rust:src/main.rs#zeta"]);
}
