//! The proof: after an erase, neither Ajian's own scan nor a search through
//! every byte of the disk image finds the contents again. The same files,
//! deleted the ordinary way, are found, so the search does work.
//!
//! The image is a file in a temporary folder, attached there by macOS as a
//! small disk of its own. No real drive is involved.
#![cfg(target_os = "macos")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Command;

use ajian_core::{Flow, ScanOptions, scan};
use ajian_erase::{Obstacle, Options, Outcome, Remains, erase, plan};
use ajian_io::{ImageFile, ReadAt};

const MARKER: &[u8] = b"rahasia-";

fn hdiutil(args: &[&str]) {
    let done = Command::new("/usr/bin/hdiutil")
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "hdiutil {args:?}: {error}");
}

/// An empty disk image and the place it is attached at.
struct Disk {
    dir: PathBuf,
    attached: bool,
}

impl Disk {
    fn new(name: &str, filesystem: &str) -> Self {
        // Random, and `create_dir` fails when it exists: ours and new.
        let random = RandomState::new().hash_one(name);
        let dir = std::env::temp_dir().join(format!("ajian-image-{name}-{random:016x}"));
        fs::create_dir(&dir).unwrap();
        fs::create_dir_all(dir.join("holder/mnt")).unwrap();
        let dir = fs::canonicalize(dir).unwrap();
        let mut disk = Self {
            dir,
            attached: false,
        };
        let image = disk.image();
        hdiutil(&[
            "create",
            "-quiet",
            "-size",
            "36m",
            "-layout",
            "NONE",
            "-type",
            "UDIF",
            "-fs",
            filesystem,
            "-volname",
            "AJIAN",
            image.to_str().unwrap(),
        ]);
        disk.attach();
        disk
    }

    fn image(&self) -> PathBuf {
        self.dir.join("disk.dmg")
    }

    fn mount(&self) -> PathBuf {
        self.dir.join("holder/mnt")
    }

    fn attach(&mut self) {
        let (image, mount) = (self.image(), self.mount());
        hdiutil(&[
            "attach",
            "-quiet",
            "-nobrowse",
            "-noautoopen",
            "-owners",
            "off",
            "-mountpoint",
            mount.to_str().unwrap(),
            image.to_str().unwrap(),
        ]);
        self.attached = true;
    }

    fn detach(&mut self) {
        let mount = self.mount();
        let done = Command::new("/usr/bin/hdiutil")
            .args(["detach", "-quiet", "-force"])
            .arg(&mount)
            .status();
        assert!(done.unwrap().success());
        self.attached = false;
    }

    /// What is left on the detached image: files with our contents that a
    /// scan finds, and marker texts among the raw bytes.
    ///
    /// Folder entries can outlive the contents: on FAT the old names stay
    /// readable, and macOS leaves entries of its own `._name` files.
    fn leftovers(&self) -> (usize, usize) {
        let source = ImageFile::open(self.image()).unwrap();
        let mut found = 0;
        scan(
            &source,
            ScanOptions::default(),
            &mut |_| Flow::Continue,
            &mut |item| {
                let ours = item.extents.iter().any(|extent| {
                    let mut contents = vec![0; usize::try_from(extent.len).unwrap()];
                    let read = source.read_at(extent.offset, &mut contents).unwrap();
                    marks_in(&contents[..read]) > 0
                });
                found += usize::from(ours);
            },
        )
        .unwrap();
        (found, marks_in(&fs::read(self.image()).unwrap()))
    }
}

/// Counts the markers, block by block because most of an image is empty.
fn marks_in(bytes: &[u8]) -> usize {
    bytes
        .chunks(4096)
        .filter(|block| block.iter().any(|byte| *byte != 0))
        .flat_map(|block| block.windows(MARKER.len()))
        .filter(|window| *window == MARKER)
        .count()
}

