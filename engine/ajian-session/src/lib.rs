//! The session store: found items on disk, resumable.
//!
//! A session is one SQLite file. It holds what was scanned, every item the
//! scan found, and how far each scan stage got, so that a scan can be resumed
//! and the app can filter, sort and page through the results without keeping
//! them in memory.
//!
//! A session file may be damaged, edited, or written by a newer version of
//! Ajian. Everything read from it is checked, and anything unexpected comes
//! back as an [`Error`].

mod codes;
mod error;
mod query;

use std::path::Path;
use std::time::UNIX_EPOCH;

use ajian_model::{Extent, FoundItem, Kind, Sourced};
use rusqlite::config::DbConfig;
use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, Row, TransactionBehavior, params,
};

pub use error::{Error, Result};
pub use query::{Filter, Sort};

/// The schema version this build writes. It reads this one, and version 1
/// after adding what that one lacks.
const SCHEMA_VERSION: u32 = 2;

/// What version 2 added to version 1. Older items know none of it.
const FROM_1_TO_2: &str = "
ALTER TABLE items ADD COLUMN modified_offset INTEGER;
ALTER TABLE items ADD COLUMN created_offset  INTEGER;
ALTER TABLE items ADD COLUMN device          TEXT;
ALTER TABLE items ADD COLUMN device_from     INTEGER;
UPDATE meta SET value = 2 WHERE key = 'schema_version';
";

/// Stores when the scan ended.
const PUT_ENDED: &str = "INSERT INTO meta (key, value) VALUES ('ended', ?1) \
     ON CONFLICT (key) DO UPDATE SET value = excluded.value";

/// Bytes one extent takes in the `extents` column: offset, then length, both
/// little-endian `u64`.
const EXTENT_BYTES: usize = 16;

/// The columns every version has, in the order [`decode_item`] reads them.
const ITEM_COLUMNS: &str = "id, name, name_from, folder, folder_from, size, kind, state, origin, \
     format, modified, modified_from, created, created_from, deleted_at, deleted_at_from, \
     extents_certain, health, extents";

/// The columns after those, and what stands for them in a version 1 file.
const NEW_COLUMNS: &str = "modified_offset, created_offset, device, device_from";
const NO_NEW_COLUMNS: &str = "NULL, NULL, NULL, NULL";

const SCHEMA: &str = "
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value
) WITHOUT ROWID;

CREATE TABLE items (
    id              INTEGER PRIMARY KEY,
    name            TEXT,
    name_from       INTEGER,
    folder          TEXT,
    folder_from     INTEGER,
    size            INTEGER NOT NULL,
    kind            INTEGER NOT NULL,
    state           INTEGER NOT NULL,
    origin          INTEGER NOT NULL,
    format          TEXT,
    modified        INTEGER,
    modified_from   INTEGER,
    created         INTEGER,
    created_from    INTEGER,
    deleted_at      INTEGER,
    deleted_at_from INTEGER,
    extents_certain INTEGER NOT NULL,
    health          INTEGER NOT NULL DEFAULT 0,
    extents         BLOB NOT NULL,
    modified_offset INTEGER,
    created_offset  INTEGER,
    device          TEXT,
    device_from     INTEGER
);
CREATE INDEX items_kind     ON items (kind);
CREATE INDEX items_folder   ON items (folder);
CREATE INDEX items_modified ON items (modified);
CREATE INDEX items_size     ON items (size);

CREATE TABLE checkpoints (
    stage    TEXT PRIMARY KEY,
    position INTEGER NOT NULL
) WITHOUT ROWID;
";

/// What a session scanned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceInfo {
    /// The name shown to the user, such as "SD card, SanDisk, 64 GB".
    pub name: String,
    /// The size of the source in bytes.
    pub size: u64,
    /// A string that identifies the source, so a later run can tell whether
    /// it is looking at the same drive.
    pub identifier: String,
    /// When the scan started, in seconds since 1970-01-01 UTC.
    pub started: i64,
}

/// The identity of an item within one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId(pub i64);

