//! The Windows calls the standard library does not offer.
//!
//! This is the only module of the crate that uses `unsafe`. Every call gets
//! a handle borrowed from an open [`File`] and a buffer that lives on this
//! side for the whole call, with its true size.

#![allow(unsafe_code)]

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{ERROR_HANDLE_EOF, ERROR_MORE_DATA};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
    FILE_BASIC_INFO, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_ID_INFO, FILE_INFO_BY_HANDLE_CLASS,
    FILE_STANDARD_INFO, FileAttributeTagInfo, FileBasicInfo, FileDispositionInfo,
    FileDispositionInfoEx, FileIdInfo, FileRenameInfo, FileStandardInfo, FileStreamInfo,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
    GetVolumeInformationByHandleW, SetFileInformationByHandle,
};

use super::Id;

pub(super) struct Info {
    pub(super) id: Id,
    pub(super) attributes: u32,
    pub(super) size: u64,
    /// The kind of reparse point; only means something with that attribute.
    pub(super) reparse_tag: u32,
    pub(super) modified: i64,
    pub(super) changed: i64,
    pub(super) links: u64,
    pub(super) allocated: u64,
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The size of a value, as Windows wants it.
fn size_of_value<T>(value: &T) -> u32 {
    u32::try_from(size_of_val(value)).unwrap_or(0)
}

/// Fills `into` with one of the fixed-size answers about an open file.
///
/// # Safety
///
/// `T` must be the plain structure that belongs to `class`.
unsafe fn query<T>(file: &File, class: FILE_INFO_BY_HANDLE_CLASS, into: &mut T) -> io::Result<()> {
    // SAFETY: the handle is open for the length of the call, and the buffer
    // is a live `T` with its own size.
    check(unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            class,
            std::ptr::from_mut(into).cast(),
            size_of_value(into),
        )
    })
}

fn join(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

pub(super) fn info(file: &File) -> io::Result<Info> {
    let mut basic = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: an open handle and a live structure of the type it fills.
    check(unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut basic) })?;

    // The short serial number, because it is the same when the volume is
    // reached through a network share, and the guard must know it then too.
    let volume = u64::from(basic.dwVolumeSerialNumber);
    // 128-bit numbers, which ReFS needs. FAT does not have them.
    let mut wide = FILE_ID_INFO::default();
    // SAFETY: `FILE_ID_INFO` is the structure of `FileIdInfo`.
    let id = match unsafe { query(file, FileIdInfo, &mut wide) } {
        Ok(()) => Id {
            volume,
            file: u128::from_le_bytes(wide.FileId.Identifier),
        },
        Err(_) => Id {
            volume,
            file: u128::from(join(basic.nFileIndexHigh, basic.nFileIndexLow)),
        },
    };

    let mut standard = FILE_STANDARD_INFO::default();
    // SAFETY: `FILE_STANDARD_INFO` is the structure of `FileStandardInfo`.
    unsafe { query(file, FileStandardInfo, &mut standard) }?;

    let mut times = FILE_BASIC_INFO::default();
    // SAFETY: `FILE_BASIC_INFO` is the structure of `FileBasicInfo`.
    unsafe { query(file, FileBasicInfo, &mut times) }?;

    let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
    if basic.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        // SAFETY: `FILE_ATTRIBUTE_TAG_INFO` is the structure of
        // `FileAttributeTagInfo`.
        unsafe { query(file, FileAttributeTagInfo, &mut tag) }?;
    }

    let modified = join(
        basic.ftLastWriteTime.dwHighDateTime,
        basic.ftLastWriteTime.dwLowDateTime,
    );
    Ok(Info {
        id,
        attributes: basic.dwFileAttributes,
        size: join(basic.nFileSizeHigh, basic.nFileSizeLow),
        reparse_tag: tag.ReparseTag,
        modified: modified.cast_signed(),
        changed: times.ChangeTime,
        links: u64::from(basic.nNumberOfLinks),
        allocated: u64::try_from(standard.AllocationSize).unwrap_or(0),
    })
}

