# Architecture

What Ajian must do is in [PRD.md](PRD.md); the order it is built in is in
[PLAN.md](PLAN.md).

Version 1 targets Windows and macOS and covers recovery and video repair
(PRD, section 6). The Linux and Lebur Saketi parts of this document describe
version 2 and stay here so the design does not paint itself into a corner.

## Goals that shape the design

1. **The disk is hostile input.** A USB stick can be crafted to exploit a
   parser. Nothing that parses disk data runs with administrator rights.
2. **The source is read-only.** No code path in recovery can open a source
   for writing.
3. **Long jobs survive.** A deep scan of a 4 TB drive takes hours. A crash,
   a closed window or a reboot loses at most a few seconds of work.
4. **One engine.** The desktop app, the tests and the benchmark run the same
   Rust code.
5. **A bad file never takes the app down.** Decoders written in C (FFmpeg and
   friends) run in separate, sandboxed processes.

## Processes

```mermaid
flowchart LR
    subgraph User["Runs as the user"]
        UI["Flutter app<br/>(app/)"]
        CORE["ajian-core<br/>in-process via a C ABI<br/>scan, carve, repair, sessions"]
        W1["ajian-worker<br/>(sandboxed)"]
        W2["ajian-worker<br/>(sandboxed)"]
        UI <--> CORE
        CORE <-- "framed messages<br/>over stdin/stdout" --> W1
        CORE <--> W2
    end

    subgraph Priv["Runs with administrator rights"]
        BR["ajian-broker<br/>small, parses nothing"]
    end

    DEV[("Disk, card,<br/>or disk image")]

    CORE -- "1. open /dev/disk2 read-only" --> BR
    BR -- "2. read-only handle" --> CORE
    BR -. "erase plans only" .-> DEV
    CORE -- "3. reads with the handle" --> DEV
```

### ajian-broker: the only privileged part

The broker does as little as possible, so that it is easy to audit:

- **Open a device read-only and hand the open handle to the engine.** The
  engine then reads at full speed in its own unprivileged process. The broker
  never reads or parses disk contents itself.
- **Run an erase plan** (Lebur Saketi): a small, typed request naming the
  device by serial number and size, the method and the range. The broker
  checks it again on its own before doing anything: the device still has that
  serial and size, it is not the system or boot disk, no volume on it is
  mounted, and the plan carries the confirmation the user typed.
- **List storage devices** with details that need privileges (SMART health,
  TRIM support, sanitize capabilities).

It accepts requests only from the Ajian app: on Unix it checks the peer's
credentials on the socket. On macOS and Windows it will also check the code
signature of the calling binary; that is planned and not there yet.

How the broker gets its rights, per platform:

| Platform | Read access | Erase |
|---|---|---|
| Linux | udisks2 `OpenForBackup` over D-Bus returns a read-only file descriptor after a polkit prompt; no root process at all. Fallback: `pkexec ajian-broker`. | `pkexec ajian-broker` with a polkit policy shipped in the package. |
| macOS | `/usr/libexec/authopen` opens the device after an administrator prompt and passes the descriptor back over a socket, as disk imaging tools do. No helper installed. | Privileged helper registered with `SMAppService`, installed on first use of Lebur Saketi. |
| Windows | `ajian-broker.exe`, started with a UAC prompt (`ShellExecuteEx` with `runas`) for one drive: it opens `\\.\PhysicalDriveN` read-only, duplicates the handle into the app process and ends. | Same broker. |

On Unix, descriptors are passed with `SCM_RIGHTS`. Where passing a handle is
not practical, the broker serves read requests over the socket instead; the
engine does not see the difference, because both sit behind the same
`ReadAt` trait.

