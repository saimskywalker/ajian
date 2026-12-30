# Plan

Sprints in order. A sprint here is a block of scope, not a fixed number of
weeks: it ends when its list is done and measured. Sprints that do not depend
on each other run side by side (the app shell next to the engine, for
example). Product
requirements: [PRD.md](PRD.md). Architecture: [ARCHITECTURE.md](ARCHITECTURE.md).

**Version 1 is recovery on Windows and macOS** (PRD, section 6): sprints 0
to 7. Everything else waits until that works.

**Engine first, measured from day one.** The benchmark exists before the
first carver, so every change shows whether it made recovery better or worse.

**External media first.** SD cards, flash drives and external hard drives are
where recovery works best and where the "video will not play" complaints come
from. Internal SSDs and snapshots come after version 1.

## Where we are (30 December 2026)

Works in `main`: recovering from disk images on FAT, exFAT and NTFS, reading a
card directly on macOS, repairing cut-off MP4 and MOV videos, and erasing files
and folders. CI builds the Windows and Linux apps and starts the Linux one.
Reading a card directly on Windows is written but switched off.

Not proven yet: real cards, footage from real cameras, and the Windows and Linux
apps in a person's hands. There is no download.

Next, in this order:

1. Finish what is half done: the warning for doubtful video repairs
   ([#20](https://github.com/saimskywalker/ajian/issues/20)) and saving what can
   be read on bad sectors ([#21](https://github.com/saimskywalker/ajian/issues/21)).
2. Try real hardware: cards on macOS
   ([#22](https://github.com/saimskywalker/ajian/issues/22)), Windows and Linux
   ([#25](https://github.com/saimskywalker/ajian/issues/25)), camera footage
   ([#26](https://github.com/saimskywalker/ajian/issues/26)).
3. Signed packages ([#24](https://github.com/saimskywalker/ajian/issues/24)), then
   reading drives on Windows
   ([#23](https://github.com/saimskywalker/ajian/issues/23)).
4. Health from a real decode
   ([#27](https://github.com/saimskywalker/ajian/issues/27)) and folders after a
   quick format ([#28](https://github.com/saimskywalker/ajian/issues/28)).

The rest is in the [issues](https://github.com/saimskywalker/ajian/issues).

## Sprint 0: Foundations

- [x] Rust workspace (`engine/`), edition 2024, strict lints
      (`unwrap_used`, `expect_used`, `missing_docs`), `forbid(unsafe_code)`
      in the core crates; `cargo-deny` for dependency licenses.
- [x] CI on Windows and macOS (and Linux, where the scenario images are
      built): fmt, clippy, tests.
- [x] `ajian-io`: `ReadAt` trait, image files, read cache.
- [x] Scenario generator (`bench/scenarios/`): FAT32, exFAT and NTFS images
      with known photos, videos and documents, deleted files, fragmentation,
      interleaved recordings, a quick format; ground truth with SHA-256.
- [x] Benchmark harness (`bench/`): runs PhotoRec and Ajian on the scenarios
      and on DFRWS 2006/2007, writes a results table. PhotoRec's numbers are
      the baseline to beat.
- [x] Fuzz harness (`cargo-fuzz`) wired into CI.

## Sprint 1: Filesystem recovery on FAT32 and exFAT

- [x] `ajian-part`: MBR and GPT.
- [x] `ajian-fs`: FAT12/16/32 and exFAT deleted entries with names, folders,
      times and cluster chains (with the usual "contiguous after the first
      cluster" assumption for FAT, where the chain is cleared on delete).
- [x] `ajian-session`: SQLite session, found items as extents, checkpoints.
- [x] `ajian-dev` (internal tool, never shipped): `scan`, `list`, `restore`
      on image files; restore refuses a destination on the source.
- [x] Fuzz targets for every parser.
- [x] Benchmark: files found with names, byte-identical restores.

## Sprint 2: Deep scan and health badges

- [x] `ajian-formats`: JPEG, PNG, MP4/MOV, PDF, ZIP, with structural
      validation in pure Rust.
- [x] `ajian-formats`: HEIC as its own kind; DOCX, XLSX and PPTX, MOV, M4A
      and 3GP reported with their own extension.
- [x] `ajian-carve`: cluster-aligned signature search over free space,
      structure-following measurement, deduplication against filesystem items.
- [x] Bifragment gap carving for JPEG and MP4.
- [ ] `ajian-worker` with FFmpeg and libjpeg-turbo, worker pool, watchdog;
      sandbox on macOS and Windows.
- [ ] `ajian-verify`: health levels (structure, sample, full), badges with
      coverage, wrong-fragment detection (block discontinuities in JPEG,
      decode errors and frame counts in video), thumbnails.
- [x] Metadata from inside files the deep scan finds: EXIF in JPEG, MP4/MOV
      headers and device tags, PDF info; names derived from them; provenance
      on every name and date.
- [ ] The same for Office `core.xml` and for HEIC, and next to the
      filesystem's dates for files that still have a name.
- [ ] Embedded thumbnails attached to their parent; duplicates grouped by
      hash.
- [ ] Orphan directory data found by the deep scan (FAT and exFAT folder
      clusters) to rebuild folder trees after a quick format.
- [ ] Session indexes and FTS5; the filter language.
- [ ] Benchmark: intact photos and playable videos against PhotoRec on every
      scenario and on DFRWS 2006/2007.

## Sprint 3: Rawa Rontek: video

- [ ] MP4/MOV rebuild from `mdat`: H.264, H.265, AAC, PCM; new `moov`.
- [ ] Reference-file mode and device profiles as data files. First profiles:
      GoPro, DJI, Sony, Canon, iPhone, one common Android phone, one dashcam;
      samples come from owned devices or public sample footage with a
      compatible license.
- [ ] Container-guided reassembly when the index survives.
- [ ] De-interleaving of cameras that record two files at once.
- [ ] JPEG partial decode.
- [ ] Benchmark: videos that play to the end, before and after.

**Decision gate.** If the benchmark after sprints 2 and 3 does not show
clearly more intact photos and playable videos than PhotoRec, fix that
before building the app. It is the product.

## Sprint 4: NTFS and the Recycle Bin

- [x] NTFS: deleted MFT records with names and folders; MFT mirror.
- [ ] NTFS, remaining: deletion dates and names from `$UsnJrnl`; orphan MFT
      records after a format.
- [ ] Windows Recycle Bin (`$I` files: original path, deletion time).
- [ ] Chance estimator: medium, TRIM state, filesystem, free space.

## Sprint 5: Desktop app (private beta)

- [ ] **Spike, decision gate**: broker handoff on both platforms (`authopen`
      on macOS, UAC broker with handle duplication on Windows) reading a real
      SD card from an unprivileged Flutter app. If a platform cannot hand
      over a handle, it uses broker-served reads.
- [ ] Reading a drive directly on Windows: written, but switched off
      (`windowsDrivesOn`). CI runs its tests on Windows; nobody has tried it
      on a real PC with a card yet. Before it is turned on:
  - It is only offered from a signed install in a folder that only
    administrators can write to. The broker checks that it lies there and that
    the app is signed; a copy of the signed broker next to another `ajian.exe`
    is not served.
  - The `ajian-broker.exe` that is shipped has been looked at: the flag that
    loads libraries from the system folder only, the manifest, the C runtime
    built in, and nothing imported but system libraries.
  - A person has tried it on a real PC with a real card: scan, preview,
    restore, answering "No", swapping the card, pulling the reader out.
  - A failing stick is read to the end, and a scan goes on after the computer
    slept.
  - A standard user can use it with another person's administrator password.
  - Pressing the button again while the UAC question is open says so.
  - A destination on a mounted disk image is refused, also for virtual disks
    of other makers, which may call themselves SCSI or RAID and so pass for
    real hardware.
- [ ] `ajian-devices`: friendly names, medium (HDD, SSD, flash), removable,
      system disk, TRIM, SMART summary.
- [x] Flutter app shell: Riverpod, go_router, Indonesian and English, the
      type and colours from DESIGN.md.
- [ ] Pancasona: source, chance, types, live scan with first results inside
      a minute, results grid with paging from the session database, smart
      collections, folder tree and timeline, filters, preview (images,
      `media_kit` for video), provenance of names and dates, restore plan
      (intact only by default), restore with verification, summary and CSV
      report.
- [x] Rawa Rontek: drop an MP4 or MOV, add a healthy video when needed, save
      the repair as a new file, and say what is known and what is not. Pictures
      are not decoded yet, so there is no before and after.
- [ ] Sessions: list, resume, reopen.
- [ ] Long scans: keep the computer awake while a scan or restore runs,
      keep running in the menu bar or tray when the window is closed,
      checkpoint and pause on low battery, a notification when done.
- [ ] Diagnostics: error codes, the scrubbed local log, crash capture,
      "Laporkan masalah" saving a report file (sending comes in sprint 6).
- [ ] Packages: signed Windows installer, notarized DMG.
- [ ] Private beta with 20 to 50 real users and real broken cards.

## Sprint 6: Website and diagnostics

- [ ] Website: home, download, guides, privacy. Indonesian and English.
- [ ] Diagnostics endpoint, grouping by error code, staged updates.
- [ ] Opt-in usage statistics.

## Sprint 7: Launch of version 1

- [ ] Indonesia first: guides, technician and creator communities, campuses.
- [ ] English guides, winget, Homebrew cask, download sites.
- [ ] The public benchmark repository and write-up.

## After version 1 (1.x)

In the order that users ask for them:

- Disk imaging with retries and a bad-area map; "image first" for drives
  with SMART problems or read errors.
- HFS+ and APFS deleted-file recovery; macOS Trash (`.DS_Store` put-back
  location).
- Copies the system kept: Windows Volume Shadow Copies, APFS and Time Machine
  local snapshots, thumbnail caches (`thumbcache_*.db`, QuickLook).
- Lost-partition search (TestDisk territory).
- Raw camera formats, audio, archives; document and archive repair.
- More device profiles with every release.

## Version 2

- **Lebur Saketi.** Spike on NVMe Sanitize and Format and ATA Secure Erase
  on real drives (frozen state, what USB bridges pass); shred files,
  free-space wipe and TRIM, whole-device erase with verify; verification by
  recovery scan; signed JSON and PDF certificate; guardrails in the broker;
  erase tests in CI; an independent security review.
- **For technicians**: certificates under the shop's name, portable Windows
  build, condition report.
- **Cek kartu**: test for fake-capacity and failing cards and flash drives.
- **Lembu Sekilan**: protection before loss.
- **Linux**: udisks2 handoff, seccomp and Landlock sandbox, ext4 and Btrfs,
  AppImage, `.deb`, `.rpm`.

## Later

- E01 and AFF image formats.
- Ajian Live: a bootable USB stick for unbootable PCs and system-disk erasure.
