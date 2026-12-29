//! What the public functions do not show: the guard with folders made for the
//! test standing in for the home and system folders, the limits of a plan,
//! and single steps of an erase. Everything is in a fresh temporary folder.

use std::fs;
use std::path::PathBuf;

use crate::erase::meaningless_name;
use crate::guard::{Guard, Reach, program_folder};
use crate::plan::{Plan, PlanError, Room, looks_synced, plan_with};
use crate::report::Obstacle;
use crate::sys::{Dir, look};

const ROOM: Room = Room {
    entries: 100,
    path_bytes: 100_000,
};

/// A new folder of its own for one test, removed when dropped.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn empty() -> Self {
        let path = std::env::temp_dir().join(format!("ajian-erase-{}", meaningless_name()));
        // Fails when it exists, so it is ours and new.
        fs::create_dir(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }

    /// With a small disk of its own.
    fn new() -> Self {
        let dir = Self::empty();
        for folder in [
            "disk/system/bin",
            "disk/system/shared",
            "disk/users/me/photos",
            "disk/users/me/.ajian/sessions",
            "disk/users/other",
        ] {
            fs::create_dir_all(dir.at(folder)).unwrap();
        }
        for file in [
            "disk/system/bin/tool",
            "disk/system/shared/a.txt",
            "disk/users/me/photos/a.jpg",
            "disk/users/me/.ajian/sessions/1.db",
        ] {
            fs::write(dir.at(file), b"contents").unwrap();
        }
        dir
    }

    pub(crate) fn at(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }

    /// Plans with this folder's own home, system and app data.
    fn plan_as(&self, home: &str, path: &str) -> Plan {
        let app_data = self.at("disk/users/me/.ajian");
        let mut guard = Guard::new(&self.at(home), &[app_data]).unwrap();
        for (path, reach) in [
            ("disk/system", Reach::Tree(Obstacle::SystemFolder)),
            ("disk/system/shared", Reach::Open),
            ("disk/users", Reach::Homes),
        ] {
            assert!(guard.add(&self.at(path), reach).unwrap());
        }
        plan_with(&[self.at(path)], guard, ROOM)
    }

    fn refusal(&self, path: &str) -> Obstacle {
        refusal(&self.plan_as("disk/users/me", path))
    }
}

