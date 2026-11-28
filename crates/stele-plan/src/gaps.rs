//! Codebase coverage gaps: which files and declarations in a repository
//! snapshot are covered by a catalog's `realized_by` anchors, and which are
//! still unmapped.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

use codemap_graph::{Node, NodeKind, Snapshot};
use serde_json::{Value, json};

use crate::{Statement, anchor_path};

/// How a file or declaration in scope is covered by catalog `realized_by`
/// anchors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    MappedExact,
    MappedByFile,
    Unmapped,
}

impl Coverage {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MappedExact => "mapped_exact",
            Self::MappedByFile => "mapped_by_file",
            Self::Unmapped => "unmapped",
        }
    }
}

/// Scope filters for [`gaps`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GapOptions {
    /// Limit analysis to repository-relative paths under at least one prefix.
    /// Empty means every file in the snapshots.
    pub prefixes: Vec<String>,
    /// Leave out repository-relative paths under any of these prefixes.
    pub excludes: Vec<String>,
}

/// Counts of items in scope across the three [`Coverage`] states.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CoverageCounts {
    pub mapped_exact: usize,
    pub mapped_by_file: usize,
    pub unmapped: usize,
    pub total: usize,
}

impl CoverageCounts {
    const fn record(&mut self, coverage: Coverage) {
        match coverage {
            Coverage::MappedExact => self.mapped_exact += 1,
            Coverage::MappedByFile => self.mapped_by_file += 1,
            Coverage::Unmapped => self.unmapped += 1,
        }
        self.total += 1;
    }
}

/// One declaration in scope that lacks an exact symbol anchor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmappedSymbol {
    pub symbol_key: String,
    pub name: String,
    pub kind: String,
    pub line: u32,
}

/// Repository-wide coverage gap summary and unmapped items.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GapReport {
    pub prefixes: Vec<String>,
    pub excludes: Vec<String>,
    pub excluded_files: usize,
    pub files: CoverageCounts,
    pub symbols: CoverageCounts,
    pub unmapped_files: Vec<String>,
    pub unmapped_symbols: BTreeMap<String, Vec<UnmappedSymbol>>,
    pub mapped_by_file_symbols: BTreeMap<String, Vec<UnmappedSymbol>>,
}

struct Scope<'a> {
    prefixes: Vec<String>,
    excludes: Vec<String>,
    in_scope_files: BTreeSet<&'a str>,
    excluded_files: usize,
}

impl<'a> Scope<'a> {
    fn resolve(snapshots: &'a [Snapshot], options: &GapOptions) -> Result<Self, String> {
        let prefixes = normalize_prefixes(&options.prefixes, "--prefix")?;
        let excludes = normalize_prefixes(&options.excludes, "--exclude")?;

        let all_files: BTreeSet<&str> = snapshots
            .iter()
            .flat_map(|snapshot| &snapshot.files)
            .map(|file| file.rel_path.as_str())
            .collect();

        validate_scope_matches(&all_files, &prefixes, &excludes)?;

        let mut in_scope_files = BTreeSet::new();
        let mut excluded_files = 0;
        for path in all_files {
            if !in_prefix_scope(path, &prefixes) {
                continue;
            }
            if excludes.iter().any(|exclude| matches_prefix(path, exclude)) {
                excluded_files += 1;
                continue;
            }
            in_scope_files.insert(path);
        }

        Ok(Self {
            prefixes,
            excludes,
            in_scope_files,
            excluded_files,
        })
    }
}

fn validate_scope_matches(
    all_files: &BTreeSet<&str>,
    prefixes: &[String],
    excludes: &[String],
) -> Result<(), String> {
    for prefix in prefixes {
        if !all_files.iter().any(|path| matches_prefix(path, prefix)) {
            return Err(format!(
                "prefix `{prefix}` matches no file in the snapshots"
            ));
        }
    }
    for exclude in excludes {
        if !all_files.iter().any(|path| matches_prefix(path, exclude)) {
            return Err(format!(
                "exclude prefix `{exclude}` matches no file in the snapshots; refusing so a typo cannot silently hide code"
            ));
        }
    }
    Ok(())
}

fn in_prefix_scope(path: &str, prefixes: &[String]) -> bool {
    prefixes.is_empty() || prefixes.iter().any(|prefix| matches_prefix(path, prefix))
}

struct AnchorIndex<'a> {
    file_anchors: BTreeSet<&'a str>,
    symbol_anchors: BTreeSet<&'a str>,
    anchored_nodes_by_file: BTreeMap<&'a str, Vec<&'a Node>>,
    exact_anchor_files: BTreeSet<&'a str>,
}