impl Drop for Disk {
    fn drop(&mut self) {
        if self.attached {
            let _ = Command::new("/usr/bin/hdiutil")
                .args(["detach", "-quiet", "-force"])
                .arg(self.mount())
                .status();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn secret(len: usize) -> Vec<u8> {
    let lines = (0..).flat_map(|n| format!("rahasia-{n:08}\n").into_bytes());
    lines.take(len).collect()
}

fn pdf(len: usize) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\n".to_vec();
    let stream = out.len();
    out.extend(format!("2 0 obj\n<< /Length {len} >>\nstream\n").bytes());
    out.extend(secret(len));
    out.extend(b"\nendstream\nendobj\n");
    let xref = out.len();
    out.extend(
        format!(
            "xref\n0 3\n0000000000 65535 f \n0000000009 00000 n \n{stream:010} 00000 n \n\
             trailer\n<< /Size 3 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .bytes(),
    );
    out
}

fn fill(mount: &Path) -> PathBuf {
    let folder = mount.join("Dokumen pribadi");
    fs::create_dir_all(folder.join("dalam")).unwrap();
    fs::write(folder.join("Surat rahasia.pdf"), pdf(3_000_000)).unwrap();
    fs::write(folder.join("dalam/kecil.pdf"), pdf(700)).unwrap();
    fs::write(folder.join("dalam/catatan.txt"), secret(5000)).unwrap();
    fs::write(folder.join("dalam/kosong.txt"), b"").unwrap();
    for entry in ["Surat rahasia.pdf", "dalam/kecil.pdf", "dalam/catatan.txt"] {
        fs::File::open(folder.join(entry))
            .unwrap()
            .sync_all()
            .unwrap();
    }
    folder
}

/// Erases the files on a fresh image and returns what is left, with the
/// doubts the result named.
fn erased(name: &str, filesystem: &str) -> ((usize, usize), Vec<Remains>) {
    let mut disk = Disk::new(name, filesystem);
    let folder = fill(&disk.mount());
    // So that the erase meets the files on the disk, not in memory.
    disk.detach();
    disk.attach();

    let planned = plan(&[&folder], &Options::default()).unwrap();
    assert_eq!(planned.skipped(), []);
    // A second look, as `ajian-dev erase --confirm` takes, is the same plan.
    let again = plan(&[&folder], &Options::default()).unwrap();
    assert_eq!(planned.phrase(), again.phrase());
    let report = erase(&planned, &planned.phrase(), &mut |_| {
        ControlFlow::Continue(())
    })
    .unwrap();
    assert!(!folder.exists(), "{report:?}");
    let mut doubts = Vec::new();
    for item in &report.items {
        match &item.outcome {
            Outcome::MayRemain(remains) => doubts.extend(remains.iter().copied()),
            Outcome::FolderRemoved => {}
            other => panic!("{}: {other:?}", item.path.display()),
        }
    }
    disk.detach();
    (disk.leftovers(), doubts)
}

/// The same with an ordinary delete.
fn deleted(name: &str, filesystem: &str) -> (usize, usize) {
    let mut disk = Disk::new(name, filesystem);
    let folder = fill(&disk.mount());
    disk.detach();
    disk.attach();
    fs::remove_dir_all(&folder).unwrap();
    disk.detach();
    disk.leftovers()
}

fn proves(name: &str, filesystem: &str) {
    let (found, marks) = deleted(&format!("{name}-control"), filesystem);
    assert!(found >= 2 && marks > 1000, "found {found}, {marks} marks");
    let (left, doubts) = erased(name, filesystem);
    assert_eq!(left, (0, 0), "files found, marks found");
    // The image is on some drive, and which kind is not known.
    assert!(doubts.contains(&Remains::DriveMayKeepOldBlocks));
}

#[test]
fn nothing_is_left_on_fat32() {
    proves("fat32", "MS-DOS FAT32");
}

#[test]
fn nothing_is_left_on_exfat() {
    proves("exfat", "ExFAT");
}

#[test]
fn nothing_is_left_on_hfs_plus() {
    proves("hfs", "HFS+");
}

/// On APFS nothing is promised, and the result must not promise it.
#[test]
fn on_apfs_the_result_admits_what_it_cannot_know() {
    let (_, doubts) = erased("apfs", "APFS");
    assert!(doubts.contains(&Remains::CopyOnWrite));
}

/// Another volume inside a chosen folder is left alone, and so is its top.
#[test]
fn a_mounted_volume_is_not_entered() {
    let disk = Disk::new("mounted", "MS-DOS FAT32");
    let holder = disk.dir.join("holder");
    fs::write(holder.join("ours.txt"), b"x").unwrap();
    fs::write(disk.mount().join("theirs.txt"), b"y").unwrap();

    let direct = plan(&[disk.mount()], &Options::default()).unwrap();
    assert_eq!(direct.items().count(), 0);
    assert_eq!(direct.skipped()[0].why, Obstacle::MountPoint);

    let around = plan(&[&holder], &Options::default()).unwrap();
    assert_eq!(around.items().count(), 2);
    assert_eq!(around.skipped().len(), 1);
    assert_eq!(around.skipped()[0].why, Obstacle::MountPoint);
}