fn refusal(plan: &Plan) -> Obstacle {
    assert_eq!(plan.items().count(), 0, "{plan:?}");
    plan.skipped()[0].why.clone()
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn protected_folders_and_what_encloses_them_are_refused() {
    let dir = TempDir::new();
    for (path, why) in [
        ("disk/users/me", Obstacle::HomeFolder),
        ("disk/users/other", Obstacle::HomeFolder),
        ("disk/users", Obstacle::SystemFolder),
        ("disk/system", Obstacle::SystemFolder),
        ("disk/system/bin/tool", Obstacle::SystemFolder),
        ("disk/system/shared", Obstacle::SystemFolder),
        ("disk", Obstacle::HoldsProtected),
        ("disk/users/me/.ajian", Obstacle::AppData),
        ("disk/users/me/.ajian/sessions/1.db", Obstacle::AppData),
        // Other spellings of the same folders.
        ("disk/users/me/photos/..", Obstacle::HomeFolder),
        ("disk/users/me/../../system/bin", Obstacle::SystemFolder),
    ] {
        assert_eq!(dir.refusal(path), why, "{path}");
    }
}

#[test]
fn what_is_in_the_home_folder_can_be_chosen() {
    let dir = TempDir::new();
    for path in ["disk/users/me/photos", "disk/system/shared/a.txt"] {
        let plan = dir.plan_as("disk/users/me", path);
        assert!(plan.items().count() > 0, "{path}");
        assert_eq!(plan.skipped(), []);
    }
}

/// Like the home of Windows' own account, in `C:\Windows\System32\config`.
#[test]
fn a_home_inside_a_system_folder_does_not_open_it() {
    let dir = TempDir::new();
    let config = dir.at("disk/system/config");
    for name in ["RegBack", "profile"] {
        fs::create_dir_all(config.join(name)).unwrap();
        fs::write(config.join(name).join("a.txt"), b"x").unwrap();
    }
    // Next to a home is refused as a home, everything else as the system's.
    for (path, why) in [
        ("disk/system/bin/tool", Obstacle::SystemFolder),
        ("disk/system/config", Obstacle::SystemFolder),
        ("disk/system/config/RegBack", Obstacle::HomeFolder),
        ("disk/system/config/RegBack/a.txt", Obstacle::SystemFolder),
        ("disk/system/config/profile", Obstacle::HomeFolder),
        ("disk/system/config/profile/a.txt", Obstacle::SystemFolder),
    ] {
        let plan = dir.plan_as("disk/system/config/profile", path);
        assert_eq!(refusal(&plan), why, "{path}");
    }
}

#[test]
fn a_home_in_an_unusual_place_protects_its_neighbours_only() {
    let dir = TempDir::new();
    let users = dir.at("disk/users");
    fs::write(users.join("other/a.txt"), b"x").unwrap();
    let plan = |path: &str| {
        // Without the rule for the system's own folder of homes.
        let guard = Guard::new(&users.join("me"), &[]).unwrap();
        plan_with(&[users.join(path)], guard, ROOM)
    };
    assert_eq!(refusal(&plan("other")), Obstacle::HomeFolder);
    assert_eq!(plan("other/a.txt").items().count(), 1);
    assert_eq!(plan("me/photos").items().count(), 2);
}

#[test]
fn a_protected_tree_wins_in_any_order() {
    let dir = TempDir::new();
    let system = dir.at("disk/system");
    let tree = Reach::Tree(Obstacle::SystemFolder);
    for other in [Reach::Open, Reach::Homes, Reach::HomeParent] {
        for rules in [[&tree, &other], [&other, &tree]] {
            let mut guard = Guard::default();
            for reach in rules {
                assert!(guard.add(&system, reach.clone()).unwrap());
            }
            let plan = plan_with(&[system.join("bin/tool")], guard, ROOM);
            assert_eq!(refusal(&plan), Obstacle::SystemFolder, "{rules:?}");
        }
    }
}

#[test]
fn a_program_among_other_files_does_not_claim_its_folder() {
    let dir = TempDir::empty();
    let program = dir.at("ajian");
    fs::write(&program, b"program").unwrap();
    assert_eq!(program_folder(&program), None);
    fs::create_dir(dir.at("lib")).unwrap();
    fs::write(dir.at("lib/libajian_ffi.so"), b"library").unwrap();
    assert_eq!(program_folder(&program), Some(dir.0.as_path()));
    let in_bundle = dir.at("Ajian.app/Contents/MacOS/ajian");
    assert_eq!(
        program_folder(&in_bundle),
        Some(dir.at("Ajian.app").as_path())
    );
}

#[test]
fn app_data_inside_a_chosen_folder_is_left_out() {
    let dir = TempDir::new();
    let home = dir.at("disk/users/me");
    let work = home.join("photos");
    fs::rename(home.join(".ajian"), work.join("ajian")).unwrap();
    let guard = Guard::new(&home, &[work.join("ajian")]).unwrap();
    let plan = plan_with(&[work], guard, ROOM);
    assert_eq!(plan.items().count(), 2);
    assert_eq!(plan.skipped()[0].why, Obstacle::AppData);
}

#[test]
fn a_guard_that_cannot_protect_is_an_error() {
    let dir = TempDir::new();
    let home = dir.at("disk/users/me");
    let missing = dir.at("disk/users/nobody");
    let error = Guard::new(&missing, &[]).unwrap_err();
    assert_eq!(error, PlanError::HomeUnknown);
    // App data that was never written has nothing to protect.
    assert!(Guard::new(&home, &[home.join("not yet")]).is_ok());
    // An empty path is a mistake of the caller.
    let error = Guard::new(&home, &[PathBuf::new()]).unwrap_err();
    assert!(matches!(error, PlanError::Unprotected { .. }));
}

#[cfg(unix)]
#[test]
fn app_data_that_cannot_be_looked_at_is_an_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new();
    let home = dir.at("disk/users/me");
    let closed = dir.at("disk/users/me/.ajian");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    let administrator = fs::read_dir(&closed).is_ok();
    let guard = Guard::new(&home, &[closed.join("sessions")]);
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
    if !administrator {
        assert!(matches!(guard, Err(PlanError::Unprotected { .. })));
    }
}

/// The disks of a Mac do not tell `Users` from `users`, and neither may the
/// guard, or the plan when both are chosen.
#[cfg(target_os = "macos")]
#[test]
fn another_case_is_the_same_folder() {
    let dir = TempDir::new();
    if !dir.at("DISK").exists() {
        return;
    }
    assert_eq!(dir.refusal("disk/users/ME"), Obstacle::HomeFolder);
    assert_eq!(dir.refusal("disk/SYSTEM/bin"), Obstacle::SystemFolder);

    let photos = dir.at("disk/users/me/photos");
    let guard = Guard::new(&dir.at("disk/users/me"), &[]).unwrap();
    let chosen = [
        dir.at("disk/users/me/PHOTOS/a.jpg"),
        photos.join("A.JPG"),
        dir.at("disk/users/me/Photos"),
        photos,
    ];
    let plan = plan_with(&chosen, guard, ROOM);
    assert_eq!(plan.items().count(), 2, "{plan:?}");
    assert_eq!(plan.skipped(), []);
}