/// Renames the open file to `to`, a full path on the same volume. Fails when
/// something with that name exists.
pub(super) fn rename(file: &File, to: &Path) -> io::Result<()> {
    // FILE_RENAME_INFO ends in a name of any length, so it is laid out here
    // by hand: flags (4 bytes), padding up to pointer size, root folder
    // (pointer, null), length of the name in bytes (4 bytes), the name, and
    // a closing zero.
    let name: Vec<u8> = to
        .as_os_str()
        .encode_wide()
        .flat_map(u16::to_ne_bytes)
        .collect();
    let length = u32::try_from(name.len()).map_err(|_| io::ErrorKind::InvalidFilename)?;
    let mut bytes = vec![0u8; size_of::<usize>().saturating_mul(2)];
    bytes.extend(length.to_ne_bytes());
    bytes.extend(name);
    bytes.extend([0, 0]);
    // The system may insist on the size of the whole structure.
    let smallest = size_of::<windows_sys::Win32::Storage::FileSystem::FILE_RENAME_INFO>();
    bytes.resize(bytes.len().max(smallest), 0);
    // In `u64`s, so that the buffer is aligned like the structure.
    let words: Vec<u64> = bytes
        .chunks(8)
        .map(|chunk| {
            let mut word = [0u8; 8];
            for (to, from) in word.iter_mut().zip(chunk) {
                *to = *from;
            }
            u64::from_ne_bytes(word)
        })
        .collect();
    let size = u32::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidFilename)?;
    // SAFETY: an open handle and a live, aligned buffer of at least `size`
    // bytes that holds a FILE_RENAME_INFO with its name.
    check(unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            words.as_ptr().cast(),
            size,
        )
    })
}

/// The full path the open file or folder has right now, links resolved, in
/// the same form that `std::fs::canonicalize` gives.
pub(super) fn final_path(file: &File) -> io::Result<PathBuf> {
    // The longest path Windows knows, with room for its prefix.
    let mut path = vec![0u16; 33_000];
    // SAFETY: an open handle and a live buffer with its length in characters.
    // Flags 0: a normalized path with a drive letter.
    let length =
        unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), path.as_mut_ptr(), 33_000, 0) };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    let length = usize::try_from(length).unwrap_or(usize::MAX);
    let path = path.get(..length).ok_or(io::ErrorKind::InvalidFilename)?;
    Ok(OsString::from_wide(path).into())
}

/// Marks the open file for deletion; it goes when the handle is closed.
///
/// A folder with the read-only attribute is deleted too: on folders it only
/// marks a special look. Windows before 10 and some filesystems cannot do
/// that and get the plain call.
pub(super) fn delete(file: &File, folder: bool) -> io::Result<()> {
    if folder {
        let info = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
        };
        // SAFETY: an open handle and a live structure of the class's type.
        let done = check(unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfoEx,
                std::ptr::from_ref(&info).cast(),
                size_of_value(&info),
            )
        });
        if done.is_ok() {
            return Ok(());
        }
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: an open handle and a live structure of the class's type.
    check(unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            size_of_value(&info),
        )
    })
}

/// The name of the filesystem the open file is on, such as `NTFS`.
pub(super) fn filesystem(file: &File) -> io::Result<String> {
    let mut name = [0u16; 64];
    // SAFETY: an open handle, a live buffer with its length in characters,
    // and null for everything that is not wanted.
    check(unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name.as_mut_ptr(),
            64,
        )
    })?;
    let len = name.iter().position(|unit| *unit == 0).unwrap_or(0);
    Ok(String::from_utf16_lossy(
        name.get(..len).unwrap_or_default(),
    ))
}

/// Whether the file has streams beside its contents (`file.txt:name`).
pub(super) fn has_named_streams(file: &File) -> io::Result<bool> {
    // Entries start with the offset of the next one, zero in the last. The
    // contents are an entry themselves, so a second one is a named stream.
    let mut buffer = [0u64; 128];
    // SAFETY: the class fills a buffer of any size; an array of integers has
    // no invalid contents.
    match unsafe { query(file, FileStreamInfo, &mut buffer) } {
        Ok(()) => {
            let first = buffer.first().copied().unwrap_or(0).to_ne_bytes();
            Ok(first.iter().take(4).any(|byte| *byte != 0))
        }
        Err(error) => match error.raw_os_error().map(i32::cast_unsigned) {
            Some(ERROR_MORE_DATA) => Ok(true),
            // No streams at all.
            Some(ERROR_HANDLE_EOF) => Ok(false),
            _ => Err(error),
        },
    }
}