**On Windows** the broker's whole input is its command line: the drive's
number, and the process number and start time of the app. Its whole output is
its exit code: the handle's value in the app process, or a refusal. There is
no pipe, so nothing to squat on, listen to or impersonate through. The broker
gives a handle only to the `ajian.exe` that lies next to it and started at
that very moment, and only to an external drive. The app takes the handle
only once Windows confirms that it is that drive and can only read. The exit
code alone is of no use to another process: the handle exists in the app only.
Not covered: a program of the same user that opens the app's process, takes it
over or copies the handle out of it, since Windows has no border between
programs of one user; and a program that replaced the two in a folder the user
can write to, or that copied the broker next to an `ajian.exe` of its own.
Signing alone does not close this: a copied broker keeps its signature. The
feature may therefore only be offered from a signed install in a folder that
only administrators can write to, with a broker that refuses to run anywhere
else and serves only a signed app. None of that is built; [PLAN.md](PLAN.md)
lists it among what must be true before the feature is turned on.

**A changed card** is noticed by the number of card changes the system counts.
A failing stick that starts anew and a computer that slept probably raise it
too, so a new number is a suspicion: the size and some remembered sectors are
compared, and any difference ends the scan (`ajian-ffi/src/watch.rs` says
which way it errs).

### ajian-core: the engine

A Rust library, loaded into the Flutter app through `ajian-ffi` and
`dart:ffi`, and linked into the internal test tool and the benchmark. Pure
Rust apart from SQLite, which the session store builds in; no other C
dependencies, so
memory safety covers all disk parsing. Every entry point from the UI catches
panics and turns them into errors.

### ajian-worker: decoders in a sandbox

Checking whether a file really decodes, making thumbnails and some repairs
need mature decoders written in C: FFmpeg (video and audio), libjpeg-turbo,
libheif, LibRaw, PDFium. These run in a pool of worker processes that receive
bytes and return results over framed messages on stdin and stdout.

- A crash or a hang (watchdog timeout) costs one file: it is marked as
  "could not check", the worker is restarted and the scan goes on.
- Workers have no access to the disk, the network or the user's files.
  Linux: seccomp and Landlock. macOS: `sandbox_init` profile with no file or
  network access. Windows: restricted token and low integrity level, job
  object with memory limits.
- Workers get their input bytes from the engine, never a path or a handle.

## Rust workspace

```
engine/
├─ ajian-io        ReadAt trait; devices, image files, read cache, bad-area map
├─ ajian-devices   enumerate drives per OS; friendly names, medium, TRIM, SMART
├─ ajian-part      MBR, GPT, APM; search for lost partitions
├─ ajian-fs        fat, exfat, ntfs, ext4, hfsplus, apfs, btrfs (deleted entries)
├─ ajian-formats   one module per file format: detect, measure, validate
├─ ajian-carve     Pancasona deep scan: carving with fragment reassembly
├─ ajian-shadow    Recycle Bin, Trash, VSS, APFS/Time Machine, Btrfs, thumbcache
├─ ajian-verify    health badges; schedules ajian-worker jobs
├─ ajian-repair    Rawa Rontek: MP4/MOV rebuild, de-interleave, JPEG, ZIP, PDF
├─ ajian-erase     Lebur Saketi: plans, overwrite, TRIM, sanitize, verify
├─ ajian-session   session store (SQLite), checkpoints, resume
├─ ajian-core      API used by the app and the internal tool
├─ ajian-ffi       C ABI for the app: JSON requests, jobs, previews
├─ ajian-dev       internal command for tests and the benchmark; never shipped
├─ ajian-broker    privileged helper (binary); so far read access on Windows
└─ ajian-worker    sandboxed decoder (binary; links the C libraries)
```

Only `ajian-worker` links C decoders. Only `ajian-broker` and `ajian-erase`
can write to a device, and `ajian-erase` can only do so through the broker.
The core crates are `#![forbid(unsafe_code)]`; `ajian-io`, `ajian-devices`,
`ajian-ffi`, `ajian-erase` (Windows only), `ajian-broker` and `ajian-worker`
need `unsafe` for OS calls and FFI and keep it in small, documented modules.

## Data model

A **source** is anything that implements `ReadAt` (a device handle, an image
file, a shadow copy, a snapshot). It is identified by model, serial number,
size and a hash of a few fixed sectors, so a session can tell whether it is
looking at the same drive next time.