/// What a check of an item's contents concluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Health {
    /// Not checked yet.
    Unknown,
    /// The structure is valid and the whole file decodes.
    Intact,
    /// It opens, but part is missing or wrong.
    Partial,
    /// It cannot be decoded.
    Damaged,
}

impl Health {
    /// Every health, in the order [`Totals`] lists them.
    pub const ALL: [Self; 4] = [Self::Unknown, Self::Intact, Self::Partial, Self::Damaged];
}

/// An item as the session holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredItem {
    /// Its identity in this session.
    pub id: ItemId,
    /// What the scan found.
    pub item: FoundItem,
    /// What is known about its contents.
    pub health: Health,
}

/// A number of items and the bytes they hold together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    /// How many items.
    pub count: u64,
    /// The sum of their sizes, capped at `u64::MAX`.
    pub bytes: u64,
}

impl Tally {
    fn add(&mut self, other: Self) {
        self.count = self.count.saturating_add(other.count);
        self.bytes = self.bytes.saturating_add(other.bytes);
    }
}

/// Counts and bytes of a whole session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Totals {
    /// Every item.
    pub all: Tally,
    /// One entry per kind, in the order of [`KINDS`], zero ones included.
    pub by_kind: Vec<(Kind, Tally)>,
    /// One entry per health, in the order of [`Health::ALL`], zero ones
    /// included.
    pub by_health: Vec<(Health, Tally)>,
}

impl Totals {
    /// The tally of one kind.
    #[must_use]
    pub fn kind(&self, kind: Kind) -> Tally {
        let found = self.by_kind.iter().find(|(k, _)| *k == kind);
        found.map(|(_, tally)| *tally).unwrap_or_default()
    }

    /// The tally of one health.
    #[must_use]
    pub fn health(&self, health: Health) -> Tally {
        let found = self.by_health.iter().find(|(h, _)| *h == health);
        found.map(|(_, tally)| *tally).unwrap_or_default()
    }
}

/// Every kind, in the order [`Totals`] lists them.
pub const KINDS: [Kind; 6] = [
    Kind::Photo,
    Kind::Video,
    Kind::Document,
    Kind::Audio,
    Kind::Archive,
    Kind::Other,
];

/// An open session file.
#[derive(Debug)]
pub struct Session {
    conn: Connection,
    /// [`NEW_COLUMNS`], or [`NO_NEW_COLUMNS`] for a file left at version 1.
    new_columns: &'static str,
}

