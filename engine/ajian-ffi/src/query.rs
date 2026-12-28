//! The app's queries, answered from a session file.
//!
//! The session store filters on one kind and sorts in four fixed orders. The
//! app also asks for several kinds at once, for items with no folder, and for
//! each order in both directions. What the store can do, it does; the rest
//! is done here by reading the store's pages and leaving out what does not
//! pass.

use ajian_model::{FoundItem, Kind};
use ajian_session::{Filter, KINDS, Session, Sort, StoredItem};
use serde::Deserialize;

use crate::wire::{Counts, KindCounts, KindName, StateName};
use crate::{Result, WALK_ROWS, text};

/// The most items one page request returns.
const MAX_PAGE: u32 = 1000;

/// The order of a page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SortName {
    /// By folder, then by name.
    #[default]
    Folder,
    /// By name from A to Z.
    Name,
    /// Oldest first.
    Date,
    /// Smallest first.
    Size,
}

/// Which items to show, and in which order.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Query {
    /// Only these kinds; empty means every kind.
    kinds: Vec<KindName>,
    state: Option<StateName>,
    /// Only items in this folder or below it.
    folder: Option<String>,
    /// Only items whose folder is not known.
    without_folder: bool,
    /// Only items whose name holds this text.
    text: String,
    /// Only items modified on the day that starts at this time, in seconds
    /// since 1970-01-01 UTC.
    day: Option<i64>,
    sort: SortName,
    /// The order of `sort`, turned around.
    descending: bool,
}

impl Query {
    /// The kinds asked for, or `None` when every kind passes.
    fn kinds(&self) -> Option<Vec<Kind>> {
        let mut kinds: Vec<Kind> = Vec::new();
        for kind in self.kinds.iter().map(|name| Kind::from(*name)) {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        (!kinds.is_empty() && kinds.len() < KINDS.len()).then_some(kinds)
    }

    /// Whether nothing can match: an item in a folder has a folder.
    const fn matches_nothing(&self) -> bool {
        self.without_folder && self.folder.is_some()
    }

    /// The part of the query the store checks itself, without the kinds.
    fn filter(&self) -> Filter {
        let text = self.text.trim();
        Filter {
            state: self.state.map(Into::into),
            folder_prefix: self.folder.clone(),
            name_contains: (!text.is_empty()).then(|| text.to_owned()),
            modified_from: self.day,
            modified_to: self.day.map(|day| day.saturating_add(86_399)),
            ..Filter::default()
        }
    }

    /// The store's order, and whether its pages must be read backwards.
    const fn order(&self) -> (Sort, bool) {
        match self.sort {
            SortName::Folder => (Sort::FolderAsc, self.descending),
            SortName::Name => (Sort::NameAsc, self.descending),
            // The store has these two largest first.
            SortName::Date => (Sort::ModifiedDesc, !self.descending),
            SortName::Size => (Sort::SizeDesc, !self.descending),
        }
    }

    const fn is_unfiltered(&self) -> bool {
        self.kinds.is_empty()
            && self.state.is_none()
            && self.folder.is_none()
            && !self.without_folder
            && self.text.is_empty()
            && self.day.is_none()
    }
}

/// What the store's filter cannot say.
struct Rest {
    kinds: Option<Vec<Kind>>,
    without_folder: bool,
}

impl Rest {
    fn passes(&self, item: &FoundItem) -> bool {
        if self.without_folder && item.folder.is_some() {
            return false;
        }
        self.kinds
            .as_ref()
            .is_none_or(|kinds| kinds.contains(&item.kind))
    }
}

/// The store's filter for `query`, and what is left to check by hand.
fn split(query: &Query) -> (Filter, Option<Rest>) {
    let mut filter = query.filter();
    let mut kinds = query.kinds();
    if let Some([only]) = kinds.as_deref() {
        filter.kind = Some(*only);
        kinds = None;
    }
    let rest = (kinds.is_some() || query.without_folder).then_some(Rest {
        kinds,
        without_folder: query.without_folder,
    });
    (filter, rest)
}

/// Reads rows of the store in the order of the query.
struct Rows<'a> {
    session: &'a Session,
    filter: Filter,
    sort: Sort,
    /// When the order is turned around: how many rows there are.
    reversed_total: Option<u64>,
}

impl<'a> Rows<'a> {
    fn new(session: &'a Session, filter: Filter, sort: Sort, reverse: bool) -> Result<Self> {
        let reversed_total = if reverse {
            Some(session.count(&filter).map_err(text)?)
        } else {
            None
        };
        Ok(Self {
            session,
            filter,
            sort,
            reversed_total,
        })
    }

