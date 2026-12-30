//! The engine as a C library for the desktop app.
//!
//! The app loads this crate as a dynamic library and talks to it through
//! three C functions (see [`ajian_call`]): a request goes in as JSON, the
//! answer comes back as JSON, and the bytes of a picture come back as they
//! are. Everything else in this crate is safe Rust: [`call`] and [`preview`]
//! do the work and are what the tests use.
//!
//! A source is a disk image file, or on macOS and Windows a drive, read
//! directly after the system's administrator prompt (see `authopen.rs` and
//! `uac.rs`). The open drive is kept for the session that scanned it, until the app releases it.
//!
//! A scan, a restore, an erase or a repair runs on a thread of its own. The
//! request that starts it returns a job number; the app asks for the job's state with a poll
//! request and closes the job when it is over. Found items are written to an
//! `ajian-session` file in batches while the scan runs, so the app can page
//! through them before the scan ends.

#![cfg_attr(test, allow(clippy::arithmetic_side_effects))]

mod abi;
#[cfg(unix)]
mod authopen;
mod device;
mod erase;
mod erase_wire;
mod jobs;
#[cfg(target_os = "macos")]
mod media;
mod query;
mod ranges;
mod repair;
mod repair_wire;
mod restore;
mod scan;
#[cfg(any(windows, test))]
mod uac;
#[cfg(any(windows, test))]
mod watch;
#[cfg(any(windows, test))]
mod windisk;
mod wire;

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use ajian_carve::ExtentReader;
use ajian_io::{ImageFile, ReadAt};
use ajian_model::Kind;
use ajian_session::{Filter, ItemId, KINDS, Session, Sort};
use device::Expected;
use scan::DeviceScan;
use serde::Serialize;

pub use abi::{ajian_call, ajian_free, ajian_preview};
use wire::{DriveKind, PreviewRequest, Request};

/// The result of a request: the answer, or a message for the log.
pub(crate) type Result<T> = std::result::Result<T, String>;

/// The largest picture [`preview`] hands out, whatever the request asks for.
pub const MAX_PREVIEW_BYTES: u64 = 32 << 20;

/// The checkpoint a scan writes when it ran to its end. A session without
/// it was stopped or interrupted.
pub(crate) const FINISHED_STAGE: &str = "finished";

/// The checkpoint that holds how many bytes nobody looked at, when there
/// are any.
pub(crate) const UNSEARCHED_STAGE: &str = "unsearched";

/// The checkpoint that holds how many bytes the deep scan dealt with.
pub(crate) const DEEP_STAGE: &str = "deep";

/// The checkpoint that holds how many bytes could not be read, when there
/// are any.
pub(crate) const UNREADABLE_STAGE: &str = "unreadable";

/// The checkpoint that holds which kind of drive was scanned.
pub(crate) const DRIVE_KIND_STAGE: &str = "drive_kind";

/// How many rows are read from the session at a time when a request has to
/// look at every item.
const WALK_ROWS: u32 = 1000;

