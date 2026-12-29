//! Opening a drive after the system's administrator prompt.
//!
//! On macOS, `/usr/libexec/authopen -stdoutpipe -o 0 /dev/rdisk4` asks for
//! the right to read the device (`sys.openfile.readonly./dev/rdisk4`) with
//! the system's own dialog, opens it read-only, and sends the open
//! descriptor back over its standard output, which must be a Unix socket,
//! as `SCM_RIGHTS` ancillary data. The message is two bytes: a zero, then
//! zero when a descriptor comes with it, or the `errno` of the failure
//! (`ECANCELED` when the dialog was cancelled, `EACCES` when the right was
//! refused) without one. authopen then exits. The app reads the device in
//! its own unprivileged process; nothing runs as root for longer than the
//! `open`.
//!
//! Nothing here waits for ever: the wait for the answer ends when the user
//! gives up or after [`PROMPT_LIMIT`], and a helper that does not exit is
//! stopped.
//!
//! The `unsafe` here is `recvmsg`, `fcntl`, and on macOS the two `ioctl`s
//! that ask a device for its block size and block count. Each block says
//! why it is sound.
#![allow(unsafe_code)]
// Elsewhere than on macOS only the tests use the handshake.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::ffi::OsStr;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::mem;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

/// The system's helper that opens files after an authorization prompt.
pub(crate) const AUTHOPEN: &str = "/usr/libexec/authopen";

/// The flags authopen passes to `open(2)`: `O_RDONLY`, so the drive can
/// never be written through the descriptor.
const READ_ONLY_FLAGS: &str = "0";

/// The most descriptors one message is read with. authopen sends one; room
/// for more lets extra ones be seen and closed instead of lost.
const MAX_FDS: usize = 4;

/// How many `recvmsg` calls the two-byte answer may take.
const MAX_RECEIVES: usize = 8;

/// How long the system's dialog may stay unanswered.
const PROMPT_LIMIT: Duration = Duration::from_secs(5 * 60);

/// How often a wait looks whether it should end.
const WAIT_STEP: Duration = Duration::from_millis(100);

/// How long the helper may take to exit once it has answered, and again
/// after it was told to.
const EXIT_LIMIT: Duration = Duration::from_secs(2);

/// The most of the helper's error messages that is kept.
const MAX_SAID: u64 = 4096;

/// Why a drive could not be opened.
#[derive(Debug)]
pub(crate) enum OpenFailure {
    /// The user cancelled the system's dialog.
    Cancelled,
    /// The system did not grant the right, for one because the password
    /// was wrong or the account is not an administrator.
    Refused,
    /// The dialog was not answered in time.
    TimedOut,
    /// The right was granted, or never asked for, and opening failed.
    Failed(String),
    /// The helper ended without sending a descriptor or a reason.
    NoDescriptor(String),
    /// The descriptor that came is open for writing. It was closed unused.
    Writable,
}

impl OpenFailure {
    /// The name the app tells the failures apart by.
    pub(crate) const fn code(&self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Refused => "refused",
            Self::TimedOut => "timed_out",
            Self::Failed(_) | Self::NoDescriptor(_) | Self::Writable => "failed",
        }
    }
}

impl fmt::Display for OpenFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("the administrator prompt was cancelled"),
            Self::Refused => f.write_str("the system did not allow reading the drive"),
            Self::TimedOut => f.write_str("the administrator prompt was not answered in time"),
            Self::Failed(detail) => write!(f, "the drive could not be opened: {detail}"),
            Self::NoDescriptor(detail) => write!(f, "no descriptor was received: {detail}"),
            Self::Writable => f.write_str("the descriptor received is open for writing"),
        }
    }
}