#[test]
fn a_plan_that_would_grow_too_big_is_refused_whole() {
    let dir = TempDir::new();
    let few = dir.at("disk/users/me/few");
    let many = dir.at("disk/users/me/many");
    fs::create_dir_all(many.join("sub")).unwrap();
    fs::create_dir(&few).unwrap();
    fs::write(few.join("a"), b"a").unwrap();
    for number in 0..10 {
        fs::write(many.join(format!("sub/{number}")), b"x").unwrap();
    }
    let guard = || Guard::new(&dir.at("disk/users/me"), &[]).unwrap();
    let plan = |entries, path_bytes| {
        let room = Room {
            entries,
            path_bytes,
        };
        plan_with(&[&few, &many], guard(), room)
    };
    let all = plan(14, 100_000);
    assert_eq!((all.items().count(), all.skipped().len()), (14, 0));
    for short in [plan(13, 100_000), plan(100, 200)] {
        // The first folder fits; of the second one, nothing is planned.
        let paths: Vec<_> = short.items().map(|item| item.path.clone()).collect();
        assert!(paths.iter().all(|path| path.starts_with(&few)), "{paths:?}");
        let last = short.skipped().last().unwrap();
        assert_eq!((&last.path, &last.why), (&many, &Obstacle::TooMany));
    }
}

#[test]
fn another_or_an_unknown_mount_is_refused() {
    let dir = TempDir::empty();
    let folder = look(&dir.0).unwrap();
    let with = |mount| {
        let mut stat = folder.clone();
        stat.mount = mount;
        stat
    };
    let check = |own, above| with(own).check_volume(&with(above));
    assert_eq!(check(Some(1), Some(1)), Ok(()));
    assert_eq!(check(Some(1), Some(2)), Err(Obstacle::MountPoint));
    assert_eq!(check(None, None), Err(Obstacle::MountUnknown));
    assert_eq!(check(Some(1), None), Err(Obstacle::MountUnknown));
    let mut elsewhere = folder.clone();
    elsewhere.id.volume ^= 1;
    assert_eq!(elsewhere.check_volume(&folder), Err(Obstacle::MountPoint));
}

#[test]
fn what_cannot_be_deleted_gets_its_name_back() {
    let dir = TempDir::empty();
    fs::create_dir(dir.at("full")).unwrap();
    fs::write(dir.at("full/a.txt"), b"a").unwrap();
    let (open, _) = Dir::open(&dir.0).unwrap();
    let seen = open.look("full".as_ref()).unwrap();
    let failure = open
        .discard("full".as_ref(), None, &seen, &meaningless_name())
        .unwrap_err();
    assert_eq!(failure.left_as, None, "{failure:?}");
    assert_eq!(fs::read(dir.at("full/a.txt")).unwrap(), b"a");
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn giving_a_name_back_replaces_nothing() {
    let dir = TempDir::empty();
    fs::write(dir.at("renamed"), b"old").unwrap();
    fs::write(dir.at("name"), b"new").unwrap();
    let (open, _) = Dir::open(&dir.0).unwrap();
    assert!(!open.put_back("renamed".as_ref(), "name".as_ref()));
    assert_eq!(fs::read(dir.at("renamed")).unwrap(), b"old");
    assert_eq!(fs::read(dir.at("name")).unwrap(), b"new");
}

#[cfg(unix)]
#[test]
fn a_folder_is_not_opened_through_a_link_in_any_part() {
    let dir = TempDir::empty();
    fs::create_dir_all(dir.at("real/sub/deep")).unwrap();
    std::os::unix::fs::symlink(dir.at("real"), dir.at("link")).unwrap();
    let (open, above) = Dir::open(&dir.at("real/sub/deep")).unwrap();
    // What it reports to have passed is what is there.
    assert_eq!(open.stat().unwrap().id, above[0]);
    let expected: Vec<_> = dir
        .at("real/sub/deep")
        .ancestors()
        .map(|path| look(path).unwrap().id)
        .collect();
    assert_eq!(above, expected);
    for path in ["link", "link/sub", "link/sub/deep"] {
        let refused = Dir::open(&dir.at(path)).unwrap_err();
        assert_eq!(refused, Obstacle::Changed, "{path}");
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