/// Answers one request.
///
/// `request` is a JSON object whose `method` names what to do. The answer is
/// `{"ok": ...}` or `{"error": "..."}`. This never panics: a request that
/// cannot be read, and a failure inside the engine, both come back as an
/// error answer.
#[must_use]
pub fn call(request: &str) -> String {
    let outcome = std::panic::catch_unwind(|| {
        let request: Request =
            serde_json::from_str(request).map_err(|error| format!("bad request: {error}"))?;
        dispatch(request)
    });
    let answer = match outcome {
        Ok(Ok(value)) => Answer::Ok(value),
        Ok(Err(message)) => Answer::Error(message),
        Err(_) => Answer::Error("the engine failed unexpectedly".to_owned()),
    };
    serde_json::to_string(&answer)
        .unwrap_or_else(|_| r#"{"error":"the answer could not be written"}"#.to_owned())
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Ok(serde_json::Value),
    Error(String),
}

/// Turns an answer into JSON.
fn json<T: Serialize>(value: T) -> Result<serde_json::Value> {
    serde_json::to_value(value).map_err(text)
}

/// The message of an error.
pub(crate) fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn dispatch(request: Request) -> Result<serde_json::Value> {
    match request {
        Request::OpenImage { path } => json(open_image(&path)?),
        Request::ScanStart {
            image,
            session,
            deep,
            kinds,
        } => {
            let kinds: Vec<Kind> = kinds.into_iter().map(Kind::from).collect();
            json(wire::Started {
                job: scan::start(&image, &session, deep, &kinds)?,
            })
        }
        Request::ScanDevice {
            device,
            name,
            size,
            registry_id,
            kind,
            session,
            deep,
            kinds,
            direct,
        } => {
            let kinds: Vec<Kind> = kinds.into_iter().map(Kind::from).collect();
            let scan = DeviceScan {
                device,
                name,
                expected: Expected {
                    size,
                    id: registry_id,
                },
                kind,
                session,
                direct,
            };
            json(wire::Started {
                job: scan::start_device(scan, deep, &kinds)?,
            })
        }
        Request::Drives => json(device::list()?),
        Request::ScanPoll { job } => json(jobs::scan(job)?.snapshot()),
        Request::ScanPause { job } => {
            jobs::scan(job)?.set_paused(true);
            json(())
        }
        Request::ScanResume { job } => {
            jobs::scan(job)?.set_paused(false);
            json(())
        }
        Request::ScanStop { job } => {
            jobs::scan(job)?.stop();
            json(())
        }
        Request::ScanCancel { job } => {
            jobs::scan(job)?.cancel();
            json(())
        }
        Request::SessionDiscard { session } => {
            scan::discard_ended(&session)?;
            json(())
        }
        Request::SessionInfo { session } => json(session_info(&session)?),
        Request::DeviceStatus { sessions } => json(wire::DeviceStatus {
            open: device::are_open(&sessions),
        }),
        Request::DeviceClose { session } => {
            device::release(&session)?;
            json(())
        }
        Request::Page {
            session,
            query,
            offset,
            limit,
        } => {
            let session = open(&session)?;
            let items = query::page(&session, &query, offset, limit)?;
            json(wire::Page {
                total: query::count(&session, &query)?,
                items: items.into_iter().map(wire::Item::from).collect(),
            })
        }
        Request::Count { session, query } => json(query::counts(&open(&session)?, &query)?),
        Request::Folders { session } => {
            let session = open(&session)?;
            let folders = session.folders().map_err(text)?;
            json(wire::Folders {
                total: session.count(&Filter::default()).map_err(text)?,
                folders: folders
                    .into_iter()
                    .map(|(path, count)| wire::Folder { path, count })
                    .collect(),
            })
        }
        Request::Totals { session } => {
            let totals = open(&session)?.totals().map_err(text)?;
            json(wire::Totals::from(&totals))
        }
        Request::Days { session } => json(days(&open(&session)?)?),
        Request::Item { session, id } => {
            let item = open(&session)?.item(ItemId(id)).map_err(text)?;
            json(item.map(wire::Item::from))
        }
        Request::Items { session, ids } => {
            let session = open(&session)?;
            let mut items = Vec::new();
            for id in ids {
                if let Some(item) = session.item(ItemId(id)).map_err(text)? {
                    items.push(wire::Item::from(item));
                }
            }
            json(items)
        }
        Request::RestoreStart {
            image,
            session,
            ids,
            dest,
            folder,
            partial_mark,
        } => json(restore::start(
            image.as_deref(),
            &session,
            ids,
            &dest,
            &folder,
            partial_mark,
        )?),
        Request::RestorePoll { job } => json(jobs::restore(job)?.snapshot()),
        Request::RestoreCancel { job } => {
            jobs::restore(job)?.cancel();
            json(())
        }
        Request::ErasePlan { paths, app_data } => json(wire::Started {
            job: erase::plan(paths, app_data)?,
        }),
        Request::ErasePaths { paths } => json(
            paths
                .iter()
                .map(|path| ajian_erase::shown(path))
                .collect::<Vec<_>>(),
        ),
        Request::ErasePoll { job } => json(jobs::erase(job)?.snapshot()),
        Request::ErasePage {
            job,
            part,
            offset,
            limit,
        } => json(jobs::erase(job)?.page(part, offset, limit)?),
        Request::EraseStart { job, confirmation } => {
            erase::start(&jobs::erase(job)?, confirmation)?;
            json(())
        }
        Request::EraseStop { job } => {
            jobs::erase(job)?.stop();
            json(())
        }
        Request::RepairStart {
            broken,
            reference,
            output,
        } => json(wire::Started {
            job: repair::start(broken, reference, output)?,
        }),
        Request::RepairPoll { job } => json(jobs::repair(job)?.snapshot()),
        Request::RepairStop { job } => {
            jobs::repair(job)?.stop();
            json(())
        }
        Request::JobClose { job } => {
            jobs::close(job);
            json(())
        }
    }
}

fn open(session: &Path) -> Result<Session> {
    Session::open(session).map_err(text)
}

/// Opens the image to learn its size, and names it after its file.
fn open_image(path: &Path) -> Result<wire::Image> {
    let image = ImageFile::open(path).map_err(text)?;
    Ok(wire::Image {
        name: image_name(path),
        size: image.size(),
    })
}

/// The file name of an image, for people.
pub(crate) fn image_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.to_string_lossy().into_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Seconds since 1970-01-01 UTC, or zero when the clock is before that.
pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

fn session_info(path: &Path) -> Result<wire::SessionInfo> {
    let session = open(path)?;
    let source = session.source().map_err(text)?;
    let totals = session.totals().map_err(text)?;
    let device = device::node_of(&source.identifier).map(str::to_owned);
    Ok(wire::SessionInfo {
        device_open: match device {
            Some(_) => device::is_open(path),
            None => Some(false),
        },
        drive_kind: session
            .checkpoint_of(DRIVE_KIND_STAGE)
            .map_err(text)?
            .and_then(DriveKind::from_number),
        device,
        name: source.name,
        size: source.size,
        image: source.identifier,
        started: source.started,
        ended: session.ended().map_err(text)?,
        items: totals.all.count,
        found: kind_counts(&totals),
        finished: session
            .checkpoint_of(FINISHED_STAGE)
            .map_err(text)?
            .is_some(),
        deep: session.checkpoint_of(DEEP_STAGE).map_err(text)?.is_some(),
        unsearched: session
            .checkpoint_of(UNSEARCHED_STAGE)
            .map_err(text)?
            .unwrap_or(0),
        unreadable: session
            .checkpoint_of(UNREADABLE_STAGE)
            .map_err(text)?
            .unwrap_or(0),
    })
}

fn kind_counts(totals: &ajian_session::Totals) -> wire::KindCounts {
    let mut found = wire::KindCounts::default();
    for kind in KINDS {
        found.add(kind, totals.kind(kind).count);
    }
    found
}

/// The days that have items, oldest first, by modification time. Items with
/// no known time are in no day.
fn days(session: &Session) -> Result<Vec<wire::Day>> {
    const DAY: i64 = 86_400;
    let mut days: Vec<wire::Day> = Vec::new();
    let mut position = 0u64;
    loop {
        // Newest first, and items with no time come last.
        let rows = session
            .page(&Filter::default(), Sort::ModifiedDesc, position, WALK_ROWS)
            .map_err(text)?;
        if rows.is_empty() {
            break;
        }
        position = position.saturating_add(u64::try_from(rows.len()).unwrap_or(u64::MAX));
        for row in rows {
            let Some(modified) = row.item.modified else {
                days.reverse();
                return Ok(days);
            };
            let day = modified.value.div_euclid(DAY).saturating_mul(DAY);
            match days.last_mut() {
                Some(last) if last.day == day => last.count = last.count.saturating_add(1),
                _ => days.push(wire::Day { day, count: 1 }),
            }
        }
    }
    days.reverse();
    Ok(days)
}

/// The bytes of a found picture, for the app to show.
///
/// `request` is a JSON object with `session`, `id`, `max_bytes` and, for a
/// session of an image file, `image`.
/// The answer is `None` unless the item is a photo of at most `max_bytes`
/// (and never more than [`MAX_PREVIEW_BYTES`]) whose data starts like a JPEG
/// or a PNG. Whether the picture decodes is for the app to find out.
#[must_use]
pub fn preview(request: &str) -> Option<Vec<u8>> {
    std::panic::catch_unwind(|| {
        let request: PreviewRequest = serde_json::from_str(request).ok()?;
        preview_bytes(&request).ok().flatten()
    })
    .ok()
    .flatten()
}

fn preview_bytes(request: &PreviewRequest) -> Result<Option<Vec<u8>>> {
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF];
    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

    let session = open(&request.session)?;
    let Some(stored) = session.item(ItemId(request.id)).map_err(text)? else {
        return Ok(None);
    };
    let item = stored.item;
    let cap = request.max_bytes.min(MAX_PREVIEW_BYTES);
    if item.kind != Kind::Photo || item.size == 0 || item.size > cap {
        return Ok(None);
    }
    let Ok(len) = usize::try_from(item.size) else {
        return Ok(None);
    };
    let source = device::source_of(&request.session, &session, request.image.as_deref())?;
    let reader = ExtentReader::new(source.reader.as_ref(), &item.extents, item.size);
    // The size is at most the cap, so this allocation is bounded.
    let mut bytes = vec![0u8; len];
    reader.read_exact_at(0, &mut bytes).map_err(text)?;
    if bytes.starts_with(JPEG) || bytes.starts_with(PNG) {
        Ok(Some(bytes))
    } else {
        Ok(None)
    }
}
