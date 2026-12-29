//! Planning and erasing real files, all of them made by the test in a fresh
//! temporary folder. Refusals of real system paths are tested through
//! `plan`, which touches nothing.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::fs::{self, File};
use std::hash::{BuildHasher, RandomState};
use std::io::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use ajian_erase::{Obstacle, Options, Outcome, Plan, Remains, Report, WrongPhrase, erase, plan};

/// A folder of its own for one test, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        // Random, and `create_dir` fails when it exists: ours and new.
        let random = RandomState::new().hash_one(name);
        let path = std::env::temp_dir().join(format!("ajian-erase-{name}-{random:016x}"));
        fs::create_dir(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }

    fn file(&self, path: &str, contents: &[u8]) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn plan_of(paths: &[&Path]) -> Plan {
    plan(paths, &Options::default()).unwrap()
}

fn run(plan: &Plan) -> Report {
    erase(plan, &plan.phrase(), &mut |_| ControlFlow::Continue(())).unwrap()
}

fn outcome<'a>(report: &'a Report, path: &Path) -> &'a Outcome {
    let item = report.items.iter().find(|item| *item.path == *path);
    &item.expect("not in the report").outcome
}

fn why_kept(report: &Report, path: &Path) -> Obstacle {
    match outcome(report, path) {
        Outcome::Kept {
            why,
            contents_lost: false,
            left_as: None,
        } => why.clone(),
        other => panic!("{}: {other:?}", path.display()),
    }
}

fn overwritten(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Overwritten | Outcome::MayRemain(_))
}

#[test]
fn a_plan_lists_and_touches_nothing_and_an_erase_removes_exactly_that() {
    let dir = TempDir::new("basic");
    let big = dir.file("chosen/sub/big.bin", &vec![7; 3 << 20]);
    let small = dir.file("chosen/small.txt", b"secret");
    let empty = dir.file("chosen/empty.txt", b"");
    let beside = dir.file("beside.txt", b"keep me");
    let chosen = dir.0.join("chosen");

    let plan = plan_of(&[&chosen]);
    assert_eq!(plan.items().count(), 5);
    assert_eq!(plan.total_bytes(), (3 << 20) + 6);
    assert_eq!(plan.skipped(), []);
    assert!(plan.phrase().starts_with("LEBUR 5 "));
    assert_eq!(fs::read(&small).unwrap(), b"secret");
    assert_eq!(fs::read(&big).unwrap(), vec![7; 3 << 20]);

    let report = run(&plan);
    assert_eq!(report.items.len(), 5);
    for file in [&big, &small, &empty] {
        assert!(overwritten(outcome(&report, file)), "{report:?}");
    }
    assert_eq!(*outcome(&report, &chosen), Outcome::FolderRemoved);
    assert_eq!(fs::read(&beside).unwrap(), b"keep me");
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
}

#[test]
fn the_wrong_phrase_touches_nothing() {
    let dir = TempDir::new("phrase");
    let file = dir.file("a.txt", b"still here");
    let plan = plan_of(&[&file]);
    let phrase = plan.phrase();
    let typed = ["", "LEBUR", "LEBUR 1", &phrase.to_lowercase(), &phrase[1..]];
    for typed in typed {
        let result = erase(&plan, typed, &mut |_| ControlFlow::Continue(()));
        assert_eq!(result, Err(WrongPhrase));
    }
    assert_eq!(fs::read(&file).unwrap(), b"still here");
}

#[test]
fn a_path_inside_a_chosen_folder_is_listed_once() {
    let dir = TempDir::new("twice");
    let file = dir.file("a/b.txt", b"x");
    let folder = dir.0.join("a");
    let dotted = dir.0.join("a/../a");
    let plan = plan_of(&[&file, &folder, &folder, &dotted]);
    assert_eq!(plan.items().count(), 2);
    assert_eq!(plan.skipped(), []);
}

