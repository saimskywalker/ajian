//! Read-only access to disks and disk images.
//!
//! Everything Ajian reads from a source goes through [`ReadAt`]. The trait has
//! no way to write, so no code built on it can change a source.
//!
//! Data that comes back from a source is untrusted. This crate only moves
//! bytes; it never interprets them.

#![cfg_attr(not(windows), forbid(unsafe_code))]
#![cfg_attr(
    test,
    allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)
)]

mod cache;
mod device;
mod error;
mod image;
mod mem;
mod source;
#[cfg(any(windows, test))]
mod volume;
mod window;

pub use cache::Cached;
pub use device::{Aligned, DeviceFile};
pub use error::{Error, Result};
pub use image::ImageFile;
pub use mem::MemSource;
pub use source::ReadAt;
#[cfg(windows)]
pub use volume::volume_of;
pub use window::Window;

/// Copies as much of `src` as fits into `dst` and returns the number of bytes.
fn copy_prefix(dst: &mut [u8], src: &[u8]) -> usize {
    let n = dst.len().min(src.len());
    if let (Some(d), Some(s)) = (dst.get_mut(..n), src.get(..n)) {
        d.copy_from_slice(s);
    }
    n
}

/// Widens a length to `u64`. Lossless on every platform Ajian supports.
fn to_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}