impl Session {
    /// Creates a session file at `path` for a scan of `info`.
    ///
    /// # Errors
    /// [`Error::Invalid`] when a file is already there or `info` cannot be
    /// stored; [`Error::Sqlite`] when the file cannot be written.
    pub fn create(path: &Path, info: &SourceInfo) -> Result<Self> {
        // SQLite would open an existing file and add to it; a session never
        // overwrites or mixes with whatever is already at the path.
        if path.exists() {
            return Err(Error::Invalid("a file already exists at the session path"));
        }
        let size = to_db(info.size, "source size is too large")?;
        let mut conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        configure(&conn)?;
        // Write-ahead logging keeps reads going while a scan is adding items.
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA)?;
        {
            let mut put = tx.prepare("INSERT INTO meta (key, value) VALUES (?1, ?2)")?;
            put.execute(params!["schema_version", SCHEMA_VERSION])?;
            put.execute(params!["source_name", info.name])?;
            put.execute(params!["source_size", size])?;
            put.execute(params!["source_identifier", info.identifier])?;
            put.execute(params!["started", info.started])?;
        }
        tx.commit()?;
        Ok(Self {
            conn,
            new_columns: NEW_COLUMNS,
        })
    }

    /// Opens the session file at `path`. A file of an older schema version
    /// is brought up to date first; what it holds stays as it is. When it
    /// cannot be written to, it opens as it is and can only be read.
    ///
    /// # Errors
    /// [`Error::Version`] when the file was written by a schema version this
    /// build does not know; [`Error::Sqlite`] or [`Error::Corrupt`] when it is missing,
    /// not a session file, or damaged.
    pub fn open(path: &Path) -> Result<Self> {
        // Version 1 did not record when its scan ended. The last change of
        // the file says so, until this connection writes to it.
        let changed = last_change(path);
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        configure(&conn)?;
        let mut session = Self {
            conn,
            new_columns: NEW_COLUMNS,
        };
        let mut found = session.version()?;
        if found == 1 {
            match session.migrate(changed) {
                Ok(()) => found = session.version()?,
                Err(error) if cannot_write(&error) => {
                    session.new_columns = NO_NEW_COLUMNS;
                    return Ok(session);
                }
                Err(error) => return Err(error.into()),
            }
        }
        if found != SCHEMA_VERSION {
            return Err(Error::Version {
                found,
                supported: SCHEMA_VERSION,
            });
        }
        Ok(session)
    }

    /// Brings a version 1 file up to date. All of it happens or nothing.
    fn migrate(&mut self, ended: Option<i64>) -> rusqlite::Result<()> {
        // Two connections may open an old file at once. The second waits
        // here for the first and then finds nothing left to do.
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let still: i64 = tx.query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )?;
        if still == 1 {
            tx.execute_batch(FROM_1_TO_2)?;
            if let Some(ended) = ended {
                tx.execute(PUT_ENDED, [ended])?;
            }
        }
        tx.commit()
    }

    /// Records when the scan ended, in seconds since 1970-01-01 UTC.
    ///
    /// # Errors
    /// [`Error::Sqlite`] when the file cannot be written.
    pub fn set_ended(&mut self, seconds: i64) -> Result<()> {
        self.conn.execute(PUT_ENDED, [seconds])?;
        Ok(())
    }

    /// When the scan ended, in seconds since 1970-01-01 UTC. `None` when
    /// that is not recorded or items were added since; the last change of
    /// the file is the best guess then.
    ///
    /// # Errors
    /// [`Error::Sqlite`] when the file cannot be read.
    pub fn ended(&self) -> Result<Option<i64>> {
        self.meta("ended")
    }

    /// The schema version the file says it has.
    fn version(&self) -> Result<u32> {
        let found: i64 = self
            .meta("schema_version")?
            .ok_or(Error::Corrupt("no schema version"))?;
        u32::try_from(found).map_err(|_| Error::Corrupt("schema version"))
    }

    /// What this session scanned.
    ///
    /// # Errors
    /// [`Error::Corrupt`] when a value is missing or out of range.
    pub fn source(&self) -> Result<SourceInfo> {
        let size: i64 = self
            .meta("source_size")?
            .ok_or(Error::Corrupt("no source size"))?;
        Ok(SourceInfo {
            name: self
                .meta("source_name")?
                .ok_or(Error::Corrupt("no source name"))?,
            size: u64::try_from(size).map_err(|_| Error::Corrupt("source size"))?,
            identifier: self
                .meta("source_identifier")?
                .ok_or(Error::Corrupt("no source identifier"))?,
            started: self
                .meta("started")?
                .ok_or(Error::Corrupt("no start time"))?,
        })
    }

    fn meta<T: rusqlite::types::FromSql>(&self, key: &str) -> Result<Option<T>> {
        let mut get = self
            .conn
            .prepare_cached("SELECT value FROM meta WHERE key = ?1")?;
        Ok(get.query_row([key], |row| row.get(0)).optional()?)
    }

    /// Stores `items` in one transaction and returns their identities, in the
    /// same order. Either all of them are stored or none.
    ///
    /// # Errors
    /// [`Error::Invalid`] when an item's size is above `i64::MAX`, which the
    /// file cannot hold and no real file reaches.
    pub fn add_items(&mut self, items: &[FoundItem]) -> Result<Vec<ItemId>> {
        let tx = self.conn.transaction()?;
        // A scan that adds items has not ended.
        tx.execute("DELETE FROM meta WHERE key = 'ended'", [])?;
        let mut ids = Vec::with_capacity(items.len());
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO items (name, name_from, folder, folder_from, size, kind, state, \
                 origin, format, modified, modified_from, created, created_from, deleted_at, \
                 deleted_at_from, extents_certain, health, extents, modified_offset, \
                 created_offset, device, device_from) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, \
                 ?17, ?18, ?19, ?20, ?21, ?22)",
            )?;
            for item in items {
                let from = |p: ajian_model::Provenance| codes::provenance(p);
                insert.execute(params![
                    item.name.as_ref().map(|s| s.value.as_str()),
                    item.name.as_ref().map(|s| from(s.from)),
                    item.folder.as_ref().map(|s| s.value.as_str()),
                    item.folder.as_ref().map(|s| from(s.from)),
                    to_db(item.size, "item size is too large")?,
                    codes::kind(item.kind),
                    codes::state(item.state),
                    codes::origin(item.origin),
                    item.format,
                    item.modified.as_ref().map(|s| s.value),
                    item.modified.as_ref().map(|s| from(s.from)),
                    item.created.as_ref().map(|s| s.value),
                    item.created.as_ref().map(|s| from(s.from)),
                    item.deleted_at.as_ref().map(|s| s.value),
                    item.deleted_at.as_ref().map(|s| from(s.from)),
                    item.extents_certain,
                    codes::health(Health::Unknown),
                    encode_extents(&item.extents),
                    item.modified_offset,
                    item.created_offset,
                    item.device.as_ref().map(|s| s.value.as_str()),
                    item.device.as_ref().map(|s| from(s.from)),
                ])?;
                ids.push(ItemId(tx.last_insert_rowid()));
            }
        }
        tx.commit()?;
        Ok(ids)
    }

    /// The item with this identity, or `None` when there is none.
    ///
    /// # Errors
    /// [`Error::Corrupt`] when the stored row does not decode.
    pub fn item(&self, id: ItemId) -> Result<Option<StoredItem>> {
        let sql = format!(
            "SELECT {ITEM_COLUMNS}, {} FROM items WHERE id = ?1",
            self.new_columns
        );
        let mut select = self.conn.prepare_cached(&sql)?;
        let mut rows = select.query([id.0])?;
        rows.next()?.map(decode_item).transpose()
    }

    /// How many items pass `filter`.
    ///
    /// # Errors
    /// [`Error::Sqlite`] when the file cannot be read.
    pub fn count(&self, filter: &Filter) -> Result<u64> {
        let (conditions, values) = query::conditions(filter);
        let sql = format!("SELECT COUNT(*) FROM items{conditions}");
        let mut select = self.conn.prepare_cached(&sql)?;
        let count: i64 = select.query_row(rusqlite::params_from_iter(values), |row| row.get(0))?;
        u64::try_from(count).map_err(|_| Error::Corrupt("item count"))
    }

    /// Up to `limit` items that pass `filter`, in `sort` order, after
    /// skipping the first `offset`. Items that tie keep a stable order, so
    /// pages do not overlap.
    ///
    /// # Errors
    /// [`Error::Corrupt`] when a stored row does not decode.
    pub fn page(
        &self,
        filter: &Filter,
        sort: Sort,
        offset: u64,
        limit: u32,
    ) -> Result<Vec<StoredItem>> {
        let (conditions, mut values) = query::conditions(filter);
        let sql = format!(
            "SELECT {ITEM_COLUMNS}, {} FROM items{conditions} ORDER BY {} LIMIT ? OFFSET ?",
            self.new_columns,
            query::order(sort)
        );
        values.push(i64::from(limit).into());
        // No session holds more than `i64::MAX` rows, so a larger offset is
        // past the end either way.
        values.push(i64::try_from(offset).unwrap_or(i64::MAX).into());
        let mut select = self.conn.prepare_cached(&sql)?;
        let mut rows = select.query(rusqlite::params_from_iter(values))?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            items.push(decode_item(row)?);
        }
        Ok(items)
    }

    /// Every folder that holds items, with how many it holds directly, in
    /// folder order. Items whose folder is not known are not counted.
    ///
    /// # Errors
    /// [`Error::Sqlite`] when the file cannot be read.
    pub fn folders(&self) -> Result<Vec<(String, u64)>> {
        let mut select = self.conn.prepare_cached(
            "SELECT folder, COUNT(*) FROM items WHERE folder IS NOT NULL \
             GROUP BY folder ORDER BY folder",
        )?;
        let mut rows = select.query([])?;
        let mut folders = Vec::new();
        while let Some(row) = rows.next()? {
            let count: i64 = row.get(1)?;
            let count = u64::try_from(count).map_err(|_| Error::Corrupt("folder count"))?;
            folders.push((row.get(0)?, count));
        }
        Ok(folders)
    }

    /// Counts and bytes of the session, per kind and per health.
    ///
    /// # Errors
    /// [`Error::Corrupt`] when a row holds an unknown kind or health or a
    /// negative size.
    pub fn totals(&self) -> Result<Totals> {
        let mut totals = Totals {
            all: Tally::default(),
            by_kind: KINDS.iter().map(|k| (*k, Tally::default())).collect(),
            by_health: Health::ALL.iter().map(|h| (*h, Tally::default())).collect(),
        };
        // A hostile disk can make sizes whose sum overflows SQLite's integer,
        // which would make SUM fail. The two halves of each size are summed
        // apart, which cannot overflow, and joined here.
        let mut select = self.conn.prepare_cached(
            "SELECT kind, health, COUNT(*), MIN(size), SUM(size >> 32), SUM(size & 4294967295) \
             FROM items GROUP BY kind, health",
        )?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let kind = codes::to_kind(row.get(0)?)?;
            let health = codes::to_health(row.get(1)?)?;
            let part = |index: usize| -> Result<u64> {
                u64::try_from(row.get::<_, i64>(index)?).map_err(|_| Error::Corrupt("totals"))
            };
            // A negative size would make the halves meaningless.
            part(3)?;
            let bytes = (u128::from(part(4)?) << 32).saturating_add(u128::from(part(5)?));
            let tally = Tally {
                count: part(2)?,
                bytes: u64::try_from(bytes).unwrap_or(u64::MAX),
            };
            totals.all.add(tally);
            for (k, sum) in &mut totals.by_kind {
                if *k == kind {
                    sum.add(tally);
                }
            }
            for (h, sum) in &mut totals.by_health {
                if *h == health {
                    sum.add(tally);
                }
            }
        }
        Ok(totals)
    }

    /// Records what a check concluded about an item.
    ///
    /// # Errors
    /// [`Error::Invalid`] when there is no such item.
    pub fn set_health(&mut self, id: ItemId, health: Health) -> Result<()> {
        let mut update = self
            .conn
            .prepare_cached("UPDATE items SET health = ?1 WHERE id = ?2")?;
        match update.execute(params![codes::health(health), id.0])? {
            0 => Err(Error::Invalid("no item has this id")),
            _ => Ok(()),
        }
    }

    /// Records how far the scan stage named `stage` got, replacing what was
    /// recorded before. What `position` counts is up to the stage.
    ///
    /// # Errors
    /// [`Error::Invalid`] when `position` is above `i64::MAX`.
    pub fn checkpoint(&mut self, stage: &str, position: u64) -> Result<()> {
        let position = to_db(position, "checkpoint position is too large")?;
        let mut put = self.conn.prepare_cached(
            "INSERT INTO checkpoints (stage, position) VALUES (?1, ?2) \
             ON CONFLICT (stage) DO UPDATE SET position = excluded.position",
        )?;
        put.execute(params![stage, position])?;
        Ok(())
    }

    /// How far the scan stage named `stage` got, or `None` when it never
    /// recorded anything.
    ///
    /// # Errors
    /// [`Error::Corrupt`] when the stored position is negative.
    pub fn checkpoint_of(&self, stage: &str) -> Result<Option<u64>> {
        let mut get = self
            .conn
            .prepare_cached("SELECT position FROM checkpoints WHERE stage = ?1")?;
        let position: Option<i64> = get.query_row([stage], |row| row.get(0)).optional()?;
        position
            .map(|p| u64::try_from(p).map_err(|_| Error::Corrupt("checkpoint position")))
            .transpose()
    }
}

