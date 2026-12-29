//! The real calls, on a real Windows. Nothing here can write: every handle
//! is opened for reading only, and the drive is only read.
//!
//! What needs administrator rights says so and passes when it has none.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

use std::fs::{self, File, OpenOptions};
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use ajian_broker::disk::{Query, geometry, path_of};
use ajian_broker::{APP, BROKER, Caller, Outcome, Refusal, Request, windows};

/// The first drive that is there.
fn any_disk() -> Option<u32> {
    (0..16).find(|disk| windows::open_to_ask(path_of(*disk)).is_ok())
}

/// A drive open for reading, or `None` with the reason said.
fn any_open_disk() -> Option<(u32, File)> {
    let Some(disk) = any_disk() else {
        println!("skipped: no drive on this computer");
        return None;
    };
    match windows::open_to_read(disk) {
        Ok(file) => Some((disk, file)),
        Err(error) => {
            println!("skipped: needs administrator rights: {error}");
            None
        }
    }
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ajian-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_drive_answers_every_question_without_any_rights() {
    let Some(disk) = any_disk() else {
        println!("skipped: no drive on this computer");
        return;
    };
    let file = windows::open_to_ask(path_of(disk)).unwrap();
    assert_eq!(windows::number_of(&file).unwrap(), disk);
    let answer = windows::ask(&file, Query::Geometry).unwrap();
    let (sector, size) = geometry(&answer).unwrap();
    assert!(sector.is_power_of_two() && size > u64::from(sector));
    println!("{disk}: {:?}", windows::describe(&file).unwrap());
    // Asking is all it can do.
    assert!(file.seek_read(&mut [0u8; 512], 0).is_err());
}

#[test]
fn a_file_is_no_drive() {
    let file = File::open(std::env::current_exe().unwrap()).unwrap();
    assert!(windows::number_of(&file).is_err());
}

#[test]
fn a_handle_that_can_do_more_than_read_is_told_apart() {
    let folder = Folder::new("rights");
    let path = folder.0.join("file");
    fs::write(&path, b"x").unwrap();
    assert!(windows::is_read_only(&File::open(&path).unwrap()).unwrap());
    let mut options = OpenOptions::new();
    let writable = options.read(true).write(true).open(&path).unwrap();
    assert!(!windows::is_read_only(&writable).unwrap());
    let appends = OpenOptions::new()
        .read(true)
        .append(true)
        .open(&path)
        .unwrap();
    assert!(!windows::is_read_only(&appends).unwrap());
}

#[test]
fn a_drive_is_open_for_reading_only_and_reads_whole_sectors() {
    let Some((disk, file)) = any_open_disk() else {
        return;
    };
    assert!(windows::is_read_only(&file).unwrap());
    assert_eq!(windows::number_of(&file).unwrap(), disk);
    let (sector, _) = geometry(&windows::ask(&file, Query::Geometry).unwrap()).unwrap();
    let sector = usize::try_from(sector).unwrap();
    let mut buffer = vec![0u8; sector * 2];
    let shift = buffer.as_ptr().align_offset(sector);
    let read = file.seek_read(&mut buffer[shift..shift + sector], 0);
    assert_eq!(read.unwrap(), sector);
}

#[test]
fn only_the_app_that_asked_is_served() {
    let me = windows::this_process().unwrap();
    let image = windows::this_image().unwrap();
    let refused = |caller, app: &Path| {
        let request = Request { disk: 0, caller };
        assert_eq!(
            windows::hand_over(&request, app),
            Err(Refusal::NotTheApp),
            "{caller:?} {}",
            app.display()
        );
    };
    // Another program, and this one under the name of the app.
    refused(me, &image.with_file_name(APP));
    // A process that got the same number at another time.
    let later = Caller {
        started: me.started + 1,
        ..me
    };
    refused(later, &image);
    // Numbers that are nobody, or the system.
    refused(Caller { pid: 4, ..me }, &image);
    refused(
        Caller {
            pid: u32::MAX - 3,
            ..me
        },
        &image,
    );
}

/// The right caller, but the computer's own drive, or none at all.
#[test]
fn only_an_external_drive_is_opened() {
    let me = windows::this_process().unwrap();
    let image = windows::this_image().unwrap();
    let ask = |disk| windows::hand_over(&Request { disk, caller: me }, &image);
    assert_eq!(ask(9999), Err(Refusal::NoSuchDisk));
    for disk in 0..16 {
        let Ok(file) = windows::open_to_ask(path_of(disk)) else {
            continue;
        };
        if !windows::describe(&file).unwrap().is_external() {
            assert_eq!(ask(disk), Err(Refusal::NotExternal), "{disk}");
        }
    }
}

/// A handle that is not the drive asked for is neither taken nor closed.
#[test]
fn a_handle_of_something_else_is_left_alone() {
    use std::os::windows::io::AsRawHandle;

    let file = File::open(std::env::current_exe().unwrap()).unwrap();
    let value = u32::try_from(file.as_raw_handle().addr()).unwrap();
    assert!(windows::adopt(value, 0).is_err());
    assert_eq!(file.seek_read(&mut [0u8; 2], 0).unwrap(), 2);
    // No handle at all.
    assert!(windows::adopt(0x7FFF_FFF0, 0).is_err());
}

/// What only the program itself can show: its command line and exit codes.
/// Started directly, without the question: it has no more rights than this.
#[test]
fn the_broker_says_why_it_refuses() {
    let broker = env!("CARGO_BIN_EXE_ajian-broker");
    assert_eq!(Path::new(broker).file_name().unwrap(), BROKER);
    let run = |arguments: &str| {
        let status = Command::new(broker)
            .args(arguments.split(' '))
            .status()
            .unwrap();
        Outcome::from_exit_code(status.code().unwrap().cast_unsigned())
    };
    let bad = Outcome::Refused(Refusal::BadRequest);
    assert_eq!(run(r"open-read-only \\.\PhysicalDrive0 1 1"), bad);
    assert_eq!(run("--help"), bad);
    // This test is not `ajian.exe` next to it.
    let request = Request {
        disk: 0,
        caller: windows::this_process().unwrap(),
    };
    assert_eq!(
        run(&request.to_arguments()),
        Outcome::Refused(Refusal::NotTheApp)
    );
}
