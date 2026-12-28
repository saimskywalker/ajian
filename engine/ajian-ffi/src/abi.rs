//! The C functions the app calls.
//!
//! This is the only module of the engine that uses `unsafe`: it has to read
//! the caller's buffers and hand out buffers of its own. Each function
//! turns raw pointers into safe values at once and leaves the work to the
//! safe functions of this crate.
//!
//! Memory rules, the same for every function: the request buffer belongs to
//! the caller and is only read during the call. A returned buffer belongs
//! to the caller, who gives it back with [`ajian_free`], with the length it
//! was told, exactly once.
#![allow(unsafe_code)]

use std::ptr;

/// The bytes the caller passed, as text. `None` when there are none or they
/// are not UTF-8.
///
/// # Safety
/// `request` must point to `len` readable bytes that stay unchanged during
/// the call, or be null.
unsafe fn request_text<'a>(request: *const u8, len: usize) -> Option<&'a str> {
    if request.is_null() || isize::try_from(len).is_err() {
        return None;
    }
    // SAFETY: the pointer is not null, and the caller promises `len`
    // readable bytes that nobody changes while this call runs. `len` fits
    // in `isize`, as `from_raw_parts` requires.
    let bytes = unsafe { std::slice::from_raw_parts(request, len) };
    std::str::from_utf8(bytes).ok()
}

/// Gives `bytes` to the caller: stores the length in `out_len` and returns
/// the buffer, to be given back with [`ajian_free`].
///
/// # Safety
/// `out_len` must point to a writable `usize`.
unsafe fn hand_out(bytes: Vec<u8>, out_len: *mut usize) -> *mut u8 {
    let boxed = bytes.into_boxed_slice();
    // SAFETY: the caller promises `out_len` is a valid place for a `usize`.
    unsafe { out_len.write(boxed.len()) };
    Box::into_raw(boxed).cast::<u8>()
}

/// Answers one request. See [`crate::call`] for the requests.
///
/// Returns the answer as UTF-8 JSON of `*out_len` bytes (not terminated by
/// a zero), to be released with [`ajian_free`]. Returns null only when
/// `out_len` is null.
///
/// # Safety
/// `request` must point to `len` readable bytes, and `out_len` to a
/// writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ajian_call(
    request: *const u8,
    len: usize,
    out_len: *mut usize,
) -> *mut u8 {
    if out_len.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: the caller's promise about `request` and `len` is passed on.
    let answer = match unsafe { request_text(request, len) } {
        Some(request) => crate::call(request),
        None => r#"{"error":"the request is not UTF-8 text"}"#.to_owned(),
    };
    // SAFETY: `out_len` is not null and the caller promises it is writable.
    unsafe { hand_out(answer.into_bytes(), out_len) }
}

/// The bytes of a found picture. See [`crate::preview`] for the request.
///
/// Returns `*out_len` bytes to be released with [`ajian_free`], or null
/// (and a length of zero) when there is no picture to show.
///
/// # Safety
/// `request` must point to `len` readable bytes, and `out_len` to a
/// writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ajian_preview(
    request: *const u8,
    len: usize,
    out_len: *mut usize,
) -> *mut u8 {
    if out_len.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: the caller's promise about `request` and `len` is passed on.
    let picture = unsafe { request_text(request, len) }.and_then(crate::preview);
    match picture {
        // SAFETY: `out_len` is not null and the caller promises it is
        // writable.
        Some(bytes) => unsafe { hand_out(bytes, out_len) },
        None => {
            // SAFETY: as above.
            unsafe { out_len.write(0) };
            ptr::null_mut()
        }
    }
}

/// Releases a buffer returned by [`ajian_call`] or [`ajian_preview`]. Null
/// is ignored.
///
/// # Safety
/// `buffer` and `len` must be exactly what one of those functions returned,
/// and the buffer must not have been released before or be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ajian_free(buffer: *mut u8, len: usize) {
    if buffer.is_null() {
        return;
    }
    // SAFETY: the caller promises this is a buffer from `hand_out`, which
    // made it with `Box::into_raw` from a boxed slice of this length, and
    // that it is released only once. Putting the box back together frees it
    // with the allocator that made it.
    drop(unsafe { Box::from_raw(ptr::slice_from_raw_parts_mut(buffer, len)) });
}