#[test]
fn a_missing_path_is_listed_as_missing() {
    let dir = TempDir::new("missing");
    let plan = plan_of(&[&dir.0.join("nothing"), &dir.0.join("no/thing")]);
    assert_eq!(plan.items().count(), 0);
    assert!(plan.skipped().iter().all(|s| s.why == Obstacle::Missing));
    assert_eq!(plan.skipped().len(), 2);
}

/// Plans only. Never erase in this test.
#[test]
fn roots_home_and_system_folders_are_refused() {
    let refusal = |path: &Path| {
        let plan = plan_of(&[path]);
        assert_eq!(plan.items().count(), 0, "{} was planned", path.display());
        plan.skipped()[0].why.clone()
    };
    let home = std::env::home_dir().unwrap();
    let root = home.ancestors().last().unwrap();
    assert_eq!(refusal(root), Obstacle::FilesystemRoot);
    assert!(matches!(
        refusal(&home),
        Obstacle::HomeFolder | Obstacle::SystemFolder
    ));
    let system: &[&str] = if cfg!(windows) {
        &[
            r"C:\Windows",
            r"C:\Windows\System32",
            r"C:\Users",
            r"C:\Program Files",
        ]
    } else if cfg!(target_os = "macos") {
        &[
            "/System",
            "/Applications",
            "/Library",
            "/Users",
            "/usr/bin",
            "/bin/ls",
            "/etc/hosts",
            "/tmp",
            "/dev/null",
        ]
    } else {
        &[
            "/usr",
            "/usr/bin/env",
            "/etc/passwd",
            "/home",
            "/proc/self",
            "/dev/null",
        ]
    };
    for path in system {
        let why = refusal(Path::new(path));
        assert!(
            // `/tmp` is a link on a Mac.
            matches!(why, Obstacle::SystemFolder | Obstacle::ChosenLink),
            "{path}: {why:?}"
        );
    }
}

/// The way round over the data volume leads to the same folders.
#[cfg(target_os = "macos")]
#[test]
fn the_data_volume_is_no_way_around() {
    let data = Path::new("/System/Volumes/Data");
    let home = std::env::home_dir().unwrap();
    for (path, why) in [
        (home.as_path(), Obstacle::HomeFolder),
        (Path::new("/Applications"), Obstacle::SystemFolder),
        (Path::new("/Users"), Obstacle::SystemFolder),
    ] {
        let plan = plan_of(&[&data.join(path.strip_prefix("/").unwrap())]);
        assert_eq!(plan.items().count(), 0);
        assert_eq!(plan.skipped()[0].why, why, "{}", path.display());
    }
    // Mounted here, so another volume than its parent folder.
    assert_eq!(plan_of(&[data]).items().count(), 0);
}

#[test]
fn a_file_that_changed_since_the_plan_is_left_alone() {
    let dir = TempDir::new("changed");
    let grown = dir.file("d/grown.txt", b"one");
    let replaced = dir.file("d/replaced.txt", b"one");
    let same = dir.file("d/same.txt", b"one");
    let folder = dir.0.join("d");
    let plan = plan_of(&[&folder]);

    File::options()
        .append(true)
        .open(&grown)
        .unwrap()
        .write_all(b" two")
        .unwrap();
    // Same name, size and date, but another file.
    let date = fs::metadata(&replaced).unwrap().modified().unwrap();
    fs::rename(&replaced, dir.0.join("moved.txt")).unwrap();
    fs::write(&replaced, b"new").unwrap();
    File::options()
        .write(true)
        .open(&replaced)
        .unwrap()
        .set_modified(date)
        .unwrap();
    let late = dir.file("d/late.txt", b"after the plan");

    let report = run(&plan);
    assert_eq!(why_kept(&report, &grown), Obstacle::Changed);
    assert_eq!(why_kept(&report, &replaced), Obstacle::Changed);
    assert!(overwritten(outcome(&report, &same)));
    assert_eq!(why_kept(&report, &folder), Obstacle::FolderNotEmpty);
    assert_eq!(fs::read(&grown).unwrap(), b"one two");
    assert_eq!(fs::read(&replaced).unwrap(), b"new");
    assert_eq!(fs::read(&late).unwrap(), b"after the plan");
    assert_eq!(fs::read(dir.0.join("moved.txt")).unwrap(), b"one");
}