/// Opens `device` read-only through authopen, which shows the system's
/// administrator prompt. Blocks until the user has answered it, `cancelled`
/// says to give up, or [`PROMPT_LIMIT`] has passed.
pub(crate) fn open_with_prompt(
    device: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<File, OpenFailure> {
    run_helper(
        Path::new(AUTHOPEN),
        &authopen_arguments(device),
        PROMPT_LIMIT,
        cancelled,
    )
}

/// What authopen is told: send the descriptor back, opened for reading.
fn authopen_arguments(device: &Path) -> [&OsStr; 4] {
    [
        OsStr::new("-stdoutpipe"),
        OsStr::new("-o"),
        OsStr::new(READ_ONLY_FLAGS),
        device.as_os_str(),
    ]
}

/// Runs `program` with its standard output on one end of a socket pair
/// and takes the descriptor it sends back on the other, as authopen does.
fn run_helper(
    program: &Path,
    args: &[&OsStr],
    limit: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<File, OpenFailure> {
    let failed = |e: io::Error| OpenFailure::Failed(e.to_string());
    let (ours, theirs) = UnixStream::pair().map_err(failed)?;
    // A socket for the messages too: unlike a pipe it can be read without
    // waiting for whoever still holds the other end.
    let (messages, their_messages) = UnixStream::pair().map_err(failed)?;
    messages.set_nonblocking(true).map_err(failed)?;
    ours.set_read_timeout(Some(WAIT_STEP)).map_err(failed)?;
    let child = {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(OwnedFd::from(theirs)))
            .stderr(Stdio::from(OwnedFd::from(their_messages)));
        command.spawn()
        // The command, and with it this process's copy of the helper's
        // end, is dropped here: once the helper exits, reading our end
        // sees the end of the stream.
    }
    .map_err(|e| OpenFailure::Failed(format!("{}: {e}", program.display())))?;
    let started = Instant::now();
    let received = receive(&ours, &|| {
        if cancelled() {
            Some(OpenFailure::Cancelled)
        } else if started.elapsed() >= limit {
            Some(OpenFailure::TimedOut)
        } else {
            None
        }
    });
    drop(ours);
    let patience = if received.is_ok() {
        EXIT_LIMIT
    } else {
        Duration::ZERO
    };
    let ended = end(child, patience);
    let mut said = Vec::new();
    // Not waiting ends the read with an error once all has been read.
    let _ = messages.take(MAX_SAID).read_to_end(&mut said);
    let said = String::from_utf8_lossy(&said).trim().to_owned();
    let ended = match ended {
        Some(status) if said.is_empty() => format!("the helper ended ({status})"),
        Some(status) => format!("the helper ended ({status}): {said}"),
        None => "the helper did not end".to_owned(),
    };
    interpret(received?, &ended)
}

/// Waits for `child` to exit for as long as `patience`, then stops it.
/// `None` when it exits neither way: authopen runs as root, and whether a
/// signal reaches it is for the system to say. A thread then waits for it,
/// so that it does not stay behind as a dead process.
fn end(mut child: Child, patience: Duration) -> Option<ExitStatus> {
    if let Some(status) = wait(&mut child, patience) {
        return Some(status);
    }
    let _ = child.kill();
    if let Some(status) = wait(&mut child, EXIT_LIMIT) {
        return Some(status);
    }
    let _ = thread::Builder::new()
        .name("ajian-authopen".to_owned())
        .spawn(move || child.wait());
    None
}

fn wait(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if started.elapsed() < limit => thread::sleep(Duration::from_millis(20)),
            Ok(None) | Err(_) => return None,
        }
    }
}

/// What came over the socket: the bytes, and the descriptors that came
/// with them, in order.
#[derive(Debug, Default)]
pub(crate) struct Received {
    bytes: Vec<u8>,
    fds: Vec<OwnedFd>,
    /// The kernel had more ancillary data than there was room for.
    truncated: bool,
    /// Why a descriptor could not be kept from the programs this process
    /// starts. It is then not used.
    unsafe_to_keep: Option<String>,
}

/// Reads the helper's two-byte answer and any descriptors sent with it,
/// until two bytes have come or the other end is closed. Whenever the
/// socket's read timeout passes, `give_up` may end the wait.
fn receive(
    socket: &UnixStream,
    give_up: &dyn Fn() -> Option<OpenFailure>,
) -> Result<Received, OpenFailure> {
    let mut received = Received::default();
    let mut receives = 0usize;
    while received.bytes.len() < 2 && receives < MAX_RECEIVES {
        if let Some(failure) = give_up() {
            return Err(failure);
        }
        match receive_once(socket, &mut received) {
            Ok(0) => break,
            Ok(_) => receives = receives.saturating_add(1),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(OpenFailure::NoDescriptor(e.to_string())),
        }
    }
    Ok(received)
}