A **found item** never holds file contents. It is a recipe for reading them:

```text
FoundItem {
    id, session_id,
    origin:   Filesystem { fs, entry_id } | Carved | Shadow { kind, snapshot } ,
    name:     Option<Sourced<String>>,
    path:     Option<Sourced<String>>,
    kind:     Photo | Video | Audio | Document | Archive | Other,
    format:   "jpeg", "mp4", ...        // detected from contents
    ext:      Option<String>,           // from the name; may disagree with format
    size,
    extents:  Vec<(source_offset, length)>,   // in order; one per fragment
    times:    { created, modified, accessed, deleted, taken }: Option<Sourced<Time>>
    media:    { device, resolution, duration, codec, gps: bool, ... }
    parent:   Option<FoundItemId>,      // embedded thumbnails point to their file
    sha256:   Option<Hash>,             // for duplicates, once read
    health:   Unknown | Intact | Partial { coverage, detail }
            | Repairable { plan } | Broken
    health_level: Structure | Sample | Full,
    repair:   Option<RepairPlan>,  // how Rawa Rontek would rebuild it
}

Sourced<T> {
    value: T,
    from:  Filesystem | Journal | RecycleBin | Trash | Snapshot
         | Embedded { field }       // EXIF, mvhd, core.xml, ...
         | Derived,                 // built by Ajian, e.g. a name from EXIF
    confidence: Exact | Likely | Guess,
}
```

Every name, path and date carries where it came from, so the UI can show it
and never presents a guess as a fact. A file can hold several candidates (a
date from the filesystem and another from EXIF); the session keeps all of
them and picks one for display by a fixed order of trust.

Restoring copies the extents to a new file; a repair runs its plan over the
extents and writes a new file. Thumbnails are cached in the session folder.

The session database indexes every field the filters use (dates, kind,
extension, size, health, folder, device), with an FTS5 index on names and
paths, so a filter over a million items answers in milliseconds. The text
search bar is parsed into the same query.

A session is one SQLite database (WAL mode) plus a thumbnail folder, under
the app's data directory. The scan checkpoints its position and its open
carving candidates every few seconds, so it resumes where it stopped.

## Pancasona scan pipeline

```mermaid
flowchart TB
    S["Source (ReadAt)"] --> P["Partitions<br/>tables + lost-partition search"]
    P --> F["Filesystems<br/>deleted entries with names and extents"]
    P --> SH["Shadow sources<br/>Recycle Bin, VSS, snapshots, thumbcache"]
    F --> M["Allocation map:<br/>what is free"]
    M --> C["Deep scan of free space<br/>sequential reads, parallel analysis"]
    C --> D["Deduplicate against filesystem items"]
    F --> D
    SH --> D
    D --> V["Verify: decode in workers,<br/>health badge, thumbnail"]
    V --> R["Results stream to the UI"]
```

1. **Partitions and filesystems first.** These take seconds to minutes and
   give the best results: names, folders, dates and exact fragments. Results
   appear in the UI right away.
2. **Deep scan.** Reads the free space (or the whole disk, in expert mode) in
   order, in large blocks (4 to 16 MiB), and spreads analysis over all cores.
   Reading in order is what keeps a slow card or a failing drive usable.
3. **Cluster alignment.** Files start at the start of a cluster. When the
   filesystem's cluster size is known (or guessed from the data), headers are
   only looked for at cluster boundaries. This is faster and cuts false
   positives.
4. **Deduplicate.** A carved file whose extents match a filesystem item is
   merged into it; the filesystem item wins because it has a name.
5. **Verify** in the background, with files the user is looking at first.

### Format modules

Each format is a module that implements one trait:

```rust
trait Format {
    /// Signatures to look for, with the offset they appear at.
    fn signatures(&self) -> &[Signature];
    /// Given the start of a candidate, read its structure and say how long
    /// the file is, where it is uncertain, or that it is not this format.
    fn measure(&self, r: &mut dyn ExtentReader) -> Measure;
    /// Cheap structural check of one block as a continuation of the file
    /// (used to find the next fragment).
    fn continues(&self, state: &ParseState, block: &[u8]) -> Confidence;
}
```