/// Settings every connection uses.
fn configure(conn: &Connection) -> Result<()> {
    // With write-ahead logging, NORMAL cannot corrupt the file; a power cut
    // can only lose the last transactions, which a resumed scan finds again.
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    // Ajian's files hold tables only. A file made by somebody else must not
    // bring code that runs when it is read or written.
    for setting in [
        DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER,
        DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW,
        DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA,
    ] {
        conn.set_db_config(setting, false)?;
    }
    Ok(())
}

/// When the session at `path` was last changed, in seconds since 1970-01-01
/// UTC. After a crash its last changes are still in the log beside it. An
/// empty log says nothing: opening the session is enough to make one.
fn last_change(path: &Path) -> Option<i64> {
    let mut log = path.as_os_str().to_owned();
    log.push("-wal");
    let mut changed = std::fs::metadata(path).ok()?.modified().ok()?;
    if let Ok(log) = std::fs::metadata(Path::new(&log))
        && log.len() > 0
        && let Ok(later) = log.modified()
    {
        changed = changed.max(later);
    }
    i64::try_from(changed.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()
}

/// Whether SQLite could not write, which does not stop it from reading.
fn cannot_write(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(
            ErrorCode::ReadOnly
                | ErrorCode::DiskFull
                | ErrorCode::SystemIoFailure
                | ErrorCode::CannotOpen
        )
    )
}

