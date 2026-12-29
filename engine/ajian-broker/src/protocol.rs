//! What the app and the broker tell each other.

use std::fmt;

/// The first word of the command line: the only thing the broker can do.
const VERB: &str = "open-read-only";

/// The process that asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller {
    /// Its number. Windows gives it to another process later.
    pub pid: u32,
    /// When it started, in the system's units of 100 ns.
    pub started: u64,
}

/// One drive to open for one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// The number in `\\.\PhysicalDriveN`.
    pub disk: u32,
    /// Who gets the handle.
    pub caller: Caller,
}

/// A decimal number and nothing else: no sign, no space, no other digits.
fn number<T: std::str::FromStr>(text: &str, most_digits: usize) -> Option<T> {
    let plain = !text.is_empty()
        && text.len() <= most_digits
        && text.bytes().all(|byte| byte.is_ascii_digit());
    if plain { text.parse().ok() } else { None }
}

impl Request {
    /// The command line, without the program. Digits and one fixed word, so
    /// nothing in it needs quotes.
    #[must_use]
    pub fn to_arguments(&self) -> String {
        let Caller { pid, started } = self.caller;
        format!("{VERB} {} {pid} {started}", self.disk)
    }

    /// Reads the words of a command line; `None` for anything that
    /// [`Self::to_arguments`] would not write.
    #[must_use]
    pub fn parse(words: &[&str]) -> Option<Self> {
        let [VERB, disk, pid, started] = words else {
            return None;
        };
        let request = Self {
            disk: number(disk, crate::disk::MAX_DIGITS)?,
            caller: Caller {
                pid: number(pid, 10)?,
                started: number(started, 20)?,
            },
        };
        // Neither the idle process nor an unknown time is anybody.
        let anybody = request.caller.pid != 0 && request.caller.started != 0;
        anybody.then_some(request)
    }
}

/// Why the broker gave no handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The command line is not a request.
    BadRequest,
    /// The process that is to get the handle is not the app, or not the one
    /// that asked.
    NotTheApp,
    /// There is no such drive, or something else is under its name.
    NoSuchDisk,
    /// The drive is not an external one.
    NotExternal,
    /// Windows did not let the broker open the drive.
    NotOpened,
    /// The handle could not be put into the app's process.
    NotHandedOver,
}

impl Refusal {
    const ALL: [Self; 6] = [
        Self::BadRequest,
        Self::NotTheApp,
        Self::NoSuchDisk,
        Self::NotExternal,
        Self::NotOpened,
        Self::NotHandedOver,
    ];

    /// The broker's exit code. Always odd, which no handle is, and none of
    /// the codes a program that failed on its own ends with (1, 101).
    #[must_use]
    pub const fn exit_code(self) -> u32 {
        match self {
            Self::BadRequest => 41,
            Self::NotTheApp => 43,
            Self::NoSuchDisk => 45,
            Self::NotExternal => 47,
            Self::NotOpened => 49,
            Self::NotHandedOver => 51,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BadRequest => "the helper did not understand the request",
            Self::NotTheApp => "the helper only opens drives for the app next to it",
            Self::NoSuchDisk => "the drive is not there any more",
            Self::NotExternal => "the helper only opens external drives",
            Self::NotOpened => "Windows did not open the drive for reading",
            Self::NotHandedOver => "the open drive could not be handed to the app",
        })
    }
}

/// How the broker ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The value of the handle in the app's process.
    Handle(u32),
    /// It refused.
    Refused(Refusal),
    /// It ended some other way, with this exit code.
    Broken(u32),
}

/// The exit code for the handle `value`, when it can be told from every
/// other way to end: a multiple of four, as Windows makes them, and not in
/// the upper half, where the codes of crashes are.
#[must_use]
pub fn exit_code_of_handle(value: usize) -> Option<u32> {
    let value = u32::try_from(value).ok()?;
    matches!(Outcome::from_exit_code(value), Outcome::Handle(_)).then_some(value)
}

impl Outcome {
    /// What the exit code `code` means.
    #[must_use]
    pub fn from_exit_code(code: u32) -> Self {
        if let Some(refusal) = Refusal::ALL.iter().find(|r| r.exit_code() == code) {
            return Self::Refused(*refusal);
        }
        if code != 0 && code.is_multiple_of(4) && code <= i32::MAX.unsigned_abs() {
            return Self::Handle(code);
        }
        Self::Broken(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Option<Request> {
        Request::parse(&line.split(' ').collect::<Vec<_>>())
    }

    #[test]
    fn a_request_survives_the_command_line() {
        for (disk, pid, started) in [(0, 4, 1), (12, u32::MAX, u64::MAX)] {
            let request = Request {
                disk,
                caller: Caller { pid, started },
            };
            assert_eq!(parse(&request.to_arguments()), Some(request));
        }
    }

    #[test]
    fn anything_else_on_the_command_line_is_refused() {
        for bad in [
            "",
            "open-read-only",
            "open-read-only 1 2",
            "open-read-only 1 2 3 4",
            "open 1 2 3",
            "open-read-only +1 2 3",
            "open-read-only -1 2 3",
            "open-read-only 0x1 2 3",
            "open-read-only 1 0 3",
            "open-read-only 1 2 0",
            "open-read-only 12345 2 3",
            "open-read-only 1 4294967296 3",
            "open-read-only 1 2 18446744073709551616",
            r"open-read-only \\.\PhysicalDrive1 2 3",
            r"open-read-only 1\Partition1 2 3",
            "open-read-only C: 2 3",
            "open-read-only \u{0661} 2 3",
            "open-read-only  2 3",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_handle_a_refusal_and_a_crash_are_told_apart() {
        for refusal in Refusal::ALL {
            let code = refusal.exit_code();
            assert_eq!(Outcome::from_exit_code(code), Outcome::Refused(refusal));
            assert_eq!(exit_code_of_handle(code as usize), None);
        }
        assert_eq!(exit_code_of_handle(0x1A4), Some(0x1A4));
        assert_eq!(Outcome::from_exit_code(0x1A4), Outcome::Handle(0x1A4));
        // Ended without a word, a failed start, a panic, still running, and
        // crashes: access violation, heap corruption, stack overflow.
        for code in [0, 1, 101, 259, 0xC000_0005, 0xC000_0374, 0xC000_00FD] {
            assert_eq!(Outcome::from_exit_code(code), Outcome::Broken(code));
            assert_eq!(exit_code_of_handle(code as usize), None);
        }
        assert_eq!(exit_code_of_handle(usize::MAX), None);
    }
}