impl<'a> AnchorIndex<'a> {
    fn build(catalog: &'a BTreeMap<String, Statement>, snapshots: &'a [Snapshot]) -> Self {
        let mut file_anchors = BTreeSet::new();
        let mut symbol_anchors = BTreeSet::new();
        for anchor in catalog
            .values()
            .flat_map(|statement| &statement.realized_by)
            .map(String::as_str)
        {
            if anchor.contains(':') {
                symbol_anchors.insert(anchor);
            } else {
                file_anchors.insert(anchor);
            }
        }

        let mut anchored_nodes_by_file: BTreeMap<&str, Vec<&Node>> = BTreeMap::new();
        let mut exact_anchor_files = BTreeSet::new();
        for node in snapshots
            .iter()
            .flat_map(|snapshot| &snapshot.nodes)
            .filter(|node| is_declaration(node))
        {
            if symbol_anchors.contains(node.symbol_key.as_str()) {
                anchored_nodes_by_file
                    .entry(node.provenance.rel_path.as_str())
                    .or_default()
                    .push(node);
                exact_anchor_files.insert(anchor_path(node.symbol_key.as_str()));
            }
        }

        Self {
            file_anchors,
            symbol_anchors,
            anchored_nodes_by_file,
            exact_anchor_files,
        }
    }

    fn classify_file(&self, rel_path: &str) -> Coverage {
        if self.exact_anchor_files.contains(rel_path) {
            Coverage::MappedExact
        } else if self.file_anchors.contains(rel_path) {
            Coverage::MappedByFile
        } else {
            Coverage::Unmapped
        }
    }

    fn classify_declaration(&self, node: &Node) -> Coverage {
        let rel_path = node.provenance.rel_path.as_str();
        if self.symbol_anchors.contains(node.symbol_key.as_str())
            || self
                .anchored_nodes_by_file
                .get(rel_path)
                .is_some_and(|anchors| anchors.iter().any(|outer| within(node, outer)))
        {
            Coverage::MappedExact
        } else if self.file_anchors.contains(rel_path) {
            Coverage::MappedByFile
        } else {
            Coverage::Unmapped
        }
    }
}

/// Measure which files and declarations in `snapshots` are covered by the
/// catalog's `realized_by` anchors, within `options`.
pub fn gaps(
    catalog: &BTreeMap<String, Statement>,
    snapshots: &[Snapshot],
    options: &GapOptions,
) -> Result<GapReport, String> {
    let scope = Scope::resolve(snapshots, options)?;
    let anchors = AnchorIndex::build(catalog, snapshots);

    let mut files = CoverageCounts::default();
    let mut unmapped_files = Vec::new();
    for path in &scope.in_scope_files {
        let coverage = anchors.classify_file(path);
        files.record(coverage);
        if coverage == Coverage::Unmapped {
            unmapped_files.push((*path).to_string());
        }
    }

    let mut symbols = CoverageCounts::default();
    let mut unmapped_symbols: BTreeMap<String, Vec<UnmappedSymbol>> = BTreeMap::new();
    let mut mapped_by_file_symbols: BTreeMap<String, Vec<UnmappedSymbol>> = BTreeMap::new();
    for node in snapshots
        .iter()
        .flat_map(|snapshot| &snapshot.nodes)
        .filter(|node| {
            is_declaration(node)
                && scope
                    .in_scope_files
                    .contains(node.provenance.rel_path.as_str())
        })
    {
        let coverage = anchors.classify_declaration(node);
        symbols.record(coverage);
        match coverage {
            Coverage::MappedExact => {}
            Coverage::MappedByFile => {
                mapped_by_file_symbols
                    .entry(node.provenance.rel_path.clone())
                    .or_default()
                    .push(unmapped_symbol(node));
            }
            Coverage::Unmapped => {
                unmapped_symbols
                    .entry(node.provenance.rel_path.clone())
                    .or_default()
                    .push(unmapped_symbol(node));
            }
        }
    }

    for entries in unmapped_symbols
        .values_mut()
        .chain(mapped_by_file_symbols.values_mut())
    {
        entries.sort_by(|a, b| {
            a.line
                .cmp(&b.line)
                .then_with(|| a.symbol_key.cmp(&b.symbol_key))
        });
    }

    Ok(GapReport {
        prefixes: scope.prefixes,
        excludes: scope.excludes,
        excluded_files: scope.excluded_files,
        files,
        symbols,
        unmapped_files,
        unmapped_symbols,
        mapped_by_file_symbols,
    })
}

const fn is_declaration(node: &Node) -> bool {
    !matches!(node.kind, NodeKind::File | NodeKind::ImportRef)
}

fn within(inner: &Node, outer: &Node) -> bool {
    let (inner_span, outer_span) = (inner.provenance.span, outer.provenance.span);
    inner.provenance.rel_path == outer.provenance.rel_path
        && outer_span.start_byte <= inner_span.start_byte
        && inner_span.end_byte <= outer_span.end_byte
}

fn unmapped_symbol(node: &Node) -> UnmappedSymbol {
    UnmappedSymbol {
        symbol_key: node.symbol_key.clone(),
        name: node.name.clone(),
        kind: node.kind.tag().to_string(),
        line: node.provenance.span.start_line,
    }
}