/// One `recvmsg`: appends the bytes and descriptors it brings and returns
/// how many bytes came.
// The C field types differ between systems (`socklen_t` on macOS, `size_t`
// on Linux), so a conversion that is needed on one is a no-op on the other.
#[allow(clippy::useless_conversion)]
fn receive_once(socket: &UnixStream, received: &mut Received) -> io::Result<usize> {
    let fd_bytes = MAX_FDS.saturating_mul(mem::size_of::<libc::c_int>());
    let fd_bytes = u32::try_from(fd_bytes).map_err(io::Error::other)?;
    // SAFETY: `CMSG_SPACE` only computes a size from its argument.
    let space = unsafe { libc::CMSG_SPACE(fd_bytes) };
    let space = usize::try_from(space).map_err(io::Error::other)?;
    // `u64` storage keeps the control buffer aligned for `cmsghdr`, whose
    // largest field is at most eight bytes wide.
    let mut control = vec![0u64; space.div_ceil(mem::size_of::<u64>())];
    let control_len = control.len().saturating_mul(mem::size_of::<u64>());
    let mut data = [0u8; 16];
    let mut iov = libc::iovec {
        iov_base: data.as_mut_ptr().cast(),
        iov_len: data.len(),
    };
    // SAFETY: `msghdr` is a plain C struct for which all zeros is a valid
    // value (null pointers and zero lengths).
    let mut message: libc::msghdr = unsafe { mem::zeroed() };
    message.msg_iov = &raw mut iov;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = control_len.try_into().map_err(io::Error::other)?;

    let n = loop {
        // SAFETY: `message` points to `iov`, which points to `data`, and to
        // `control`; all live until this function returns, and their
        // lengths are the ones stored in `message`. `recvmsg` writes at
        // most that much into them.
        let n = unsafe { libc::recvmsg(socket.as_raw_fd(), &raw mut message, 0) };
        if n >= 0 {
            break usize::try_from(n).unwrap_or(0);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    };

    // Take every descriptor first, so that none leaks, whatever the bytes.
    take_descriptors(&message, &mut received.fds);
    for fd in &received.fds {
        // A child started by another thread must not inherit the drive.
        if let Err(error) = close_on_exec(fd) {
            received.unsafe_to_keep = Some(error.to_string());
        }
    }
    if message.msg_flags & libc::MSG_CTRUNC != 0 {
        received.truncated = true;
    }
    received
        .bytes
        .extend_from_slice(data.get(..n.min(data.len())).unwrap_or_default());
    Ok(n)
}

/// Moves the descriptors of every `SCM_RIGHTS` message in `message`'s
/// control buffer into `out`.
// The C field types differ between systems (`socklen_t` on macOS, `size_t`
// on Linux), so a conversion that is needed on one is a no-op on the other.
#[allow(clippy::useless_conversion)]
fn take_descriptors(message: &libc::msghdr, out: &mut Vec<OwnedFd>) {
    let int = mem::size_of::<libc::c_int>();
    // SAFETY: `message` was filled by `recvmsg`; its control pointer and
    // length describe the buffer the kernel wrote the headers into, which
    // is what `CMSG_FIRSTHDR` and `CMSG_NXTHDR` walk. They return null at
    // the end, and never a header outside the buffer.
    let mut header = unsafe { libc::CMSG_FIRSTHDR(message) };
    // A message has at most a few headers; the bound only guards the loop.
    for _ in 0..MAX_FDS.saturating_add(4) {
        if header.is_null() {
            break;
        }
        // SAFETY: `header` is not null and points to a `cmsghdr` inside the
        // control buffer (see above); it may be unaligned in theory, so it
        // is read without assuming alignment.
        let cmsg = unsafe { ptr::read_unaligned(header) };
        if cmsg.cmsg_level == libc::SOL_SOCKET && cmsg.cmsg_type == libc::SCM_RIGHTS {
            // SAFETY: `CMSG_LEN` only computes a size from its argument.
            let head = unsafe { libc::CMSG_LEN(0) };
            let total = usize::try_from(cmsg.cmsg_len).unwrap_or(0);
            let payload = total.saturating_sub(usize::try_from(head).unwrap_or(total));
            let count = payload.checked_div(int).unwrap_or(0).min(MAX_FDS);
            // SAFETY: `CMSG_DATA` gives the start of this header's payload,
            // which the kernel filled with `count` descriptors (the payload
            // length says so, and it is within the control buffer).
            let first = unsafe { libc::CMSG_DATA(header) }.cast::<libc::c_int>();
            for i in 0..count {
                // SAFETY: `i < count`, so the read stays inside the payload;
                // the payload need not be aligned for `c_int`.
                let fd: RawFd = unsafe { ptr::read_unaligned(first.wrapping_add(i)) };
                if fd >= 0 {
                    // SAFETY: the kernel just installed `fd` in this
                    // process's table for us, and nothing else refers to it:
                    // it is ours to own and close.
                    out.push(unsafe { OwnedFd::from_raw_fd(fd) });
                }
            }
        }
        // SAFETY: as for `CMSG_FIRSTHDR`: `header` is a header inside the
        // buffer `message` describes.
        header = unsafe { libc::CMSG_NXTHDR(message, header) };
    }
}

fn close_on_exec(fd: &OwnedFd) -> io::Result<()> {
    // SAFETY: `fcntl` with `F_GETFD` and `F_SETFD` reads and sets the flags
    // of a descriptor this process owns; it touches no memory of ours.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as above.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Whether `fd` was opened for reading only.
fn is_read_only(fd: &OwnedFd) -> io::Result<bool> {
    // SAFETY: `fcntl` with `F_GETFL` only reads the status flags of a
    // descriptor this process owns.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(flags & libc::O_ACCMODE == libc::O_RDONLY)
}

/// Turns what the helper sent into the drive, or the reason there is none.
/// `ended` says how the helper ended, for the messages.
pub(crate) fn interpret(received: Received, ended: &str) -> Result<File, OpenFailure> {
    let Received {
        bytes,
        fds,
        truncated,
        unsafe_to_keep,
    } = received;
    if let Some(error) = unsafe_to_keep {
        return Err(OpenFailure::Failed(error));
    }
    let count = fds.len();
    // Every descriptor but the first is closed when the iterator is dropped.
    let mut fds = fds.into_iter();
    match (bytes.as_slice(), fds.next()) {
        ([0, 0], Some(fd)) if count == 1 && !truncated => match is_read_only(&fd) {
            Ok(true) => Ok(File::from(fd)),
            Ok(false) => Err(OpenFailure::Writable),
            Err(error) => Err(OpenFailure::Failed(error.to_string())),
        },
        ([0, status], None) if *status != 0 => {
            let errno = i32::from(*status);
            Err(match errno {
                libc::ECANCELED => OpenFailure::Cancelled,
                libc::EACCES | libc::EPERM => OpenFailure::Refused,
                _ => {
                    OpenFailure::Failed(format!("{}; {ended}", io::Error::from_raw_os_error(errno)))
                }
            })
        }
        ([], None) => Err(OpenFailure::NoDescriptor(ended.to_owned())),
        _ => Err(OpenFailure::NoDescriptor(format!(
            "an unexpected answer of {} bytes and {count} descriptors; {ended}",
            bytes.len()
        ))),
    }
}

/// The block size and the number of blocks of the device behind `file`, as
/// the device itself says; `None` for anything that is not a disk.
#[cfg(target_os = "macos")]
pub(crate) fn geometry(file: &File) -> Option<(u32, u64)> {
    // From <sys/disk.h>: _IOR('d', 24, uint32_t) and _IOR('d', 25, uint64_t).
    const DKIOCGETBLOCKSIZE: libc::c_ulong = 0x4004_6418;
    const DKIOCGETBLOCKCOUNT: libc::c_ulong = 0x4008_6419;
    let mut block: u32 = 0;
    let mut count: u64 = 0;
    // SAFETY: DKIOCGETBLOCKSIZE writes one `uint32_t` to the pointer, which
    // points to `block`, alive and of that type. On a descriptor that is
    // not a disk the call fails and writes nothing.
    let a = unsafe { libc::ioctl(file.as_raw_fd(), DKIOCGETBLOCKSIZE, &raw mut block) };
    // SAFETY: as above, with one `uint64_t` written to `count`.
    let b = unsafe { libc::ioctl(file.as_raw_fd(), DKIOCGETBLOCKCOUNT, &raw mut count) };
    (a == 0 && b == 0 && block > 0).then_some((block, count))
}

/// Disks are only asked for their geometry on macOS.
#[cfg(not(target_os = "macos"))]
pub(crate) fn geometry(_file: &File) -> Option<(u32, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::path::PathBuf;

    use super::*;

    struct TempFile(PathBuf);

    impl TempFile {
        fn new(name: &str, data: &[u8]) -> Self {
            let path =
                std::env::temp_dir().join(format!("ajian-authopen-{name}-{}", std::process::id()));
            fs::write(&path, data).unwrap();
            Self(path)
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    /// Sends `bytes` with `fds` attached, as authopen's `send_fd` does.
    // The C field types differ between systems (`socklen_t` on macOS, `size_t`
    // on Linux), so a conversion that is needed on one is a no-op on the other.
    #[allow(clippy::useless_conversion)]
    fn send(socket: &UnixStream, bytes: &[u8], fds: &[RawFd]) {
        let mut data = bytes.to_vec();
        let mut iov = libc::iovec {
            iov_base: data.as_mut_ptr().cast(),
            iov_len: data.len(),
        };
        let payload = u32::try_from(mem::size_of_val(fds)).unwrap();
        let space = unsafe { libc::CMSG_SPACE(payload) } as usize;
        let mut control = vec![0u64; space.div_ceil(8)];
        let mut message: libc::msghdr = unsafe { mem::zeroed() };
        message.msg_iov = &raw mut iov;
        message.msg_iovlen = 1;
        if !fds.is_empty() {
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = space.try_into().unwrap();
            unsafe {
                let header = libc::CMSG_FIRSTHDR(&message);
                (*header).cmsg_level = libc::SOL_SOCKET;
                (*header).cmsg_type = libc::SCM_RIGHTS;
                (*header).cmsg_len = libc::CMSG_LEN(payload).try_into().unwrap();
                let data = libc::CMSG_DATA(header).cast::<libc::c_int>();
                for (i, fd) in fds.iter().enumerate() {
                    data.add(i).write_unaligned(*fd);
                }
            }
        }
        let sent = unsafe { libc::sendmsg(socket.as_raw_fd(), &message, 0) };
        assert_eq!(sent, bytes.len() as isize, "{}", io::Error::last_os_error());
    }

    fn exchange(bytes: &[u8], fds: &[RawFd]) -> Result<File, OpenFailure> {
        let (ours, theirs) = UnixStream::pair().unwrap();
        send(&theirs, bytes, fds);
        drop(theirs);
        interpret(receive(&ours, &|| None).unwrap(), "test")
    }

    #[test]
    fn a_descriptor_sent_with_a_zero_status_is_the_drive() {
        let temp = TempFile::new("good", b"the card's bytes");
        let file = File::open(&temp.0).unwrap();
        let mut drive = exchange(&[0, 0], &[file.as_raw_fd()]).unwrap();
        drop(file);
        let mut text = String::new();
        drive.read_to_string(&mut text).unwrap();
        assert_eq!(text, "the card's bytes");
    }

    #[test]
    fn the_answer_may_come_in_pieces() {
        let temp = TempFile::new("pieces", b"x");
        let file = File::open(&temp.0).unwrap();
        let (ours, theirs) = UnixStream::pair().unwrap();
        send(&theirs, &[0], &[]);
        send(&theirs, &[0], &[file.as_raw_fd()]);
        drop(theirs);
        assert!(interpret(receive(&ours, &|| None).unwrap(), "test").is_ok());
    }

    #[test]
    fn a_status_without_a_descriptor_says_why() {
        let cancelled = u8::try_from(libc::ECANCELED).unwrap();
        let refused = u8::try_from(libc::EACCES).unwrap();
        let missing = u8::try_from(libc::ENOENT).unwrap();
        assert!(matches!(
            exchange(&[0, cancelled], &[]),
            Err(OpenFailure::Cancelled)
        ));
        assert!(matches!(
            exchange(&[0, refused], &[]),
            Err(OpenFailure::Refused)
        ));
        let Err(OpenFailure::Failed(detail)) = exchange(&[0, missing], &[]) else {
            panic!("expected a failure");
        };
        assert!(!detail.is_empty());
    }

    #[test]
    fn nothing_or_garbage_is_no_descriptor() {
        assert!(matches!(
            exchange(&[], &[]),
            Err(OpenFailure::NoDescriptor(_))
        ));
        assert!(matches!(
            exchange(b"garbage", &[]),
            Err(OpenFailure::NoDescriptor(_))
        ));
        // A descriptor with a failure status is not taken either.
        let temp = TempFile::new("mixed", b"x");
        let file = File::open(&temp.0).unwrap();
        assert!(matches!(
            exchange(&[0, 5], &[file.as_raw_fd()]),
            Err(OpenFailure::NoDescriptor(_))
        ));
        assert!(matches!(
            exchange(&[1, 0], &[file.as_raw_fd()]),
            Err(OpenFailure::NoDescriptor(_))
        ));
    }

    #[test]
    fn more_than_one_descriptor_is_refused() {
        let temp = TempFile::new("two", b"x");
        let a = File::open(&temp.0).unwrap();
        let b = File::open(&temp.0).unwrap();
        assert!(matches!(
            exchange(&[0, 0], &[a.as_raw_fd(), b.as_raw_fd()]),
            Err(OpenFailure::NoDescriptor(_))
        ));
    }

    #[test]
    fn a_writable_descriptor_is_never_used() {
        let temp = TempFile::new("writable", b"keep");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&temp.0)
            .unwrap();
        assert!(matches!(
            exchange(&[0, 0], &[file.as_raw_fd()]),
            Err(OpenFailure::Writable)
        ));
        assert_eq!(fs::read(&temp.0).unwrap(), b"keep");
    }

    fn sh(script: &str) -> Result<File, OpenFailure> {
        run_helper(
            Path::new("/bin/sh"),
            &[OsStr::new("-c"), OsStr::new(script)],
            Duration::from_secs(20),
            &|| false,
        )
    }

    #[test]
    fn authopen_is_only_ever_asked_to_read() {
        assert_eq!(libc::O_RDONLY.to_string(), READ_ONLY_FLAGS);
        let arguments = authopen_arguments(Path::new("/dev/rdisk4"));
        assert_eq!(arguments, ["-stdoutpipe", "-o", "0", "/dev/rdisk4"]);
    }

    /// Runs a helper that never answers. `exec` makes the shell the
    /// sleeping process itself, so stopping it leaves nothing behind.
    fn stuck(limit: Duration, cancelled: &dyn Fn() -> bool) -> (OpenFailure, Duration) {
        let started = Instant::now();
        let failure = run_helper(
            Path::new("/bin/sh"),
            &[OsStr::new("-c"), OsStr::new("exec sleep 60")],
            limit,
            cancelled,
        )
        .unwrap_err();
        (failure, started.elapsed())
    }

    #[test]
    fn a_helper_that_never_answers_ends_after_the_limit() {
        let (failure, took) = stuck(Duration::from_millis(300), &|| false);
        assert!(matches!(failure, OpenFailure::TimedOut), "{failure:?}");
        assert!(took < Duration::from_secs(20), "{took:?}");
    }

    #[test]
    fn the_wait_for_an_answer_can_be_given_up() {
        let started = Instant::now();
        let give_up = || started.elapsed() > Duration::from_millis(200);
        let (failure, took) = stuck(Duration::from_secs(60), &give_up);
        assert!(matches!(failure, OpenFailure::Cancelled), "{failure:?}");
        assert!(took < Duration::from_secs(20), "{took:?}");
    }

    #[test]
    fn a_helper_that_answers_but_does_not_exit_is_stopped() {
        let started = Instant::now();
        let script = format!("printf '\\000\\{:o}'; exec sleep 60", libc::ECANCELED);
        assert!(matches!(sh(&script), Err(OpenFailure::Cancelled)));
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_helper_that_exits_without_an_answer_is_no_descriptor() {
        let Err(OpenFailure::NoDescriptor(detail)) = sh("echo 'went wrong' >&2; exit 3") else {
            panic!("expected no descriptor");
        };
        assert!(detail.contains('3'), "{detail}");
        assert!(detail.contains("went wrong"), "{detail}");
    }

    #[test]
    fn a_helper_that_reports_a_cancel_is_a_cancel() {
        // printf takes the status byte in octal.
        let script = format!("printf '\\000\\{:o}'; exit 1", libc::ECANCELED);
        assert!(matches!(sh(&script), Err(OpenFailure::Cancelled)));
        let script = format!("printf '\\000\\{:o}'; exit 1", libc::EACCES);
        assert!(matches!(sh(&script), Err(OpenFailure::Refused)));
    }

    #[test]
    fn a_helper_that_sends_garbage_is_no_descriptor() {
        assert!(matches!(
            sh("printf 'not a descriptor'; exit 0"),
            Err(OpenFailure::NoDescriptor(_))
        ));
    }

    #[test]
    fn a_helper_that_cannot_start_is_a_failure() {
        assert!(matches!(
            run_helper(
                Path::new("/nonexistent/authopen"),
                &[],
                Duration::ZERO,
                &|| false
            ),
            Err(OpenFailure::Failed(_))
        ));
    }

    #[test]
    fn the_codes_tell_the_app_what_happened() {
        assert_eq!(OpenFailure::Cancelled.code(), "cancelled");
        assert_eq!(OpenFailure::Refused.code(), "refused");
        assert_eq!(OpenFailure::TimedOut.code(), "timed_out");
        assert_eq!(OpenFailure::Writable.code(), "failed");
        assert_eq!(OpenFailure::NoDescriptor(String::new()).code(), "failed");
    }
}
