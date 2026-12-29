//! Opening a drive on Windows, after the system's own question.
//!
//! The app starts `ajian-broker.exe` next to it with the verb `runas`, and
//! Windows asks the user whether it may run as administrator. The broker
//! puts a read-only handle to the one drive into this process and says its
//! value with its exit code; see that crate for why it is made so. This
//! process takes the handle only after the system has confirmed that it is
//! the drive that was asked for, and that it can only read.
//!
//! The question cannot be taken back once it is up. When the user gives up
//! in the app, a thread goes on waiting for it, and lets go of a drive that
//! is still handed over. No second question is asked meanwhile.

use ajian_broker::{Outcome, Refusal};

use crate::device::OpenError;

/// Why the broker did not start, for the Windows error `code`.
fn not_started(code: u32) -> OpenError {
    /// ERROR_ACCESS_DENIED, ERROR_ELEVATION_REQUIRED and
    /// ERROR_ACCESS_DISABLED_BY_POLICY.
    const REFUSED: [u32; 3] = [5, 740, 1260];
    const ERROR_CANCELLED: u32 = 1223;

    if code == ERROR_CANCELLED {
        OpenError {
            code: "cancelled",
            message: "the administrator prompt was cancelled".to_owned(),
        }
    } else if REFUSED.contains(&code) {
        OpenError {
            code: "refused",
            message: format!("the system did not allow reading the drive: error {code}"),
        }
    } else {
        format!("the helper could not be started: error {code}").into()
    }
}

/// The answer while an earlier question is still on the screen: it belongs
/// to a scan that was given up, and only the user can close it.
fn still_asking() -> OpenError {
    OpenError {
        code: "asking",
        message: "an earlier administrator prompt is still open".to_owned(),
    }
}

/// The value of the handle in this process, or why the broker gave none.
fn handed_over(exit_code: u32) -> Result<u32, OpenError> {
    match Outcome::from_exit_code(exit_code) {
        Outcome::Handle(value) => Ok(value),
        Outcome::Refused(Refusal::NoSuchDisk) => Err(OpenError::replaced()),
        Outcome::Refused(why) => Err(why.to_string().into()),
        Outcome::Broken(code) => {
            Err(format!("the helper ended unexpectedly: exit code {code:#x}").into())
        }
    }
}

#[cfg(windows)]
pub(crate) use call::open_with_prompt;

#[cfg(windows)]
#[allow(unsafe_code)]
mod call {
    //! The `unsafe` here starts one program and waits for it. The texts it
    //! gets live until it has started, and its handle is closed once.

    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::thread;
    use std::time::{Duration, Instant};

    use ajian_broker::{BROKER, Request, windows};
    use windows_sys::Win32::Foundation::{HWND, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, INFINITE, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
        SHELLEXECUTEINFOW_0, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, SW_HIDE,
    };

    use super::{handed_over, not_started, still_asking};
    use crate::device::OpenError;

    /// How long the question may stay unanswered.
    const PROMPT_LIMIT: Duration = Duration::from_secs(5 * 60);

    /// How often the wait looks whether it should end.
    const WAIT_STEP: Duration = Duration::from_millis(100);

    /// Whether a question is up, or its answer still on the way.
    static ASKING: AtomicBool = AtomicBool::new(false);

    /// Says that a question is up, as long as it exists.
    struct Asking;

    impl Asking {
        fn new() -> Option<Self> {
            (!ASKING.swap(true, Ordering::AcqRel)).then_some(Self)
        }
    }

    impl Drop for Asking {
        fn drop(&mut self) {
            ASKING.store(false, Ordering::Release);
        }
    }