/// SQLite integers are signed, so sizes and positions above `i64::MAX` cannot
/// be stored in a way that still sorts and compares.
fn to_db(value: u64, too_large: &'static str) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::Invalid(too_large))
}

fn encode_extents(extents: &[Extent]) -> Vec<u8> {
    let mut blob = Vec::with_capacity(extents.len().saturating_mul(EXTENT_BYTES));
    for extent in extents {
        blob.extend_from_slice(&extent.offset.to_le_bytes());
        blob.extend_from_slice(&extent.len.to_le_bytes());
    }
    blob
}

fn decode_extents(blob: &[u8]) -> Result<Vec<Extent>> {
    let chunks = blob.chunks_exact(EXTENT_BYTES);
    if !chunks.remainder().is_empty() {
        return Err(Error::Corrupt("extents are not whole pairs"));
    }
    chunks
        .map(|chunk| {
            let (offset, len) = chunk
                .split_first_chunk::<8>()
                .ok_or(Error::Corrupt("extents"))?;
            let len = <[u8; 8]>::try_from(len).map_err(|_| Error::Corrupt("extents"))?;
            Ok(Extent::new(
                u64::from_le_bytes(*offset),
                u64::from_le_bytes(len),
            ))
        })
        .collect()
}

/// Reads a value and its provenance from two columns that must be both set
/// or both empty.
fn sourced<T: rusqlite::types::FromSql>(
    row: &Row<'_>,
    column: usize,
) -> Result<Option<Sourced<T>>> {
    let value: Option<T> = row.get(column)?;
    let from: Option<i64> = row.get(column.saturating_add(1))?;
    match (value, from) {
        (Some(value), Some(from)) => Ok(Some(Sourced::new(value, codes::to_provenance(from)?))),
        (None, None) => Ok(None),
        _ => Err(Error::Corrupt("a value and its source do not match")),
    }
}