Structural checks (markers, box sizes, chunk checksums, central directories)
are pure Rust in the engine. Full decoding is the worker's job. Signature
search over a block uses Aho-Corasick over all registered signatures at once.

### Fragments and interleaving

Classic carving reads from a header to a footer or a maximum size, which
breaks as soon as a file is not in one piece. Ajian follows the file's own
structure instead:

- **Bifragment gap carving** (Garfinkel, DFRWS 2007): when the structure
  breaks at some cluster, search the following free clusters for the one
  where it continues, using `continues()` and, when needed, a decode in a
  worker.
- **Container-guided reassembly**: when an MP4's index survives, its sample
  table gives the size and order of every frame. The engine looks for those
  frames in free clusters and builds the extent list from them.
- **Stream de-interleaving**: cameras that write two files at once alternate
  clusters between them. Following the H.264/H.265 NAL unit stream (sizes,
  sequence of frame types, timestamps) separates them.

## Rawa Rontek: video rebuild

For an MP4 or MOV without a usable index:

1. Find the `mdat` data and walk it as length-prefixed NAL units (H.264 and
   H.265) and audio frames (AAC with ADTS or raw, PCM).
2. Tell video from audio and find frame boundaries. Parameter sets (SPS, PPS,
   VPS) come from the file itself if present, from a device profile, or from
   a reference video.
3. Build a new `moov` (sample sizes, chunk offsets, sync samples, durations)
   and write a new file; the original is never modified.
4. Decode the result in a worker to set its health badge.

`ajian-repair` does steps 1 to 3 with a reference video, and never decodes:

- A video frame is recognised by its NAL unit lengths, its slice headers read
  to the end with the reference's parameter sets, and the byte stream rules.
  Display order comes from the picture order count, so B-frames get a `ctts`.
- AAC in an MP4 has no frame markers. A frame's end is found by reading its
  syntax to the last bit, Huffman codes included, without computing sound.
  Uncompressed sound is what lies between two frames, only where the space is
  exactly as long as one in the reference; the last stretch, which has no
  frame after it, is taken with a remark in the report.
- Before anything is repaired, the first 64 MiB of the reference are searched
  as if it had no index, and what is found is compared with its index. Sound
  that is not found again is reported as not found; video that is not found
  again makes the reference unusable; small differences are in the report.
- The search also learns what lies between the frames of the reference: how
  much sound, and how many bytes of other tracks. Anything else in the
  recording is left out and reported as damage or as a doubt. Frame numbers or
  a display order with holes, where the reference has none, count as damage
  too, and sound that runs ahead of the picture or behind it is reported.
- Where reordering alone makes the picture of the reference start late, the new
  file keeps that delay. Whatever else sets the start apart, such as an empty
  edit, is not in the media, so it is reported.
- A recording that still has its index (cut-off download, `mdat` size never
  written) needs no reference: the index is cut to the media that is there.
  H.264, H.265 and AAC frames are checked first. Other video is only looked at
  for space that was never written, and other sound not at all; the report
  says so, also when the file is whole. An index that does not fit is not used.
  One that fits only the start gives way to a rebuild when that gives more
  frames and more seconds of picture and sound together, by at least a tenth
  if times have to be guessed. Otherwise the part behind counts as damage, and
  the report says why a reference that was given did not help.
- The new file has a name that ends in `.part` until it has passed its check.
- Nothing is decoded, so damage inside a frame that leaves its form intact is
  not seen (step 4).
