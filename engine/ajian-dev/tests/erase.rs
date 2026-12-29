//! The `erase` command, on files the test made in a fresh temporary folder.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A new folder of its own for one test, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let random = RandomState::new().hash_one(0);
        let path = std::env::temp_dir().join(format!("ajian-dev-{random:016x}"));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, name).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn erase(confirm: Option<&str>, path: &Path) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ajian-dev"));
    command.arg("erase");
    if let Some(phrase) = confirm {
        command.args(["--confirm", phrase]);
    }
    command.arg(path).output().unwrap()
}

/// The phrase that the plan shows.
fn phrase(plan: &Output) -> String {
    let text = String::from_utf8_lossy(&plan.stderr);
    let (_, after) = text.split_once("--confirm \"").expect("no phrase");
    after.split('"').next().unwrap().to_owned()
}

#[test]
fn shows_first_and_erases_with_the_phrase() {
    let dir = TempDir::new();
    let file = dir.file("d/a.txt");
    let folder = dir.0.join("d");
    let plan = erase(None, &folder);
    assert!(plan.status.success(), "{plan:?}");
    assert!(file.exists());
    assert!(!erase(Some("LEBUR 2"), &folder).status.success());
    assert!(!erase(Some("--confirm"), &folder).status.success());
    assert!(file.exists());
    assert!(erase(Some(&phrase(&plan)), &folder).status.success());
    assert!(!folder.exists());
}

#[test]
fn a_phrase_for_an_older_plan_erases_nothing() {
    let dir = TempDir::new();
    let file = dir.file("a.txt");
    let old = phrase(&erase(None, &file));
    // Until the clock of the filesystem has moved on.
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::remove_file(&file).unwrap();
    fs::write(&file, "b.txt").unwrap();
    assert!(!erase(Some(&old), &file).status.success());
    assert_eq!(fs::read(&file).unwrap(), b"b.txt");
}

#[test]
fn fails_when_something_is_left() {
    let dir = TempDir::new();
    let shared = dir.file("d/shared.txt");
    dir.file("d/a.txt");
    fs::hard_link(&shared, dir.0.join("other.txt")).unwrap();
    let folder = dir.0.join("d");
    let plan = erase(None, &folder);
    assert!(!plan.status.success());
    let done = erase(Some(&phrase(&plan)), &folder);
    assert!(!done.status.success());
    // The file that was left alone, and its folder.
    let text = String::from_utf8_lossy(&done.stderr).into_owned();
    assert!(text.contains("2 items are left alone"), "{text}");
    assert!(shared.exists() && !folder.join("a.txt").exists());
}

#[cfg(unix)]
#[test]
fn names_cannot_play_tricks_on_the_terminal() {
    let dir = TempDir::new();
    let file = dir.file("a\u{1b}[2K\u{202E}txt.exe\n");
    let plan = erase(None, &file);
    let text = String::from_utf8(plan.stdout).unwrap();
    assert!(text.contains(r"a\u{1b}[2K\u{202e}txt.exe\u{a}"), "{text}");
    assert_eq!(text.lines().count(), 1);
}