    /// Opens the drive with the number `disk` read-only through the broker.
    /// Blocks until the user has answered the system's question, `cancelled`
    /// says to give up, or [`PROMPT_LIMIT`] has passed.
    pub(crate) fn open_with_prompt(
        disk: u32,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<File, OpenError> {
        let asking = Asking::new().ok_or_else(still_asking)?;
        let (say, hear) = mpsc::channel();
        thread::Builder::new()
            .name("ajian-uac".to_owned())
            .spawn(move || {
                let answer = ask(disk);
                drop(asking);
                // When nobody waits any more the drive is closed here.
                let _ = say.send(answer);
            })
            .map_err(crate::text)?;
        let started = Instant::now();
        loop {
            match hear.recv_timeout(WAIT_STEP) {
                Ok(answer) => return answer,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("asking for permission failed".to_owned().into());
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            if cancelled() {
                return Err(OpenError {
                    code: "cancelled",
                    message: "the scan was cancelled".to_owned(),
                });
            }
            if started.elapsed() >= PROMPT_LIMIT {
                return Err(OpenError {
                    code: "timed_out",
                    message: "the administrator prompt was not answered in time".to_owned(),
                });
            }
        }
    }

    fn ask(disk: u32) -> Result<File, OpenError> {
        let helper = std::env::current_exe()
            .map_err(crate::text)?
            .with_file_name(BROKER);
        if !helper.is_file() {
            return Err(format!("{} is missing", helper.display()).into());
        }
        let caller = windows::this_process().map_err(crate::text)?;
        let process = start(&helper, &Request { disk, caller }.to_arguments())?;
        let code = wait(&process).map_err(crate::text)?;
        let value = handed_over(code)?;
        windows::adopt(value, disk).map_err(|error| crate::text(error).into())
    }

    fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain([0]).collect()
    }

    /// The app's window, for the question to show in front of it. `None`
    /// when another program is in front.
    fn own_window() -> Option<HWND> {
        // SAFETY: no arguments; the answer may be null.
        let window = unsafe { GetForegroundWindow() };
        let mut owner = 0u32;
        // SAFETY: a window that has gone meanwhile only makes this fail, and
        // `owner` is live.
        unsafe { GetWindowThreadProcessId(window, &raw mut owner) };
        (owner == std::process::id()).then_some(window)
    }

    /// Starts `program` as administrator. Returns once the user has
    /// answered.
    fn start(program: &Path, arguments: &str) -> Result<OwnedHandle, OpenError> {
        let (verb, file, parameters) = (wide("runas"), wide(program), wide(arguments));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: u32::try_from(size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
            // Keep its handle, be done before returning, and leave the
            // messages to the app.
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            hwnd: own_window().unwrap_or(ptr::null_mut()),
            lpVerb: verb.as_ptr(),
            lpFile: file.as_ptr(),
            lpParameters: parameters.as_ptr(),
            lpDirectory: ptr::null(),
            nShow: SW_HIDE,
            hInstApp: ptr::null_mut(),
            lpIDList: ptr::null_mut(),
            lpClass: ptr::null(),
            hkeyClass: ptr::null_mut(),
            dwHotKey: 0,
            Anonymous: SHELLEXECUTEINFOW_0 {
                hIcon: ptr::null_mut(),
            },
            hProcess: ptr::null_mut(),
        };
        let mode = COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE;
        // SAFETY: this thread was made for this and uses COM nowhere else.
        let com = unsafe { CoInitializeEx(ptr::null(), mode.cast_unsigned()) };
        // SAFETY: a live structure with its size; every text in it ends with
        // a zero and lives until the end of this function.
        let started = unsafe { ShellExecuteExW(&raw mut info) };
        let error = io::Error::last_os_error();
        if com >= 0 {
            // SAFETY: the start above succeeded, on this thread.
            unsafe { CoUninitialize() };
        }
        if started == 0 {
            let code = error.raw_os_error().unwrap_or(0).cast_unsigned();
            return Err(not_started(code));
        }
        if info.hProcess.is_null() {
            return Err("the helper started without a trace".to_owned().into());
        }
        // SAFETY: with this mask the handle belongs to the caller.
        Ok(unsafe { OwnedHandle::from_raw_handle(info.hProcess) })
    }

    /// Waits until `process` has ended and returns its exit code.
    fn wait(process: &OwnedHandle) -> io::Result<u32> {
        let handle = process.as_raw_handle();
        // SAFETY: the handle is open for the length of the call.
        if unsafe { WaitForSingleObject(handle, INFINITE) } != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        let mut code = 0u32;
        // SAFETY: as above, and `code` is live.
        if unsafe { GetExitCodeProcess(handle, &raw mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_way_the_question_ends_has_its_own_answer() {
        assert_eq!(not_started(1223).code, "cancelled");
        for code in [5, 740, 1260] {
            assert_eq!(not_started(code).code, "refused");
        }
        // The file is missing, or no error was given.
        for code in [0, 2] {
            assert_eq!(not_started(code).code, "failed");
        }
        assert_eq!(still_asking().code, "asking");
        assert_eq!(handed_over(0x2F8).ok(), Some(0x2F8));
        let refused = |why: Refusal| handed_over(why.exit_code()).unwrap_err();
        assert_eq!(refused(Refusal::NoSuchDisk).code, "replaced");
        assert_eq!(refused(Refusal::NotTheApp).code, "failed");
        for crash in [0, 1, 101, 0xC000_0005] {
            assert_eq!(handed_over(crash).unwrap_err().code, "failed");
        }
    }
}
