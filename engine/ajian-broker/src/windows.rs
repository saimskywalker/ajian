//! The Windows calls behind the broker, and those the app shares with it.
//!
//! This is the only module of the crate that uses `unsafe`. Every call gets
//! handles that are open for its whole length and buffers that live on this
//! side, with their true size. What the answers mean is worked out in
//! `disk.rs`.
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::ManuallyDrop;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::ptr;

use windows_sys::Wdk::Foundation::{NtQueryObject, ObjectBasicInformation};
use windows_sys::Win32::Foundation::{
    DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_ACCESS_DENIED,
    ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, ERROR_NOT_ALL_ASSIGNED, FILETIME, GENERIC_READ,
    GetLastError, HANDLE, LUID,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_DEBUG_NAME,
    SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_DUP_HANDLE,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::System::WindowsProgramming::PUBLIC_OBJECT_BASIC_INFORMATION;

use crate::disk::{self, Description, Query};
use crate::{Caller, Refusal, Request};

/// The most room any answer gets.
const MAX_ANSWER: usize = 64 << 10;

/// The most characters a path has.
const MAX_PATH: usize = 32 << 10;

/// The rights a handle to a drive may have, and no others: to read it and
/// its attributes, and to wait for it (`FILE_GENERIC_READ`). Writing data
/// needs another one. A few control codes that do more than ask, such as
/// ejecting a card, are allowed with these too; this code sends none of
/// them, only the questions in [`Query`].
const READ_RIGHTS: u32 = 0x0012_0089;

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn length(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(0)
}

/// Asks the drive or volume `file` one of the fixed questions.
///
/// # Errors
///
/// What Windows says when there is no answer.
pub fn ask(file: &File, query: Query) -> io::Result<Vec<u8>> {
    let input = query.input();
    let mut room = query.room();
    loop {
        let mut answer = vec![0u8; room];
        let mut written = 0u32;
        // SAFETY: the handle is open for the length of the call. The input
        // and the answer are live buffers given with their own lengths, and
        // `written` takes the length of the answer. Without OVERLAPPED the
        // call is over when it returns.
        let done = check(unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                query.code(),
                input.as_ptr().cast(),
                length(input.len()),
                answer.as_mut_ptr().cast(),
                length(answer.len()),
                &raw mut written,
                ptr::null_mut(),
            )
        });
        match done {
            Ok(()) => {
                answer.truncate(usize::try_from(written).unwrap_or(0));
                return Ok(answer);
            }
            Err(error) if is(&error, ERROR_MORE_DATA) && room < MAX_ANSWER => {
                room = room.saturating_mul(4).min(MAX_ANSWER);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Whether `error` is the Windows error `code`.
#[must_use]
pub fn is(error: &io::Error, code: u32) -> bool {
    error.raw_os_error().map(i32::cast_unsigned) == Some(code)
}

fn unexpected() -> io::Error {
    io::Error::other("the drive gave an answer that makes no sense")
}

/// Opens the device `path` only to ask it something. Needs no rights, and
/// neither reads nor locks anything.
///
/// # Errors
///
/// When it is not there or Windows refuses.
pub fn open_to_ask(path: impl AsRef<Path>) -> io::Result<File> {
    open_with(path.as_ref(), 0)
}

/// Opens the whole drive with the number `disk`, to read it and nothing
/// else. Only an administrator can.
///
/// # Errors
///
/// When it is not there or Windows refuses.
pub fn open_to_read(disk: u32) -> io::Result<File> {
    open_with(Path::new(&disk::path_of(disk)), GENERIC_READ)
}

fn open_with(path: &Path, access: u32) -> io::Result<File> {
    // Others go on using the drive: its volumes stay mounted.
    OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)
}

/// The number of the drive behind `file`; an error for anything else.
///
/// # Errors
///
/// When it is no drive, or does not answer.
pub fn number_of(file: &File) -> io::Result<u32> {
    disk::number(&ask(file, Query::Number)?).ok_or_else(unexpected)
}

/// What the drive behind `file` says about itself.
///
/// # Errors
///
/// When it does not answer.
pub fn describe(file: &File) -> io::Result<Description> {
    Description::read(&ask(file, Query::Description)?).ok_or_else(unexpected)
}

/// Whether `file` can only be read, as the system keeps it for the handle
/// itself, whatever code gets hold of it.
///
/// # Errors
///
/// When the system does not say.
pub fn is_read_only(file: &File) -> io::Result<bool> {
    Ok(rights_of(file)? & !READ_RIGHTS == 0)
}

/// The rights the handle `file` has.
fn rights_of(file: &File) -> io::Result<u32> {
    let mut info = PUBLIC_OBJECT_BASIC_INFORMATION {
        Attributes: 0,
        GrantedAccess: u32::MAX,
        HandleCount: 0,
        PointerCount: 0,
        Reserved: [0; 10],
    };
    // SAFETY: an open handle, and a live structure of the type that belongs
    // to this question, with its size. No length is asked for.
    let status = unsafe {
        NtQueryObject(
            file.as_raw_handle(),
            ObjectBasicInformation,
            (&raw mut info).cast(),
            length(size_of_val(&info)),
            ptr::null_mut(),
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!("status {status:#x}")));
    }
    Ok(info.GrantedAccess)
}

/// A process, open to be looked at and maybe to be given a handle.
struct Process(OwnedHandle);

impl Process {
    fn open(pid: u32) -> io::Result<Self> {
        let access = PROCESS_DUP_HANDLE | PROCESS_QUERY_LIMITED_INFORMATION;
        // SAFETY: no pointers go in.
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a new handle that nobody else owns or closes.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    fn started(&self) -> io::Result<u64> {
        started(self.0.as_raw_handle())
    }

    fn image(&self) -> io::Result<PathBuf> {
        image(self.0.as_raw_handle())
    }
}

/// When the process `process` started.
fn started(process: HANDLE) -> io::Result<u64> {
    const NEVER: FILETIME = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let [mut created, mut ended, mut kernel, mut user] = [NEVER; 4];
    // SAFETY: an open handle and four live structures of the type it fills.
    check(unsafe {
        GetProcessTimes(
            process,
            &raw mut created,
            &raw mut ended,
            &raw mut kernel,
            &raw mut user,
        )
    })?;
    Ok(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

/// The program file the process `process` runs.
fn image(process: HANDLE) -> io::Result<PathBuf> {
    let mut room = 512usize;
    loop {
        let mut name = vec![0u16; room];
        let mut len = length(name.len());
        // SAFETY: an open handle, and a live buffer with its length in
        // characters, which is replaced by the length of the name.
        let done = check(unsafe {
            QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &raw mut len)
        });
        match done {
            Ok(()) => {
                name.truncate(usize::try_from(len).unwrap_or(0));
                return Ok(OsString::from_wide(&name).into());
            }
            Err(error) if is(&error, ERROR_INSUFFICIENT_BUFFER) && room < MAX_PATH => {
                room = room.saturating_mul(4).min(MAX_PATH);
            }
            Err(error) => return Err(error),
        }
    }
}

fn this() -> HANDLE {
    // SAFETY: no arguments; the answer is a constant that stands for this
    // process and is never closed.
    unsafe { GetCurrentProcess() }
}

/// This process, as a [`Request`] names it.
///
/// # Errors
///
/// When the system does not say.
pub fn this_process() -> io::Result<Caller> {
    Ok(Caller {
        pid: std::process::id(),
        started: started(this())?,
    })
}

/// The program file of this process, spelled as [`hand_over`] sees those of
/// others.
///
/// # Errors
///
/// When the system does not say.
pub fn this_image() -> io::Result<PathBuf> {
    image(this())
}

/// Lets this process open those of other users. An administrator has this
/// right, but it is off until asked for. It is needed when a user without
/// administrator rights had somebody else type their password: the broker
/// then runs as that person.
fn reach_other_users() -> io::Result<()> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: `token` takes a new handle.
    check(unsafe {
        OpenProcessToken(
            this(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &raw mut token,
        )
    })?;
    // SAFETY: the call succeeded, so this is a new handle nobody else owns.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    // SAFETY: a constant text with its end, and a live structure to fill.
    check(unsafe { LookupPrivilegeValueW(ptr::null(), SE_DEBUG_NAME, &raw mut luid) })?;
    let wanted = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    // SAFETY: an open token and a live structure with the one entry it
    // counts; the state before is not asked for.
    check(unsafe {
        AdjustTokenPrivileges(
            token.as_raw_handle(),
            0,
            &raw const wanted,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    })?;
    // It also succeeds when it changed nothing.
    // SAFETY: no arguments.
    if unsafe { GetLastError() } == ERROR_NOT_ALL_ASSIGNED {
        return Err(io::Error::from_raw_os_error(
            ERROR_NOT_ALL_ASSIGNED.cast_signed(),
        ));
    }
    Ok(())
}

/// The process of `caller`, once it is certain that it is the one that
/// asked, and that it runs the program `app`. While it is held open its
/// number goes to nobody else.
fn find(caller: Caller, app: &Path) -> Result<Process, Refusal> {
    let process = match Process::open(caller.pid) {
        Err(error) if is(&error, ERROR_ACCESS_DENIED) => {
            reach_other_users().map_err(|_| Refusal::NotTheApp)?;
            Process::open(caller.pid)
        }
        result => result,
    }
    .map_err(|_| Refusal::NotTheApp)?;
    let same_time = process.started().is_ok_and(|at| at == caller.started);
    // Both spelled by the same call, which only leaves the case open.
    let plain = |path: &Path| path.to_string_lossy().to_lowercase();
    let same_program = process
        .image()
        .is_ok_and(|image| plain(&image) == plain(app));
    if same_time && same_program {
        Ok(process)
    } else {
        Err(Refusal::NotTheApp)
    }
}

/// Opens the drive of `request` for reading only and puts a handle to it
/// into the process that asked, which must run the program `app`. Returns
/// the handle's value there.
///
/// # Errors
///
/// Why there is no handle. The process that asked then has none either.
pub fn hand_over(request: &Request, app: &Path) -> Result<u32, Refusal> {
    let process = find(request.caller, app)?;
    // Looked at before it is opened for reading, and again once it is: the
    // name may lead to another drive by then.
    let is_offered = |file: &File| match number_of(file) {
        Ok(number) if number == request.disk => match describe(file) {
            Ok(description) if description.is_external() => Ok(()),
            _ => Err(Refusal::NotExternal),
        },
        _ => Err(Refusal::NoSuchDisk),
    };
    let seen = open_to_ask(disk::path_of(request.disk)).map_err(|_| Refusal::NoSuchDisk)?;
    is_offered(&seen)?;
    let drive = open_to_read(request.disk).map_err(|_| Refusal::NotOpened)?;
    is_offered(&drive)?;
    if !is_read_only(&drive).unwrap_or(false) {
        return Err(Refusal::NotOpened);
    }
    give(&drive, &process).map_err(|_| Refusal::NotHandedOver)
}

/// Puts a copy of `file` into `process`, with the same rights.
fn give(file: &File, process: &Process) -> io::Result<u32> {
    let mut there: HANDLE = ptr::null_mut();
    let target = process.0.as_raw_handle();
    // SAFETY: the file and both processes are open; `there` takes the value
    // the handle has in the other process, which owns it from then on.
    check(unsafe {
        DuplicateHandle(
            this(),
            file.as_raw_handle(),
            target,
            &raw mut there,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    })?;
    if let Some(code) = crate::protocol::exit_code_of_handle(there.addr()) {
        return Ok(code);
    }
    // It could not be told to the app, so it must not stay there.
    // SAFETY: closes the handle just made in the other process; nobody
    // there knows of it.
    unsafe {
        DuplicateHandle(
            target,
            there,
            ptr::null_mut(),
            ptr::null_mut(),
            0,
            0,
            DUPLICATE_CLOSE_SOURCE,
        );
    }
    Err(io::Error::other("the handle has an odd value"))
}

/// Takes over the handle the broker put into this process, once it is
/// certain that it is the drive with the number `disk`, open for reading
/// only.
///
/// # Errors
///
/// When it is anything else. A handle of this process with that value that
/// is no such drive belongs to somebody else and is left alone.
pub fn adopt(handle: u32, disk: u32) -> io::Result<File> {
    let raw: RawHandle = ptr::without_provenance_mut(usize::try_from(handle).unwrap_or(0));
    // SAFETY: only asked questions until it is known what it is, and never
    // closed unless it turns out to be the drive. A value that is no handle
    // makes the first question fail.
    let file = ManuallyDrop::new(unsafe { File::from_raw_handle(raw) });
    let there = match number_of(&file) {
        Ok(there) => there,
        Err(error) => {
            // The drive was pulled out on the way. The value comes from the
            // broker this process started, and it is a handle to a device
            // that has gone, with the very rights the broker gives: that is
            // the one it made, so it is closed here. Anything less certain
            // is left alone.
            let left = error.raw_os_error().is_some_and(disk::is_disconnect);
            if left && rights_of(&file).is_ok_and(|rights| rights == READ_RIGHTS) {
                drop(ManuallyDrop::into_inner(file));
            }
            return Err(error);
        }
    };
    if there != disk {
        return Err(io::Error::other("the helper handed over another drive"));
    }
    // The drive that was asked for: it was made for this process, and is
    // closed here when it is not taken.
    let file = ManuallyDrop::into_inner(file);
    if is_read_only(&file)? {
        Ok(file)
    } else {
        Err(io::Error::other(
            "the handle received is open for more than reading",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the broker opens has these rights and not only some of them:
    /// `adopt` knows its handle by them.
    #[test]
    fn a_drive_opened_for_reading_has_exactly_the_rights_named() {
        let Some(file) = (0..16).find_map(|disk| open_to_read(disk).ok()) else {
            println!("skipped: no drive, or no administrator rights");
            return;
        };
        assert_eq!(rights_of(&file).unwrap(), READ_RIGHTS);
    }

    /// The whole way of a handle, from this process into this process. The
    /// one used here can only ask, which needs no rights and is less than
    /// reading; `tests/windows.rs` checks one that reads.
    #[test]
    fn a_handle_arrives_and_is_taken_over() {
        let drive = |disk: &u32| open_to_ask(disk::path_of(*disk)).ok();
        let Some((disk, file)) = (0..16).find_map(|disk| Some((disk, drive(&disk)?))) else {
            println!("skipped: no drive on this computer");
            return;
        };
        let me = this_process().unwrap();
        let process = find(me, &this_image().unwrap()).unwrap();
        let value = give(&file, &process).unwrap();
        drop(file);
        assert!(adopt(value, disk + 1).is_err());
        let taken = adopt(value, disk).unwrap();
        assert_eq!(number_of(&taken).unwrap(), disk);
    }
}
