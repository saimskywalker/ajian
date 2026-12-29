# Ajian

Bring deleted files back from SD cards, flash drives and disk images. A free
and open source desktop app for macOS, Windows and Linux, with a recovery engine
written in Rust and an interface in Flutter, in Indonesian and English.

![The start screen: choose where the files were stored](docs/images/home.png)

| Results, with a health badge on every file | A file before it is restored |
|---|---|
| ![Results grid with folders and the restore plan](docs/images/results.png) | ![Preview with the source of every detail](docs/images/preview.png) |

The screenshots show the built-in demo with sample data.

> **Ajian is in early development.** There is no ready-made download yet, and
> parts of what the screenshots show are not connected to the engine yet (see
> [What works today](#what-works-today)). If the data matters, work on a copy
> of the card, and never save anything to the card itself.

## What makes it different

- **Health before restore.** Files are checked by their structure before you
  save them, so you do not restore thousands of files to find the few that
  open.
- **Files in pieces.** The deep scan follows a file's own structure instead
  of cutting from header to footer, and can put back photos and videos that
  were stored in fragments.
- **Names, folders and dates.** Taken from the filesystem where it still
  knows them. A JPEG photo, video or PDF found without a name gets one built
  from the date and camera, or the title, when the file records them. Each is
  shown with its source.
- **Only reads.** Ajian never writes to the source, and refuses to restore
  onto it.
- **Private.** Everything runs on your computer, without an account.
- **Measured.** A repeatable benchmark against PhotoRec is in
  [`bench/`](bench/README.md).

### Benchmark

Lost files that open after recovery, on twelve generated disk images
(December 2026, measured before the NTFS reader was added):

| | Lost files | PhotoRec 7.2 | Ajian |
|---|---|---|---|
| Deleted | 33 | 33 | 33 |
| Quick format | 54 | 54 | 54 |
| Fragmented | 30 | 0 | 21 |
| Two recordings at once | 6 | 0 | 2 |
| **All** | **123** | **87** | **110** |

These are generated images, not real cameras' cards. The method and its
limits are described in [`bench/README.md`](bench/README.md).

## What works today

| | State |
|---|---|
| Scan a disk image (`.img`, `.dd`, `.iso`, `.bin`, raw `.dmg`) and restore from it | Works on macOS; the Windows and Linux apps are built in CI but hardly tried |
| Deleted files on FAT12/16/32, exFAT and NTFS | Works |
| Deep scan for JPEG, PNG, HEIC, MP4, MOV, PDF, ZIP and Office files | Works |
| Copy a card or drive to an image first, then scan it (macOS) | Built, not yet tried on many real cards |
| Read a drive directly (macOS) | Built and tried with disk images, not yet on real cards |
| Preview | JPEG and PNG; video and documents not yet |
| **Rawa Rontek**: repair videos that will not play | MP4 and MOV that were cut off, often with a healthy video from the same camera; tried with generated videos only. Pictures are not decoded, so watch the result |
| **Lebur Saketi**: erase for good | Files and folders, hardly tried yet; drives and free space planned |

The three modes are named after an *ajian*, a spell of power in Javanese
legend. **Pancasona**, the one that recovers files, belongs to a warrior who
rises again each time their body touches the earth.

## Build it

You need [Flutter](https://docs.flutter.dev/get-started/install) 3.47.7 and
[Rust](https://rustup.rs); the build compiles the engine by itself.

```sh
cd app
flutter pub get
flutter run -d macos        # or -d windows, -d linux
```

On Ubuntu or Debian, first install `clang cmake ninja-build pkg-config libgtk-3-dev`.

To look around with sample data and no disk:

```sh
flutter run -d macos --dart-define=AJIAN_DEMO=true
```

Tests:

```sh
cd engine && cargo test --workspace
cd app && flutter test
```

## Layout

```
engine/   Rust workspace: disk images, filesystems, deep scan, restore
app/      Flutter desktop app
bench/    scenario images and the benchmark
docs/     product, architecture, plan and design
```

More: [product](docs/PRD.md), [architecture](docs/ARCHITECTURE.md),
[plan](docs/PLAN.md), [design](docs/DESIGN.md).

## Contributing

Bug reports and pull requests are welcome; start with
[CONTRIBUTING.md](CONTRIBUTING.md). Please never attach a real disk image or
recovered files to an issue: they hold private data. Security problems go
through [SECURITY.md](SECURITY.md).

## License

[GPL-3.0-or-later](LICENSE). You may use, change and share Ajian; a version
you distribute must stay open under the same license. The fonts in
`app/assets/fonts/` are under the SIL Open Font License.