- A picture that comes with its own parameter set and can only be read with
  that, for example because it has another size, speaks against the reference.
  It may also be left over from an older recording, so the recording is divided
  into parts. A part ends at damage, at a picture that speaks against the
  reference, and at a key frame that comes without one. The reference is
  refused for this only when no set in the recording says the same as its own,
  and either every part with frames starts with such a picture, or the first
  part does, there are at least two such pictures, and more than three quarters
  of all frames lie in such parts. In every other case the file is written, and
  the report says `SettingsDisputed` instead of `SettingsNotConfirmed`: parts of
  the recording contradict the reference, so the picture may be wrong. The app
  says this next to the title, does not state the picture size as a fact, and
  offers to try another healthy video.
- A recording of another size that has its sets only before its first key frame
  looks the same as a good one behind the remains of an older one. It is written
  with that warning, however many key frames it has.
- Between the frames may lie data whose size changes all the time, such as
  measurements or sound of a kind that is not known. A gap of that kind may hide
  where an older recording ends. The frames behind it then count against the
  reference only when at least three pictures speak against it, at regular
  distances: up to three distances must all be within an eighth of the middle
  one, and of more than three at least two thirds. So a recording of another
  size may only get the warning when it has few key frames, or when it is
  damaged.
- A good recording without a set that agrees with the reference can still be
  refused for what is left of an older one at its start, in three cases. The
  leftovers end exactly where one of its frames ends, or before a gap or sound
  just like the reference's, and no key frame of its own follows. Or they have
  three or more key frames at regular distances, the edge is hidden by data
  whose size changes, and hardly more than one such distance of its own frames
  follows. Or they have two or more key frames and make up more than three
  quarters of all frames.
- What the media cannot prove is listed in the report. The main one: H.264
  and H.265 files that keep their parameter sets only in the index do not say
  their picture size, so a reference with another size may go unnoticed until
  a frame is decoded (step 4).

Device profiles are data files in the repository (codec, parameter sets,
audio layout, how the device lays out `mdat`), so adding a camera is a pull
request with a sample, not code.

## Lebur Saketi: erase

**Files and folders** the user can delete themselves need no broker.
`ajian-erase` does it in two steps in the app's own process: `plan` lists
what would go, what is left alone and why, and what could survive, and
touches nothing; `erase` acts on that plan only, after the plan's phrase was
typed (the number of items and a code made from their paths, sizes and
dates). A folder is opened one path part at a time, and no part may be a link
or junction; the guard judges the folders that were really opened. Every file
is opened inside its open folder and compared with the plan (volume, file
number, size, dates, number of names) through the open handle before the first
byte is written. A file with other names (hard links) is always left alone. Each file gets its own
answer: overwritten, overwritten but old contents may remain (with the
reasons), only deleted, or still there. Filesystem roots, mount points, home
and system folders and the app's own data are refused.

The app drives this through `ajian-ffi` (`erase_plan`, `erase_start`,
`erase_stop`). The plan stays inside the library as a job and is acted on once;
no path crosses the boundary again, so only what the plan lists can be erased.

Not tried yet: files kept by OneDrive or a service like it. By Microsoft's
description they are ordinary files with a mark, and are treated so; files
that are only in the cloud are left alone.

For **drives and free space**, an erase is a **plan** built in the engine and executed by the broker:

```text
ErasePlan {
    device: { serial, model, size },
    scope:  Files(list) | FreeSpace(volume) | WholeDevice,
    method: Overwrite { passes, pattern } | Trim | NvmeSanitize { action }
          | NvmeFormatCryptoErase | AtaSecureErase { enhanced },
    verify: SampleRead | FullRead | RecoveryScan,
    confirmation: String,   // what the user typed
}
```

- **Methods per medium** follow the PRD table. Whole-device methods use the
  drive's own commands where the platform allows: Linux
  (`NVME_IOCTL_ADMIN_CMD`, and SG_IO for ATA), Windows
  (`IOCTL_STORAGE_REINITIALIZE_MEDIA` for NVMe sanitize,
  `IOCTL_ATA_PASS_THROUGH` for ATA; to be confirmed in the version 2 spike).
  Where the command is blocked (an ATA drive in "frozen" state, a USB bridge
  that does not pass the command, macOS without a public API), the app says
  so and offers an overwrite or the bootable USB.
