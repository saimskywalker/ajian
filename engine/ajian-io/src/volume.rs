//! Which volume an open file or folder is on, on Windows.
//!
//! Windows gives every volume a name of its own, `\\?\Volume{...}`, which
//! stays the same whatever letters or folders it is reached by. The name is
//! asked of the open file, so links, mounted folders and letters made with
//! `subst` on the way to it have all been followed already.

/// The volume's name in the path `path`, which starts with it. `None` for
/// any other path, such as one in the network.
fn volume_in(path: &str) -> Option<&str> {
    const PREFIX: &str = r"\\?\Volume{";
    let rest = path.strip_prefix(PREFIX)?;
    let id = rest.split_once('}')?.0;
    let plain = !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
    let end = PREFIX.len().checked_add(id.len())?.checked_add(1)?;
    let ends = matches!(path.as_bytes().get(end), None | Some(b'\\'));
    if plain && ends { path.get(..end) } else { None }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod call {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_GUID};

    /// The longest path Windows has.
    const MAX_PATH: usize = 32 << 10;

    /// The name of the volume `file` is on, without a `\` at its end.
    ///
    /// # Errors
    ///
    /// When it is on none that has a name, as in the network, or when the
    /// volume is no longer there.
    pub fn volume_of(file: &File) -> io::Result<String> {
        let mut room = 512usize;
        loop {
            let mut path = vec![0u16; room];
            let len = u32::try_from(path.len()).unwrap_or(0);
            // SAFETY: the handle is open for the length of the call, and the
            // buffer is live and given with its length in characters.
            let got = unsafe {
                GetFinalPathNameByHandleW(
                    file.as_raw_handle(),
                    path.as_mut_ptr(),
                    len,
                    VOLUME_NAME_GUID,
                )
            };
            let got = usize::try_from(got).unwrap_or(0);
            if got == 0 {
                return Err(io::Error::last_os_error());
            }
            // Too small: the answer is then the room it needs.
            if got >= room {
                if room >= MAX_PATH {
                    return Err(io::Error::from(io::ErrorKind::InvalidFilename));
                }
                room = got.saturating_add(1).min(MAX_PATH);
                continue;
            }
            path.truncate(got);
            let path = String::from_utf16_lossy(&path);
            return super::volume_in(&path)
                .map(str::to_owned)
                .ok_or_else(|| io::Error::from(io::ErrorKind::Unsupported));
        }
    }
}

#[cfg(windows)]
pub use call::volume_of;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_volume_is_read_from_the_start_of_a_path() {
        let volume = r"\\?\Volume{4c1b02c1-d990-11dc-99ae-806e6f6e6963}";
        for path in [
            volume.to_owned(),
            format!(r"{volume}\"),
            format!(r"{volume}\Users\x}}y"),
        ] {
            assert_eq!(volume_in(&path), Some(volume), "{path}");
        }
        for bad in [
            r"\\?\UNC\server\share\x",
            r"\\?\C:\Users",
            r"\\?\Volume{}\x",
            r"\\?\Volume{4c1b02c1",
            r"\\?\Volume{../..}\x",
            r"\\?\Volume{4c1b}x",
            r"C:\Volume{4c1b}\x",
            "",
        ] {
            assert_eq!(volume_in(bad), None, "{bad}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn files_of_one_folder_are_on_one_volume() {
        let folder = std::env::temp_dir().join(format!("ajian-volume-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let open = |name: &str| std::fs::File::create(folder.join(name)).unwrap();
        // A name longer than the first room for it.
        let long = "x".repeat(200);
        let (one, two) = (open("one"), open(&long));
        assert_eq!(volume_of(&one).unwrap(), volume_of(&two).unwrap());
        drop((one, two));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