fn normalize_prefixes(raw: &[String], flag: &str) -> Result<Vec<String>, String> {
    let mut normalized = Vec::with_capacity(raw.len());
    for entry in raw {
        let prefix = entry.trim();
        if prefix.is_empty() {
            return Err(format!("{flag} prefix must not be empty"));
        }
        if prefix.starts_with('/') {
            return Err(format!(
                "{flag} prefix `{prefix}` must be repository-relative (no leading `/`)"
            ));
        }
        if prefix.contains('\\') {
            return Err(format!(
                "{flag} prefix `{prefix}` must use `/` separators, not `\\`"
            ));
        }
        if prefix.split('/').any(|segment| segment == "..") {
            return Err(format!("{flag} prefix `{prefix}` must not contain `..`"));
        }
        normalized.push(prefix.to_string());
    }
    normalized.sort();
    normalized.dedup();
    Ok(normalized)
}

fn matches_prefix(rel_path: &str, prefix: &str) -> bool {
    if prefix.ends_with('/') {
        rel_path.starts_with(prefix)
    } else {
        rel_path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }
}

impl GapReport {
    /// Render the coverage gap report as Markdown, counts first.
    #[must_use]
    pub fn markdown(&self) -> String {
        let mut out = String::from("# Intent coverage gaps\n\n");
        self.write_scope_line(&mut out);

        out.push_str("## Summary\n\n");
        let _ = writeln!(
            out,
            "- Files: {} mapped exact, {} mapped by file, {} unmapped ({} total)",
            self.files.mapped_exact,
            self.files.mapped_by_file,
            self.files.unmapped,
            self.files.total,
        );
        let _ = writeln!(
            out,
            "- Declarations: {} mapped exact, {} mapped by file, {} unmapped ({} total)",
            self.symbols.mapped_exact,
            self.symbols.mapped_by_file,
            self.symbols.unmapped,
            self.symbols.total,
        );

        out.push_str("\n## Unmapped files\n\n");
        if self.unmapped_files.is_empty() {
            out.push_str("None.\n");
        } else {
            for path in &self.unmapped_files {
                let _ = writeln!(out, "- `{path}`");
            }
        }

        out.push_str("\n## Unmapped declarations\n\n");
        if self.unmapped_symbols.is_empty() {
            out.push_str("None.\n");
        } else {
            write_symbol_groups(&mut out, &self.unmapped_symbols);
        }

        if !self.mapped_by_file_symbols.is_empty() {
            out.push_str("\n## Declarations mapped only by file\n\n");
            write_symbol_groups(&mut out, &self.mapped_by_file_symbols);
        }

        out
    }

    fn write_scope_line(&self, out: &mut String) {
        if self.prefixes.is_empty() && self.excludes.is_empty() {
            return;
        }
        let mut parts = Vec::new();
        if !self.prefixes.is_empty() {
            let label = if self.prefixes.len() == 1 {
                "prefix"
            } else {
                "prefixes"
            };
            parts.push(format!("{label} {}", ticked(&self.prefixes)));
        }
        if !self.excludes.is_empty() {
            let noun = if self.excluded_files == 1 {
                "file"
            } else {
                "files"
            };
            parts.push(format!(
                "excluded {} ({} {noun})",
                ticked(&self.excludes),
                self.excluded_files
            ));
        }
        let _ = writeln!(out, "Scope: {}.\n", parts.join("; "));
    }

    /// Render the coverage gap report as JSON.
    #[must_use]
    pub fn json(&self) -> Value {
        json!({
            "scope": {
                "prefixes": self.prefixes,
                "excludes": self.excludes,
                "excluded_files": self.excluded_files,
            },
            "files": counts_json(self.files),
            "symbols": counts_json(self.symbols),
            "unmapped_files": self.unmapped_files,
            "unmapped_symbols": symbol_groups_json(&self.unmapped_symbols),
            "mapped_by_file_symbols": symbol_groups_json(&self.mapped_by_file_symbols),
        })
    }
}

fn write_symbol_groups(out: &mut String, groups: &BTreeMap<String, Vec<UnmappedSymbol>>) {
    for (index, (path, symbols)) in groups.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let _ = writeln!(out, "### `{path}`\n");
        for symbol in symbols {
            let _ = writeln!(
                out,
                "- `{}` ({}, line {})",
                symbol.symbol_key, symbol.kind, symbol.line
            );
        }
    }
}

fn counts_json(counts: CoverageCounts) -> Value {
    json!({
        "mapped_exact": counts.mapped_exact,
        "mapped_by_file": counts.mapped_by_file,
        "unmapped": counts.unmapped,
        "total": counts.total,
    })
}

fn symbol_groups_json(groups: &BTreeMap<String, Vec<UnmappedSymbol>>) -> Value {
    let mut map = serde_json::Map::new();
    for (path, symbols) in groups {
        let items: Vec<Value> = symbols
            .iter()
            .map(|symbol| {
                json!({
                    "symbol_key": symbol.symbol_key,
                    "name": symbol.name,
                    "kind": symbol.kind,
                    "line": symbol.line,
                })
            })
            .collect();
        map.insert(path.clone(), Value::Array(items));
    }
    Value::Object(map)
}

fn ticked(items: &[String]) -> String {
    items
        .iter()
        .map(|item| format!("`{item}`"))
        .collect::<Vec<_>>()
        .join(", ")
}