- **Files** on SSDs: delete, then TRIM the freed ranges (Linux `FITRIM`,
  Windows retrim as `defrag /L` does; on macOS, TRIM on delete when the
  system has it enabled).
- **Copies**: shadow copies and snapshots that contain the shredded files are
  listed for the user to delete with them; thumbnail cache entries are
  removed.
- **Verify by recovery**: `ajian-core` scans the erased area with Pancasona
  and the result goes into the certificate.
- **Certificate**: JSON signed with an Ed25519 key generated per
  installation, plus a PDF rendering of it.

## Desktop app (Flutter)

- `app/` in this repository; same conventions as Pundia: Riverpod for state,
  go_router, feature-first folders, Plus Jakarta Sans, Indonesian and English
  from the start (`flutter_localizations`, ARB files).
- **Engine calls** go through `ajian-ffi`: three C functions (`ajian_call`,
  `ajian_preview`, `ajian_free`) and JSON requests and answers, used from
  Dart with `dart:ffi`. No code generator and no generated files, and the
  Windows build stays one CMake target. Long operations (scan, restore) run
  on threads of their own as jobs; the Dart engine asks a job for its state
  four times a second and turns that into a `Stream`, so the screens see
  streams and never poll. Found items go into the session file in batches,
  so results page while the scan runs. `unsafe` is allowed in one module of
  `ajian-ffi` only, the one that touches C pointers.
- **Large result sets** (hundreds of thousands of files) are never loaded
  into Dart. The grid asks the session database for pages by filter and sort
  order, and thumbnails are loaded on demand.
- **Preview**: always rendered by `ajian-worker`, never by handing the app
  the file's bytes. Pictures and video are returned in memory; video plays in
  `media_kit` from an in-memory stream, with no file written. A video too
  large for memory is cached encrypted with a key held only in memory,
  deleted when the preview closes. See [DESIGN.md](DESIGN.md), section 5.
- **Long scans**: while a scan or restore runs the app holds a power
  assertion so the computer does not go to sleep (`IOPMAssertion` on macOS,
  `SetThreadExecutionState` on Windows), released the moment the work ends or
  pauses. The screen may still turn off. Closing the window does not stop
  the work: the app stays in the menu bar or tray and says so once. Closing a
  laptop lid still puts it to sleep, which no app can prevent reliably; the
  session checkpoint makes that a pause, not a loss. On battery the scan
  checkpoints and pauses at 10 percent.
- **Visual identity**: one colour per ajian. Pancasona earth green, Rawa
  Rontek gold, Lebur Saketi ember red. Subtle batik or wayang-inspired motifs
  on the home screen; plain and calm everywhere else.

### Screens

```mermaid
flowchart LR
    H["Home:<br/>three ajian"] --> P1["Choose source"]
    P1 --> P2["Chance + what to look for"]
    P2 --> P3["Scan<br/>(live results)"]
    P3 --> P4["Results<br/>grid, filters, preview"]
    P4 --> P5["Save to another disk"]
    P5 --> P6["Summary"]
    H --> RR["Rawa Rontek:<br/>drop a file"] --> RR2["Before / after"] --> P5
    H --> LS1["Lebur Saketi:<br/>what to erase"] --> LS2["Method + honesty notes"]
    LS2 --> LS3["Type the drive name,<br/>countdown"] --> LS4["Erase + verify"] --> LS5["Certificate"]
    H --> SES["Saved sessions"] --> P4
```

## Internal tool

`ajian-dev` drives the engine for development, scripts and the benchmark. It
is not a product and is not shipped with the app:

```text
ajian devices                       list drives with medium, TRIM, health
ajian image  /dev/sdb card.img      copy a drive to an image, with a bad-area map
ajian scan   card.img -o session/   Pancasona; --deep, --types photo,video
ajian list   session/ --health intact
ajian restore session/ --to ~/Recovered --only intact
ajian repair broken.mp4 --reference good.mp4 -o fixed.mp4
ajian erase  /dev/sdb --method nvme-sanitize --verify recovery-scan
```