/// Waits until the clock of any filesystem used here has moved on.
fn a_moment() {
    std::thread::sleep(std::time::Duration::from_millis(20));
}

fn set_modified(path: &Path, date: std::time::SystemTime) {
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(date).unwrap();
}

/// The new file can even get the number of the old one.
#[test]
fn a_new_file_with_the_same_name_size_and_date_is_not_the_same() {
    let dir = TempDir::new("new");
    let file = dir.file("a.txt", b"one");
    let plan = plan_of(&[&file]);
    let date = fs::metadata(&file).unwrap().modified().unwrap();
    a_moment();
    fs::remove_file(&file).unwrap();
    fs::write(&file, b"two").unwrap();
    set_modified(&file, date);
    assert_eq!(why_kept(&run(&plan), &file), Obstacle::Changed);
    assert_eq!(fs::read(&file).unwrap(), b"two");
}

#[test]
fn a_file_written_over_with_its_old_date_has_changed() {
    let dir = TempDir::new("over");
    let file = dir.file("a.txt", b"one");
    let plan = plan_of(&[&file]);
    let date = fs::metadata(&file).unwrap().modified().unwrap();
    a_moment();
    fs::write(&file, b"two").unwrap();
    set_modified(&file, date);
    assert_eq!(why_kept(&run(&plan), &file), Obstacle::Changed);
    assert_eq!(fs::read(&file).unwrap(), b"two");
}

#[test]
fn a_file_that_vanished_does_not_stop_the_rest() {
    let dir = TempDir::new("vanished");
    let gone = dir.file("d/a.txt", b"a");
    let other = dir.file("d/b.txt", b"b");
    let plan = plan_of(&[&dir.0.join("d")]);
    fs::remove_file(&gone).unwrap();
    let report = run(&plan);
    assert_eq!(why_kept(&report, &gone), Obstacle::Missing);
    assert!(overwritten(outcome(&report, &other)));
}

#[test]
fn the_phrase_belongs_to_one_plan() {
    let dir = TempDir::new("which");
    let one = dir.file("one.txt", b"same size");
    let two = dir.file("two.txt", b"same size");
    let phrase = plan_of(&[&one]).phrase();
    assert_eq!(phrase, plan_of(&[&one]).phrase());
    assert_ne!(phrase, plan_of(&[&two]).phrase());
    // The same name with other contents is another plan too.
    a_moment();
    fs::remove_file(&one).unwrap();
    fs::write(&one, b"other siz").unwrap();
    let later = plan_of(&[&one]);
    assert_ne!(phrase, later.phrase());
    let result = erase(&later, &phrase, &mut |_| ControlFlow::Continue(()));
    assert_eq!(result, Err(WrongPhrase));
    assert_eq!(fs::read(&one).unwrap(), b"other siz");
}

#[test]
fn a_file_with_other_names_is_left_alone() {
    let dir = TempDir::new("hardlink");
    let one = dir.file("d/one.txt", b"shared");
    let two = dir.0.join("d/two.txt");
    let outside = dir.0.join("outside.txt");
    fs::hard_link(&one, &two).unwrap();
    fs::hard_link(&one, &outside).unwrap();

    let direct = plan_of(&[&outside]);
    assert_eq!(direct.items().count(), 0);
    let plan = plan_of(&[&dir.0.join("d")]);
    let why: Vec<_> = plan.skipped().iter().map(|s| &s.why).collect();
    assert_eq!(why, [&Obstacle::HardLinked { names: 3 }; 2]);
    let report = run(&plan);
    assert_eq!(
        why_kept(&report, &dir.0.join("d")),
        Obstacle::FolderNotEmpty
    );
    for name in [&one, &two, &outside] {
        assert_eq!(fs::read(name).unwrap(), b"shared");
    }
}

