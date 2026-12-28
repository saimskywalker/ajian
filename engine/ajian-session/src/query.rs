//! Filters and sort orders, and the SQL they turn into.
//!
//! Only fixed text goes into the SQL; every value a caller gives is bound as
//! a parameter.

use ajian_model::{Kind, Origin, State};
use rusqlite::types::Value;

use crate::{Health, codes};

/// Which items to show. Every field that is set must hold; an empty filter
/// passes everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Only this kind.
    pub kind: Option<Kind>,
    /// Only deleted, or only existing, items.
    pub state: Option<State>,
    /// Only items found this way.
    pub origin: Option<Origin>,
    /// Only items with this health.
    pub health: Option<Health>,
    /// Only items in this folder or a folder below it. Compared exactly, by
    /// whole path parts: `DCIM/100` does not match `DCIM/100CANON`. The empty
    /// string is the root, so it passes every item whose folder is known.
    pub folder_prefix: Option<String>,
    /// Only items whose name holds this text. ASCII letters match whatever
    /// their case; other letters must match exactly.
    pub name_contains: Option<String>,
    /// Only items of at least this many bytes.
    pub min_size: Option<u64>,
    /// Only items of at most this many bytes.
    pub max_size: Option<u64>,
    /// Only items modified at or after this time, in seconds since
    /// 1970-01-01 UTC. Items with no known time do not pass.
    pub modified_from: Option<i64>,
    /// Only items modified at or before this time. Items with no known time
    /// do not pass.
    pub modified_to: Option<i64>,
}

/// The order of a page of results. Items the order cannot tell apart follow
/// the order they were added in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sort {
    /// By name from A to Z, ASCII letters whatever their case; items with no
    /// name last.
    NameAsc,
    /// Most recently modified first; items with no time last.
    ModifiedDesc,
    /// Largest first.
    SizeDesc,
    /// By folder, then by name within a folder; items with no folder last.
    FolderAsc,
}

/// The `ORDER BY` terms of `sort`.
pub(crate) const fn order(sort: Sort) -> &'static str {
    match sort {
        Sort::NameAsc => "name COLLATE NOCASE ASC NULLS LAST, id",
        // SQLite puts NULL last in descending order by itself, which lets it
        // walk the index.
        Sort::ModifiedDesc => "modified DESC, id",
        Sort::SizeDesc => "size DESC, id",
        Sort::FolderAsc => "folder ASC NULLS LAST, name COLLATE NOCASE ASC NULLS LAST, id",
    }
}

/// The ` WHERE ...` text of `filter` (empty when it passes everything) and
/// the values of its `?` placeholders, in order.
pub(crate) fn conditions(filter: &Filter) -> (String, Vec<Value>) {
    let mut terms: Vec<&'static str> = Vec::new();
    let mut values: Vec<Value> = Vec::new();

    if let Some(kind) = filter.kind {
        terms.push("kind = ?");
        values.push(codes::kind(kind).into());
    }
    if let Some(state) = filter.state {
        terms.push("state = ?");
        values.push(codes::state(state).into());
    }
    if let Some(origin) = filter.origin {
        terms.push("origin = ?");
        values.push(codes::origin(origin).into());
    }
    if let Some(health) = filter.health {
        terms.push("health = ?");
        values.push(codes::health(health).into());
    }
    if let Some(prefix) = &filter.folder_prefix {
        let prefix = prefix.trim_end_matches('/');
        if prefix.is_empty() {
            terms.push("folder IS NOT NULL");
        } else {
            // Folders below `p` are exactly the strings that start with
            // `p/`: those from `p/` up to, not including, `p0`, because `0`
            // is the character after `/`. A range needs no escaping and can
            // use the index.
            terms.push("(folder = ? OR (folder >= ? AND folder < ?))");
            values.push(prefix.to_owned().into());
            values.push(format!("{prefix}/").into());
            values.push(format!("{prefix}0").into());
        }
    }
    if let Some(text) = &filter.name_contains {
        terms.push("name LIKE ? ESCAPE '\\'");
        values.push(like_contains(text).into());
    }
    if let Some(min) = filter.min_size {
        match i64::try_from(min) {
            Ok(min) => {
                terms.push("size >= ?");
                values.push(min.into());
            }
            // No stored size is that large.
            Err(_) => terms.push("0"),
        }
    }
    if let Some(max) = filter.max_size {
        // Every stored size is at most `i64::MAX`.
        if let Ok(max) = i64::try_from(max) {
            terms.push("size <= ?");
            values.push(max.into());
        }
    }
    if let Some(from) = filter.modified_from {
        terms.push("modified >= ?");
        values.push(from.into());
    }
    if let Some(to) = filter.modified_to {
        terms.push("modified <= ?");
        values.push(to.into());
    }

    if terms.is_empty() {
        return (String::new(), values);
    }
    (format!(" WHERE {}", terms.join(" AND ")), values)
}

/// A LIKE pattern that matches any text holding `text` literally: `%` and
/// `_` in it stand for themselves.
fn like_contains(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len().saturating_add(2));
    pattern.push('%');
    for c in text.chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_wildcards_are_escaped() {
        assert_eq!(like_contains("a%b_c\\d"), "%a\\%b\\_c\\\\d%");
        assert_eq!(like_contains(""), "%%");
    }

    #[test]
    fn an_empty_filter_has_no_conditions() {
        let (sql, values) = conditions(&Filter::default());
        assert!(sql.is_empty());
        assert!(values.is_empty());
    }

    #[test]
    fn values_never_reach_the_sql_text() {
        let filter = Filter {
            folder_prefix: Some("x' OR 1=1 --".into()),
            name_contains: Some("'; DROP TABLE items; --".into()),
            ..Filter::default()
        };
        let (sql, values) = conditions(&filter);
        assert!(!sql.contains("DROP"));
        assert!(!sql.contains("1=1"));
        assert_eq!(values.len(), 4);
    }
}