## Testing

- **Unit and property tests** for every parser and format module.
- **Fuzzing**: every filesystem parser and format module has a `cargo-fuzz`
  target, run in CI on every pull request for a short time and nightly for
  longer. Disk data is attacker-controlled, so this is not optional.
- **Scenario images**: scripts in `bench/scenarios/` build disk images on
  Linux (loop devices, `mkfs.vfat`, `mkfs.exfat`, `mkntfs`, `mkfs.ext4`),
  write known files, delete some, force fragmentation and interleaving,
  quick-format, and record the ground truth (SHA-256 of every original).
- **Benchmark**: `bench/` runs Ajian and the comparison tools over public
  datasets and the scenario images, and writes a results table (see PRD
  section 12).
- **Erase tests**: every method on every scenario image, followed by a
  recovery scan by Ajian and PhotoRec that must find nothing.
- **Platform tests**: device enumeration and broker handoff on real Windows,
  macOS and Linux runners, against image-backed virtual disks (VHD, `hdiutil`
  attached images, loop devices).

## Distribution

| Platform | Format | Signing |
|---|---|---|
| Windows | Installer (MSI or Inno Setup), portable ZIP, winget, Microsoft Store | Azure Trusted Signing |
| macOS | DMG, universal binary, Homebrew cask | Developer ID, notarized, hardened runtime |
| Linux (version 2) | AppImage, `.deb`, `.rpm` | GPG-signed checksums |

Updates: an opt-in check against the website that shows a notice; no silent
downloads.

## Diagnostics

Bugs will happen on disks and files we have never seen. The app must make
them easy to report without breaking the privacy promise.

- **Error codes.** Every failure the user can see has a stable code
  (`AJN-1042`), a plain sentence and a next step. Issues can be
  searched by code.
- **Local log.** Structured, rotating (7 days or 20 MB) in the app's data
  folder: events, app and OS version, device model, medium and filesystem,
  sizes, timings, error codes, stack traces. File names and paths are
  replaced by short hashes when the line is written (`<path:3f9a>`), so the
  log is safe to send as it is.
- **Crashes.** Rust panics are caught at the FFI boundary and logged with a
  backtrace. A worker crash is recorded with the format and decoder, and the
  file is marked "could not check". Flutter errors go through
  `FlutterError.onError` and `PlatformDispatcher.onError`. Native crashes
  leave a minidump; at the next start the app says "Ajian tertutup
  tiba-tiba. Kirim laporan?".
- **Sending.** "Laporkan masalah" in the menu and on every error dialog
  shows exactly what will be sent (the log, versions, a hardware summary,
  session statistics, an optional note and screenshot). Nothing leaves
  without "Kirim". Automatic crash reports are a setting, off by default,
  offered once after the first crash. The user gets a report id (`R-7K2Q`)
  to quote in an email.
- **A problem file.** For a video that will not repair, the user may attach
  the file itself, one file at a time, with a clear question. This is how
  device profiles improve.
- **Server.** `POST /v1/diagnostics` stores the report with the app
  version and platform, and groups reports by error code and stack
  fingerprint (a Sentry-compatible service such as GlitchTip, self-hosted).
  Kept 90 days.
- **Releases.** Updates roll out in stages through the update check (10
  percent, then everyone), and a version can be marked bad so that its
  users are told to update.

## Licensing

Ajian is open source under GPL-3.0-or-later. We learn from PhotoRec, TestDisk
and untrunc and from the format specifications, and write our own code.

Dependencies must be compatible with the GPL: Flutter (BSD), `serde` and `serde_json`
(MIT or Apache-2.0), `media_kit` (MIT) with libmpv (LGPL-2.1+ build), FFmpeg (LGPL build,
decoders only, linked dynamically), libjpeg-turbo (BSD-style), LibRaw
(LGPL-2.1 or CDDL-1.0), PDFium (BSD-3-Clause and Apache-2.0). `cargo-deny`
checks every Rust dependency's license in CI.