#[test]
fn a_hard_link_made_after_the_plan_protects_the_file() {
    let dir = TempDir::new("latelink");
    let file = dir.file("a.txt", b"shared");
    let plan = plan_of(&[&file]);
    fs::hard_link(&file, dir.0.join("b.txt")).unwrap();
    assert_eq!(why_kept(&run(&plan), &file), Obstacle::Changed);
    assert_eq!(fs::read(&file).unwrap(), b"shared");
}

#[test]
fn a_read_only_file_is_reported_and_left_alone() {
    let dir = TempDir::new("readonly");
    let file = dir.file("d/ro.txt", b"fixed");
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions.clone()).unwrap();
    let plan = plan_of(&[&dir.0.join("d")]);
    assert_eq!(plan.skipped()[0].why, Obstacle::ReadOnly);
    let report = run(&plan);
    assert_eq!(fs::read(&file).unwrap(), b"fixed");
    assert_eq!(
        why_kept(&report, &dir.0.join("d")),
        Obstacle::FolderNotEmpty
    );
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&file, permissions).unwrap();
}

#[test]
fn stopping_keeps_the_rest() {
    let dir = TempDir::new("stop");
    let first = dir.file("d/a.bin", &[1; 100]);
    let second = dir.file("d/b.bin", &vec![2; 5 << 20]);
    let third = dir.file("d/c.bin", &[3; 100]);
    let plan = plan_of(&[&dir.0.join("d")]);
    let report = erase(&plan, &plan.phrase(), &mut |progress| {
        if progress.bytes_done > 2 << 20 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .unwrap();
    assert!(overwritten(outcome(&report, &first)));
    // Stopped halfway: the file is there, and the report says it is ruined.
    assert_eq!(
        *outcome(&report, &second),
        Outcome::Kept {
            why: Obstacle::Stopped,
            contents_lost: true,
            left_as: None,
        }
    );
    assert!(second.exists());
    assert_eq!(why_kept(&report, &third), Obstacle::Stopped);
    assert_eq!(fs::read(&third).unwrap(), [3; 100]);
}

#[test]
fn sync_folders_and_the_storage_are_warned_about() {
    let dir = TempDir::new("warn");
    let file = dir.file("Dropbox/a.txt", b"x");
    let plan = plan_of(&[&file]);
    let warned: Vec<_> = plan.warnings().map(|w| (w.remains, w.files)).collect();
    assert!(warned.contains(&(Remains::SyncedFolder, 1)), "{warned:?}");
    let report = run(&plan);
    let Outcome::MayRemain(remains) = outcome(&report, &file) else {
        panic!("{report:?}");
    };
    for (doubt, _) in warned {
        assert!(remains.contains(&doubt), "{doubt:?} missing: {remains:?}");
    }
}

/// Opening such a file for writing unpacks it and changes its dates.
#[cfg(target_os = "macos")]
#[test]
fn a_compressed_file_is_only_deleted() {
    use std::os::macos::fs::MetadataExt;
    let dir = TempDir::new("compressed");
    let plain = dir.file("plain.txt", &b"the same again ".repeat(10_000));
    let packed = dir.0.join("packed.txt");
    let made = std::process::Command::new("/usr/bin/ditto")
        .args(["--noclone", "--hfsCompression"])
        .args([&plain, &packed])
        .status();
    assert!(made.unwrap().success());
    // UF_COMPRESSED
    assert_ne!(fs::metadata(&packed).unwrap().st_flags() & 0x20, 0);
    let plan = plan_of(&[&packed]);
    let report = run(&plan);
    let Outcome::DeletedOnly(remains) = outcome(&report, &packed) else {
        panic!("{report:?}");
    };
    assert!(remains.contains(&Remains::Compressed));
    assert!(!packed.exists());
}

/// Plans only. Never erase in this test.
#[cfg(windows)]
#[test]
fn a_share_of_this_computer_is_no_way_around() {
    let dir = TempDir::new("share");
    let file = dir.file("d/a.txt", b"x");
    let over_share = |path: &Path| {
        let path = path
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned();
        let rest = path.strip_prefix(r"C:\")?;
        Some(PathBuf::from(format!(r"\\localhost\C$\{rest}")))
    };
    let Some(shared) = over_share(&file).filter(|path| path.exists()) else {
        assert!(std::env::var_os("CI").is_none(), "no share of the C: drive");
        eprintln!("skipped: no share of the C: drive");
        return;
    };
    let plan = plan_of(&[shared.as_path()]);
    assert_eq!(plan.items().count(), 1, "{plan:?}");
    assert!(plan.warnings().any(|w| w.remains == Remains::NetworkDrive));
    // The same number by another path, as on a cloned drive: never in silence.
    let both = plan_of(&[file.as_path(), shared.as_path()]);
    assert_eq!(both.items().count(), 1);
    assert_eq!(both.skipped()[0].why, Obstacle::SameNumber);
    let top = plan_of(&[Path::new(r"\\localhost\C$\")]);
    assert_eq!(top.skipped()[0].why, Obstacle::FilesystemRoot);
    for path in [r"\\localhost\C$\Windows", r"\\localhost\C$\Users"] {
        let plan = plan_of(&[Path::new(path)]);
        assert_eq!(plan.items().count(), 0, "{path}");
        assert_eq!(plan.skipped()[0].why, Obstacle::SystemFolder, "{path}");
    }
}

#[cfg(windows)]
#[test]
fn a_file_open_elsewhere_is_in_use() {
    let dir = TempDir::new("inuse");
    let file = dir.file("a.txt", b"busy");
    let plan = plan_of(&[&file]);
    let open = File::open(&file).unwrap();
    assert_eq!(why_kept(&run(&plan), &file), Obstacle::InUse);
    drop(open);
    assert_eq!(fs::read(&file).unwrap(), b"busy");
}

#[cfg(windows)]
#[test]
fn a_junction_is_removed_and_not_followed() {
    let dir = TempDir::new("junction");
    let outside = dir.file("outside/keep.txt", b"keep");
    dir.file("d/a.txt", b"a");
    let junction = dir.0.join("d/way-out");
    // `mklink` does not understand `\\?\` paths.
    let plain = |path: &Path| {
        path.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned()
    };
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(plain(&junction))
        .arg(plain(outside.parent().unwrap()))
        .status()
        .unwrap();
    assert!(made.success());
    let plan = plan_of(&[&dir.0.join("d")]);
    assert_eq!(plan.items().count(), 3);
    let report = run(&plan);
    assert_eq!(*outcome(&report, &junction), Outcome::DeletedOnly(vec![]));
    assert!(!dir.0.join("d").exists());
    assert_eq!(fs::read(&outside).unwrap(), b"keep");
}

#[cfg(windows)]
#[test]
fn a_stream_cannot_be_chosen() {
    let dir = TempDir::new("choosestream");
    let file = dir.file("a.txt", b"x");
    fs::write(dir.0.join("a.txt:hidden"), b"more").unwrap();
    for name in ["a.txt:hidden", "a.txt::$DATA"] {
        let plan = plan_of(&[&dir.0.join(name)]);
        assert_eq!(plan.items().count(), 0);
        assert_eq!(plan.skipped()[0].why, Obstacle::NotAFile, "{name}");
    }
    assert_eq!(fs::read(&file).unwrap(), b"x");
}

#[cfg(windows)]
#[test]
fn a_folder_with_the_read_only_attribute_is_removed() {
    let dir = TempDir::new("rofolder");
    dir.file("d/a.txt", b"x");
    let folder = dir.0.join("d");
    let mut permissions = fs::metadata(&folder).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&folder, permissions).unwrap();
    let report = run(&plan_of(&[&folder]));
    assert_eq!(*outcome(&report, &folder), Outcome::FolderRemoved);
    assert!(!folder.exists());
}

#[cfg(windows)]
#[test]
fn a_path_through_a_junction_is_planned_at_its_real_place() {
    let dir = TempDir::new("through");
    let real = dir.file("real/a.txt", b"x");
    let junction = dir.0.join("way");
    let plain = |path: &Path| {
        path.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned()
    };
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(plain(&junction))
        .arg(plain(real.parent().unwrap()))
        .status();
    assert!(made.unwrap().success());
    let plan = plan_of(&[&junction.join("A.TXT")]);
    let paths: Vec<_> = plan.items().map(|item| item.path.to_path_buf()).collect();
    assert_eq!(paths, [real]);
}

#[cfg(windows)]
#[test]
fn a_named_stream_is_reported() {
    let dir = TempDir::new("stream");
    let file = dir.file("a.txt", b"x");
    fs::write(dir.0.join("a.txt:hidden"), b"more").unwrap();
    let report = run(&plan_of(&[&file]));
    let Outcome::MayRemain(remains) = outcome(&report, &file) else {
        panic!("{report:?}");
    };
    assert!(remains.contains(&Remains::ExtraData));
}

#[cfg(unix)]
mod unix {
    use super::*;
    use ajian_erase::{ItemKind, Progress};
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn links_are_removed_and_never_followed() {
        let dir = TempDir::new("links");
        let outside = dir.file("outside/keep.txt", b"keep");
        dir.file("d/a.txt", b"a");
        let to_folder = dir.0.join("d/folder-link");
        let to_file = dir.0.join("d/file-link");
        symlink(outside.parent().unwrap(), &to_folder).unwrap();
        symlink(&outside, &to_file).unwrap();

        // Chosen directly, a link is refused.
        let direct = plan_of(&[&to_folder, &to_file]);
        assert_eq!(direct.items().count(), 0);
        assert!(
            direct
                .skipped()
                .iter()
                .all(|s| s.why == Obstacle::ChosenLink)
        );

        let plan = plan_of(&[&dir.0.join("d")]);
        assert_eq!(
            plan.items()
                .filter(|item| item.kind == ItemKind::Link)
                .count(),
            2
        );
        let report = run(&plan);
        assert_eq!(*outcome(&report, &to_file), Outcome::DeletedOnly(vec![]));
        assert!(!dir.0.join("d").exists());
        assert_eq!(fs::read(&outside).unwrap(), b"keep");
    }

    #[test]
    fn a_folder_swapped_for_a_link_leads_nowhere() {
        let dir = TempDir::new("swap");
        let planned = dir.file("d/sub/a.txt", b"planned");
        let victim = dir.file("victim/a.txt", b"victim!");
        let sub = dir.0.join("d/sub");
        let plan = plan_of(&[&dir.0.join("d")]);
        fs::rename(&sub, dir.0.join("aside")).unwrap();
        symlink(dir.0.join("victim"), &sub).unwrap();

        let report = run(&plan);
        assert!(matches!(outcome(&report, &planned), Outcome::Kept { .. }));
        assert_eq!(fs::read(&victim).unwrap(), b"victim!");
        assert_eq!(fs::read(dir.0.join("aside/a.txt")).unwrap(), b"planned");
    }

    #[test]
    fn a_parent_swapped_for_a_link_leads_nowhere() {
        let dir = TempDir::new("swapparent");
        let planned = dir.file("up/d/a.txt", b"planned");
        let victim = dir.file("victim/d/a.txt", b"victim!");
        let plan = plan_of(&[&planned]);
        fs::rename(dir.0.join("up"), dir.0.join("aside")).unwrap();
        symlink(dir.0.join("victim"), dir.0.join("up")).unwrap();
        let report = run(&plan);
        assert_eq!(why_kept(&report, &planned), Obstacle::Changed);
        assert_eq!(fs::read(&victim).unwrap(), b"victim!");
    }

    #[test]
    fn a_folder_further_up_swapped_for_a_link_leads_nowhere() {
        let dir = TempDir::new("swapabove");
        let planned = dir.file("up/mid/d/a.txt", b"planned");
        let plan = plan_of(&[&planned]);
        // Through the link it is even the same file.
        fs::rename(dir.0.join("up"), dir.0.join("aside")).unwrap();
        symlink(dir.0.join("aside"), dir.0.join("up")).unwrap();
        assert_eq!(why_kept(&run(&plan), &planned), Obstacle::Changed);
        assert_eq!(fs::read(&planned).unwrap(), b"planned");
    }

    /// Runs the plan and calls `then` once, when `done` says so.
    fn run_with(plan: &Plan, done: impl Fn(Progress) -> bool, then: impl Fn()) -> Report {
        let mut waiting = true;
        erase(plan, &plan.phrase(), &mut |progress| {
            if waiting && done(progress) {
                waiting = false;
                then();
            }
            ControlFlow::Continue(())
        })
        .unwrap()
    }

    #[test]
    fn a_file_moved_away_meanwhile_is_reported_as_lost() {
        let dir = TempDir::new("moved");
        let file = dir.file("a.txt", b"contents");
        let aside = dir.0.join("aside.txt");
        let report = run_with(
            &plan_of(&[&file]),
            |progress| progress.bytes_done > 0,
            || fs::rename(&file, &aside).unwrap(),
        );
        assert_eq!(
            *outcome(&report, &file),
            Outcome::Kept {
                why: Obstacle::Missing,
                contents_lost: true,
                left_as: None,
            }
        );
        assert_eq!(fs::read(&aside).unwrap(), b"");
    }

    /// The administrator may delete anywhere, so for one this checks nothing.
    #[test]
    fn a_file_cut_off_without_a_write_is_reported_as_lost() {
        let dir = TempDir::new("cut");
        dir.file("d/a.txt", b"a");
        let hole = dir.0.join("d/b.bin");
        File::create(&hole).unwrap().set_len(1 << 20).unwrap();
        let folder = dir.0.join("d");
        let mode = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
        let plan = plan_of(&[&folder]);
        let report = run_with(&plan, |progress| progress.items_done == 1, || mode(0o555));
        let administrator = File::create(folder.join("probe")).is_ok();
        mode(0o755);
        if administrator {
            eprintln!("skipped: running as administrator");
            return;
        }
        let Outcome::Kept {
            contents_lost: true,
            left_as: None,
            ..
        } = outcome(&report, &hole)
        else {
            panic!("{report:?}");
        };
        assert!(hole.exists());
    }

    #[test]
    fn a_file_that_grows_meanwhile_is_not_deleted() {
        let dir = TempDir::new("grows");
        let file = dir.file("a.txt", b"contents");
        let grow = || {
            let mut open = File::options().append(true).open(&file).unwrap();
            open.write_all(b"!").unwrap();
        };
        let report = run_with(&plan_of(&[&file]), |progress| progress.bytes_done > 0, grow);
        assert_eq!(
            *outcome(&report, &file),
            Outcome::Kept {
                why: Obstacle::Changed,
                contents_lost: true,
                left_as: None,
            }
        );
        assert!(file.exists());
    }

    #[test]
    fn a_file_swapped_for_a_link_or_a_pipe_is_left_alone() {
        let dir = TempDir::new("swapfile");
        let one = dir.file("one.txt", b"one");
        let two = dir.file("two.txt", b"two");
        let victim = dir.file("victim.txt", b"victim");
        let plan = plan_of(&[&one, &two]);
        fs::remove_file(&one).unwrap();
        symlink(&victim, &one).unwrap();
        fs::remove_file(&two).unwrap();
        fifo(&two);
        let report = run(&plan);
        assert_eq!(why_kept(&report, &one), Obstacle::Changed);
        assert_eq!(why_kept(&report, &two), Obstacle::Changed);
        assert_eq!(fs::read(&victim).unwrap(), b"victim");
    }

    fn fifo(path: &Path) {
        let made = std::process::Command::new("mkfifo").arg(path).status();
        assert!(made.unwrap().success());
    }

    #[test]
    fn pipes_and_sockets_are_not_files() {
        let dir = TempDir::new("special");
        fs::create_dir(dir.0.join("d")).unwrap();
        fifo(&dir.0.join("d/pipe"));
        // Socket paths have to be short.
        let socket = dir.0.join("d/s");
        let bound = std::os::unix::net::UnixListener::bind(&socket).is_ok();
        let plan = plan_of(&[&dir.0.join("d")]);
        assert!(plan.skipped().iter().all(|s| s.why == Obstacle::NotAFile));
        assert_eq!(plan.skipped().len(), 1 + usize::from(bound));
    }

    #[test]
    fn a_folder_that_allows_no_changes_is_reported() {
        let dir = TempDir::new("rofolder");
        let file = dir.file("d/a.txt", b"a");
        let folder = dir.0.join("d");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let plan = plan_of(&[&file]);
        let writable = File::create(folder.join("probe")).is_ok();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        // An administrator may write anywhere.
        if !writable {
            assert_eq!(plan.skipped()[0].why, Obstacle::ReadOnly);
        }
    }

    #[test]
    fn a_file_with_holes_is_erased_and_the_result_says_so() {
        let dir = TempDir::new("sparse");
        let path = dir.0.join("sparse.bin");
        let mut file = File::create(&path).unwrap();
        file.write_all(&[5; 4096]).unwrap();
        file.set_len(1 << 40).unwrap();
        drop(file);
        let report = run(&plan_of(&[&path]));
        let Outcome::MayRemain(remains) = outcome(&report, &path) else {
            panic!("{report:?}");
        };
        assert!(remains.contains(&Remains::Sparse));
        assert!(!path.exists());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_file_locked_in_finder_is_reported() {
    let dir = TempDir::new("locked");
    let file = dir.file("a.txt", b"locked");
    let chflags = |flag: &str| {
        let done = std::process::Command::new("chflags")
            .arg(flag)
            .arg(&file)
            .status();
        assert!(done.unwrap().success());
    };
    chflags("uchg");
    let plan = plan_of(&[&file]);
    chflags("nouchg");
    assert_eq!(plan.skipped()[0].why, Obstacle::Locked);
}

#[test]
fn an_erase_stopped_before_the_first_item_changes_nothing() {
    let dir = TempDir::new("before");
    let file = dir.file("a.txt", b"mine");
    let plan = plan_of(&[&file]);
    let mut asked = Vec::new();
    let report = erase(&plan, &plan.phrase(), &mut |progress| {
        asked.push(progress);
        ControlFlow::Break(())
    })
    .unwrap();
    assert_eq!(asked[0], ajian_erase::Progress::default());
    assert_eq!(why_kept(&report, &file), Obstacle::Stopped);
    assert_eq!(fs::read(&file).unwrap(), b"mine");
}

/// So many that comparing each with every other would take minutes. Plans
/// only.
#[test]
fn twenty_thousand_choices_are_planned_once_each() {
    let dir = TempDir::new("many");
    let mut chosen: Vec<PathBuf> = (0..20_000)
        .map(|number| dir.file(&format!("many/{number}"), b"x"))
        .collect();
    let folder = dir.file("folder/sub/a.txt", b"a");
    // Next to it, with a name that only starts the same.
    let beside = dir.file("folder2/b.txt", b"b");
    let root = dir.0.clone();
    chosen.extend([
        folder,
        root.join("folder/sub"),
        root.join("folder"),
        beside,
        root.join("many/7"),
    ]);
    let paths: Vec<_> = chosen.iter().map(PathBuf::as_path).collect();
    let plan = plan_of(&paths);
    assert_eq!(plan.skipped(), []);
    let planned: std::collections::HashSet<_> = plan.items().map(|item| &item.path).collect();
    // The files, the folder with its two items, and the one beside it.
    assert_eq!(plan.items().count(), 20_000 + 3 + 1);
    assert_eq!(planned.len(), plan.items().count());
}
