//! The guard, with folders made for the test standing in for the home and
//! system folders. Nothing here erases anything.

use std::fs;
use std::path::PathBuf;

use crate::guard::{Guard, Reach};
use crate::plan::{Options, Plan, looks_synced, plan_with};
use crate::report::Obstacle;

/// A folder of its own for one test, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("ajian-erase-unit-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        for folder in [
            "disk/system/bin",
            "disk/users/me/photos",
            "disk/users/me/.ajian/sessions",
            "disk/users/other",
        ] {
            fs::create_dir_all(path.join(folder)).unwrap();
        }
        fs::write(path.join("disk/system/bin/tool"), b"tool").unwrap();
        fs::write(path.join("disk/users/me/photos/a.jpg"), b"photo").unwrap();
        fs::write(path.join("disk/users/me/.ajian/sessions/1.db"), b"db").unwrap();
        Self(path)
    }

    fn at(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }

    /// Plans with this folder's own home, system and app data.
    fn plan(&self, path: &str) -> Plan {
        let home = self.at("disk/users/me");
        let mut guard = Guard::new(&home, &[home.join(".ajian")]);
        let system = Reach::Tree(Obstacle::SystemFolder);
        guard.add(&self.at("disk/system"), system);
        guard.add(&self.at("disk/users"), Reach::Homes);
        plan_with(&[self.at(path)], &Options::default(), guard)
    }

    fn refusal(&self, path: &str) -> Obstacle {
        let plan = self.plan(path);
        assert_eq!(plan.items().count(), 0, "{path} was planned");
        plan.skipped()[0].why.clone()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn protected_folders_and_what_encloses_them_are_refused() {
    let dir = TempDir::new("guard");
    assert_eq!(dir.refusal("disk/users/me"), Obstacle::HomeFolder);
    assert_eq!(dir.refusal("disk/users/other"), Obstacle::HomeFolder);
    assert_eq!(dir.refusal("disk/users"), Obstacle::SystemFolder);
    assert_eq!(dir.refusal("disk/system"), Obstacle::SystemFolder);
    assert_eq!(dir.refusal("disk/system/bin/tool"), Obstacle::SystemFolder);
    assert_eq!(dir.refusal("disk"), Obstacle::HoldsProtected);
    assert_eq!(dir.refusal("disk/users/me/.ajian"), Obstacle::AppData);
    assert_eq!(
        dir.refusal("disk/users/me/.ajian/sessions/1.db"),
        Obstacle::AppData
    );
    // Other spellings of the same folders.
    assert_eq!(dir.refusal("disk/users/me/photos/.."), Obstacle::HomeFolder);
    assert_eq!(
        dir.refusal("disk/users/me/../../system/bin"),
        Obstacle::SystemFolder
    );
}

#[test]
fn what_is_in_the_home_folder_can_be_chosen() {
    let dir = TempDir::new("home");
    let plan = dir.plan("disk/users/me/photos");
    assert_eq!(plan.items().count(), 2);
    assert_eq!(plan.skipped(), []);
}

#[test]
fn app_data_inside_a_chosen_folder_is_left_out() {
    let dir = TempDir::new("appdata");
    fs::create_dir_all(dir.at("disk/users/me/work")).unwrap();
    fs::rename(
        dir.at("disk/users/me/.ajian"),
        dir.at("disk/users/me/work/ajian"),
    )
    .unwrap();
    let home = dir.at("disk/users/me");
    let guard = Guard::new(&home, &[home.join("work/ajian")]);
    let plan = plan_with(&[home.join("work")], &Options::default(), guard);
    assert_eq!(plan.items().count(), 1);
    assert_eq!(plan.skipped()[0].why, Obstacle::AppData);
}

/// The disks of a Mac do not tell `Users` from `users`, and neither may the
/// guard.
#[cfg(target_os = "macos")]
#[test]
fn another_case_does_not_get_around_the_guard() {
    let dir = TempDir::new("case");
    if dir.at("DISK").exists() {
        assert_eq!(dir.refusal("disk/users/ME"), Obstacle::HomeFolder);
        assert_eq!(dir.refusal("disk/SYSTEM/bin"), Obstacle::SystemFolder);
    }
}

#[test]
fn folders_of_sync_services_are_recognised() {
    for path in [
        "/Users/a/Library/Mobile Documents/com~apple~CloudDocs/a.txt",
        "/Users/a/Library/CloudStorage/GoogleDrive-a@b.c/a.txt",
        "/home/a/Dropbox/a.txt",
        "/home/a/OneDrive - Company/a.txt",
    ] {
        assert!(looks_synced(path.as_ref()), "{path}");
    }
    assert!(!looks_synced("/home/a/Documents/dropped.txt".as_ref()));
}