    /// Up to `limit` rows after the first `offset`.
    fn get(&self, offset: u64, limit: u32) -> Result<Vec<StoredItem>> {
        let Some(total) = self.reversed_total else {
            return self
                .session
                .page(&self.filter, self.sort, offset, limit)
                .map_err(text);
        };
        // Row `i` of the reversed order is row `total - 1 - i` of the
        // store's order.
        let end = total.saturating_sub(offset);
        let begin = end.saturating_sub(u64::from(limit));
        let count = u32::try_from(end.saturating_sub(begin)).unwrap_or(limit);
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut rows = self
            .session
            .page(&self.filter, self.sort, begin, count)
            .map_err(text)?;
        rows.reverse();
        Ok(rows)
    }

    /// Calls `visit` with every row in order until it returns `false`.
    fn walk(&self, visit: &mut dyn FnMut(StoredItem) -> bool) -> Result<()> {
        let mut position = 0u64;
        loop {
            // Every round moves on by at least one row or stops.
            let rows = self.get(position, WALK_ROWS)?;
            if rows.is_empty() {
                return Ok(());
            }
            position = position.saturating_add(u64::try_from(rows.len()).unwrap_or(u64::MAX));
            for row in rows {
                if !visit(row) {
                    return Ok(());
                }
            }
        }
    }
}

/// Up to `limit` items that match `query`, in its order, after the first
/// `offset`.
pub(crate) fn page(
    session: &Session,
    query: &Query,
    offset: u64,
    limit: u32,
) -> Result<Vec<StoredItem>> {
    let limit = limit.min(MAX_PAGE);
    if query.matches_nothing() || limit == 0 {
        return Ok(Vec::new());
    }
    let (filter, rest) = split(query);
    let (sort, reverse) = query.order();
    let rows = Rows::new(session, filter, sort, reverse)?;
    let Some(rest) = rest else {
        return rows.get(offset, limit);
    };
    let wanted = usize::try_from(limit).unwrap_or(usize::MAX);
    let mut skipped = 0u64;
    let mut items = Vec::new();
    rows.walk(&mut |row| {
        if !rest.passes(&row.item) {
            return true;
        }
        if skipped < offset {
            skipped = skipped.saturating_add(1);
            return true;
        }
        items.push(row);
        items.len() < wanted
    })?;
    Ok(items)
}

/// How many items of `kind` (or of any kind) pass the rest of `query`.
fn count_kind(session: &Session, query: &Query, kind: Option<Kind>) -> Result<u64> {
    let filter = Filter {
        kind,
        ..query.filter()
    };
    let all = session.count(&filter).map_err(text)?;
    if !query.without_folder {
        return Ok(all);
    }
    // The store cannot ask for "no folder", but it can count the items that
    // have one: the empty prefix passes exactly those.
    let in_folders = Filter {
        folder_prefix: Some(String::new()),
        ..filter
    };
    Ok(all.saturating_sub(session.count(&in_folders).map_err(text)?))
}

/// How many items match `query`.
pub(crate) fn count(session: &Session, query: &Query) -> Result<u64> {
    if query.matches_nothing() {
        return Ok(0);
    }
    let Some(kinds) = query.kinds() else {
        return count_kind(session, query, None);
    };
    let mut total = 0u64;
    for kind in kinds {
        total = total.saturating_add(count_kind(session, query, Some(kind))?);
    }
    Ok(total)
}

/// The numbers above the results: how many items match, their size, and how
/// many of each kind there would be without the query's kinds.
pub(crate) fn counts(session: &Session, query: &Query) -> Result<Counts> {
    let mut by_kind = KindCounts::default();
    if !query.matches_nothing() {
        for kind in KINDS {
            by_kind.add(kind, count_kind(session, query, Some(kind))?);
        }
    }
    let total = count(session, query)?;
    let bytes = if query.is_unfiltered() {
        session.totals().map_err(text)?.all.bytes
    } else if total == 0 {
        0
    } else {
        // The store sums sizes for a whole session only.
        let (filter, rest) = split(query);
        let rows = Rows::new(session, filter, Sort::SizeDesc, false)?;
        let mut bytes = 0u64;
        rows.walk(&mut |row| {
            if rest.as_ref().is_none_or(|rest| rest.passes(&row.item)) {
                bytes = bytes.saturating_add(row.item.size);
            }
            true
        })?;
        bytes
    };
    Ok(Counts {
        total,
        bytes,
        by_kind,
    })
}
