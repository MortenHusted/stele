//! Searching a catalog's statements and domain terms by ID, alias, wording,
//! or code anchor.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

use serde_json::{Map, Value, json};

use crate::{ExceptionKind, Statement, StatementKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupKind {
    Term,
    Intent,
    Definition,
    Exception,
    Channel,
}

impl LookupKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Term => "term",
            Self::Intent => "intent",
            Self::Definition => "definition",
            Self::Exception => "exception",
            Self::Channel => "channel",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "term" => Some(Self::Term),
            "intent" => Some(Self::Intent),
            "definition" => Some(Self::Definition),
            "exception" => Some(Self::Exception),
            "channel" => Some(Self::Channel),
            _ => None,
        }
    }

    #[must_use]
    pub const fn of(kind: &StatementKind) -> Self {
        match kind {
            StatementKind::Term { .. } => Self::Term,
            StatementKind::Intent => Self::Intent,
            StatementKind::Definition { .. } => Self::Definition,
            StatementKind::Exception { .. } => Self::Exception,
            StatementKind::Channel => Self::Channel,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchField {
    Id,
    Alias,
    Text,
    RealizedBy,
}

impl MatchField {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Alias => "alias",
            Self::Text => "text",
            Self::RealizedBy => "realized_by",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupMatch {
    pub id: String,
    pub kind: LookupKind,
    pub standing: Option<String>,
    pub text: String,
    pub file: String,
    pub line: usize,
    pub aliases: Vec<String>,
    pub relates: Vec<String>,
    pub refines: Option<String>,
    pub terms: Vec<String>,
    pub narrows: Option<String>,
    pub exception_kind: Option<ExceptionKind>,
    pub channels: Vec<String>,
    pub realized_by: Vec<String>,
    pub referenced_by: Vec<String>,
    pub matched_in: Vec<MatchField>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupResult {
    pub query: Option<String>,
    pub kind: Option<LookupKind>,
    pub matches: Vec<LookupMatch>,
}

#[must_use]
pub fn lookup(
    catalog: &BTreeMap<String, Statement>,
    standings: &BTreeMap<String, String>,
    query: Option<&str>,
    kind_filter: Option<LookupKind>,
) -> LookupResult {
    let references = reverse_references(catalog);
    let active_query = query.filter(|q| !q.is_empty());
    let needle = active_query.map(str::to_lowercase);

    let mut matches = Vec::new();
    for statement in catalog.values() {
        let kind = LookupKind::of(&statement.kind);
        if kind_filter.is_some_and(|wanted| wanted != kind) {
            continue;
        }
        let matched_in = match &needle {
            Some(needle) => {
                let fields = matched_fields(statement, needle);
                if fields.is_empty() {
                    continue;
                }
                fields
            }
            None => Vec::new(),
        };
        let (aliases, relates, refines, terms, narrows, exception_kind, channels) =
            match &statement.kind {
                StatementKind::Term { aliases, relates } => (
                    aliases.clone(),
                    relates.clone(),
                    None,
                    Vec::new(),
                    None,
                    None,
                    Vec::new(),
                ),
                StatementKind::Definition { refines, terms } => (
                    Vec::new(),
                    Vec::new(),
                    Some(refines.clone()),
                    terms.clone(),
                    None,
                    None,
                    Vec::new(),
                ),
                StatementKind::Exception {
                    narrows,
                    kind,
                    channels,
                } => (
                    Vec::new(),
                    Vec::new(),
                    None,
                    Vec::new(),
                    Some(narrows.clone()),
                    Some(*kind),
                    channels.clone(),
                ),
                StatementKind::Intent | StatementKind::Channel => (
                    Vec::new(),
                    Vec::new(),
                    None,
                    Vec::new(),
                    None,
                    None,
                    Vec::new(),
                ),
            };
        let referenced_by = references
            .get(statement.id.as_str())
            .map(|ids| ids.iter().map(|id| (*id).to_string()).collect())
            .unwrap_or_default();
        matches.push(LookupMatch {
            id: statement.id.clone(),
            kind,
            standing: standings.get(&statement.id).cloned(),
            text: statement.text.clone(),
            file: statement.file.clone(),
            line: statement.line,
            aliases,
            relates,
            refines,
            terms,
            narrows,
            exception_kind,
            channels,
            realized_by: statement.realized_by.clone(),
            referenced_by,
            matched_in,
        });
    }

    if let Some(needle) = &needle {
        matches.sort_by(|a, b| {
            is_exact(b, needle)
                .cmp(&is_exact(a, needle))
                .then_with(|| a.id.cmp(&b.id))
        });
    } else {
        matches.sort_by(|a, b| a.id.cmp(&b.id));
    }

    LookupResult {
        query: active_query.map(ToString::to_string),
        kind: kind_filter,
        matches,
    }
}

fn matched_fields(statement: &Statement, needle: &str) -> Vec<MatchField> {
    let mut fields = Vec::new();
    if statement.id.to_lowercase().contains(needle) {
        fields.push(MatchField::Id);
    }
    if let StatementKind::Term { aliases, .. } = &statement.kind
        && aliases
            .iter()
            .any(|alias| alias.to_lowercase().contains(needle))
    {
        fields.push(MatchField::Alias);
    }
    if statement.text.to_lowercase().contains(needle) {
        fields.push(MatchField::Text);
    }
    if statement
        .realized_by
        .iter()
        .any(|anchor| anchor.to_lowercase().contains(needle))
    {
        fields.push(MatchField::RealizedBy);
    }
    fields
}

fn is_exact(item: &LookupMatch, needle: &str) -> bool {
    item.id.to_lowercase() == needle
        || item
            .aliases
            .iter()
            .any(|alias| alias.to_lowercase() == needle)
}

fn reverse_references(catalog: &BTreeMap<String, Statement>) -> BTreeMap<&str, BTreeSet<&str>> {
    let mut references: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for statement in catalog.values() {
        let source = statement.id.as_str();
        match &statement.kind {
            StatementKind::Definition { refines, terms } => {
                references
                    .entry(refines.as_str())
                    .or_default()
                    .insert(source);
                for term in terms {
                    references.entry(term.as_str()).or_default().insert(source);
                }
            }
            StatementKind::Exception { narrows, .. } => {
                references
                    .entry(narrows.as_str())
                    .or_default()
                    .insert(source);
            }
            StatementKind::Term { relates, .. } => {
                for other in relates {
                    references.entry(other.as_str()).or_default().insert(source);
                }
            }
            StatementKind::Intent | StatementKind::Channel => {}
        }
    }
    references
}

impl LookupResult {
    #[must_use]
    pub fn markdown(&self) -> String {
        let mut out = String::from("# Intent lookup\n\n");
        let count = self.matches.len();
        let noun = if count == 1 { "match" } else { "matches" };
        let scope = match (&self.query, self.kind) {
            (Some(query), Some(kind)) => {
                format!(" for {} (kind: `{}`)", code_span(query), kind.as_str())
            }
            (Some(query), None) => format!(" for {}", code_span(query)),
            (None, Some(kind)) => format!(" (kind: `{}`)", kind.as_str()),
            (None, None) => String::new(),
        };
        if count == 0 {
            let _ = writeln!(out, "No matches{scope}.");
            return out;
        }
        let _ = writeln!(out, "{count} {noun}{scope}.\n");
        for item in &self.matches {
            write_match(&mut out, item);
        }
        out
    }

    #[must_use]
    pub fn json(&self) -> Value {
        json!({
            "query": self.query,
            "kind": self.kind.map(LookupKind::as_str),
            "count": self.matches.len(),
            "matches": self.matches.iter().map(match_json).collect::<Vec<_>>(),
        })
    }
}

fn write_match(out: &mut String, item: &LookupMatch) {
    let standing = item
        .standing
        .as_deref()
        .map_or(String::new(), |standing| format!(": {standing}"));
    let _ = writeln!(
        out,
        "### `{}` ({}){standing}\n",
        item.id,
        item.kind.as_str()
    );
    let _ = writeln!(out, "> {}\n", item.text.replace('\n', "\n> "));
    let _ = writeln!(out, "- File: `{}:{}`", item.file, item.line);
    write_match_kind_fields(out, item);
    write_match_refs(out, item);
    out.push('\n');
}

fn write_match_kind_fields(out: &mut String, item: &LookupMatch) {
    if !item.aliases.is_empty() {
        let spans: Vec<String> = item.aliases.iter().map(|alias| code_span(alias)).collect();
        let _ = writeln!(out, "- Aliases: {}", spans.join(", "));
    }
    if let Some(refines) = &item.refines {
        let _ = writeln!(out, "- Refines: `{refines}`");
    }
    if !item.terms.is_empty() {
        let _ = writeln!(out, "- Terms: {}", ticked(&item.terms));
    }
    if let Some(narrows) = &item.narrows {
        let _ = writeln!(out, "- Narrows: `{narrows}`");
    }
    if let Some(kind) = item.exception_kind {
        let _ = writeln!(
            out,
            "- Kind: {} on {}",
            kind.as_str(),
            ticked(&item.channels)
        );
    }
    if !item.relates.is_empty() {
        let _ = writeln!(out, "- Relates: {}", ticked(&item.relates));
    }
}

fn write_match_refs(out: &mut String, item: &LookupMatch) {
    if !item.realized_by.is_empty() {
        let _ = writeln!(out, "- Realized by: {}", ticked(&item.realized_by));
    }
    if !item.referenced_by.is_empty() {
        let _ = writeln!(out, "- Referenced by: {}", ticked(&item.referenced_by));
    }
    if !item.matched_in.is_empty() {
        let fields: Vec<&str> = item.matched_in.iter().map(|f| f.as_str()).collect();
        let _ = writeln!(out, "- Matched in: {}", fields.join(", "));
    }
}

fn match_json(item: &LookupMatch) -> Value {
    let mut obj = Map::new();
    obj.insert("id".into(), json!(item.id));
    obj.insert("kind".into(), json!(item.kind.as_str()));
    obj.insert("standing".into(), json!(item.standing));
    obj.insert("text".into(), json!(item.text));
    obj.insert("file".into(), json!(item.file));
    obj.insert("line".into(), json!(item.line));
    match item.kind {
        LookupKind::Term => {
            obj.insert("aliases".into(), json!(item.aliases));
            obj.insert("relates".into(), json!(item.relates));
        }
        LookupKind::Definition => {
            obj.insert("refines".into(), json!(item.refines));
            obj.insert("terms".into(), json!(item.terms));
        }
        LookupKind::Exception => {
            obj.insert("narrows".into(), json!(item.narrows));
            obj.insert(
                "exception_kind".into(),
                json!(item.exception_kind.map(ExceptionKind::as_str)),
            );
            obj.insert("channels".into(), json!(item.channels));
        }
        LookupKind::Intent | LookupKind::Channel => {}
    }
    obj.insert("realized_by".into(), json!(item.realized_by));
    obj.insert("referenced_by".into(), json!(item.referenced_by));
    obj.insert(
        "matched_in".into(),
        json!(
            item.matched_in
                .iter()
                .map(|field| field.as_str())
                .collect::<Vec<_>>()
        ),
    );
    Value::Object(obj)
}

fn code_span(text: &str) -> String {
    let text = text.replace(['\r', '\n'], " ");
    let ticks = "`".repeat(text.split(|c| c != '`').map(str::len).max().unwrap_or(0) + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{ticks}{pad}{text}{pad}{ticks}")
}

fn ticked(ids: &[String]) -> String {
    ids.iter()
        .map(|id| format!("`{id}`"))
        .collect::<Vec<_>>()
        .join(", ")
}