/// Decodes a row selected with [`ITEM_COLUMNS`] and what follows them.
fn decode_item(row: &Row<'_>) -> Result<StoredItem> {
    let size: i64 = row.get(5)?;
    let extents = row
        .get_ref(18)?
        .as_blob()
        .map_err(|_| Error::Corrupt("extents type"))?;
    let extents_certain = match row.get::<_, i64>(16)? {
        0 => false,
        1 => true,
        _ => return Err(Error::Corrupt("extents_certain")),
    };
    let item = FoundItem {
        name: sourced(row, 1)?,
        folder: sourced(row, 3)?,
        size: u64::try_from(size).map_err(|_| Error::Corrupt("negative size"))?,
        extents: decode_extents(extents)?,
        extents_certain,
        modified: sourced(row, 10)?,
        modified_offset: row.get(19)?,
        created: sourced(row, 12)?,
        created_offset: row.get(20)?,
        deleted_at: sourced(row, 14)?,
        device: sourced(row, 21)?,
        state: codes::to_state(row.get(7)?)?,
        origin: codes::to_origin(row.get(8)?)?,
        kind: codes::to_kind(row.get(6)?)?,
        format: row.get(9)?,
    };
    Ok(StoredItem {
        id: ItemId(row.get(0)?),
        item,
        health: codes::to_health(row.get(17)?)?,
    })
}
