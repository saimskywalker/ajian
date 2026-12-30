# Product requirements

Status: draft. Technical design lives in
[ARCHITECTURE.md](ARCHITECTURE.md), delivery order in [PLAN.md](PLAN.md). This
document says what Ajian must do and for whom; it does not repeat how.

## 1. Summary

Ajian is a desktop app for Windows and macOS that brings deleted files back
and repairs photos and videos that will not open. Later versions erase files
so that no tool, including Ajian itself, can bring them back, and add Linux.
It is built for people who have never heard of a sector, with an expert mode
for technicians. Ajian is one app: there is no command-line edition.

It has three modes, each named after an *ajian* (a spell of power) from
Javanese legend:

| Mode | Ajian | The legend | What it does |
|---|---|---|---|
| Recover | **Pancasona** | Whoever holds it rises again each time their body touches the earth. | Finds deleted and lost files on a disk, card or disk image and restores them. |
| Repair | **Rawa Rontek** | Severed parts of the body find each other and join again. | Reassembles fragmented files and rebuilds photos and videos that will not open. |
| Erase | **Lebur Saketi** | Destroys whatever it strikes, leaving nothing. | Shreds files, wipes free space and erases whole drives, then proves nothing is left. |

The UI always shows the plain label first ("Recover", "Pulihkan") and the
ajian as its title, so nobody has to know the legend to use the app.

Version 1 is Pancasona with Rawa Rontek's video repair built in. Lebur
Saketi comes in version 2 (section 6).

Ajian is free and open source (GPL-3.0-or-later). There is no paid edition,
no account and no limit on what is scanned, previewed or restored.

How the app looks and behaves: [DESIGN.md](DESIGN.md).

## 2. Problem

Free and open-source tools recover a lot, but people give up on them, and the
commercial tools charge at the worst possible moment.

| Pain | What happens today |
|---|---|
| Recovered files do not open | Carvers such as PhotoRec assume a file sits in one piece on disk. Videos from cameras and drones are often fragmented or interleaved, so the output plays for two seconds or not at all. |
| No way to tell good from bad | A scan returns 40,000 files named `f1234567.jpg`. The user restores all of them and then opens them one by one. |
| Names, folders and dates are lost | Signature carving ignores the filesystem, so a recovered document has no name, no folder and no date. With old files there is no way to find "the photos from last August" or "what I deleted yesterday". |
| Restoring is a gamble | The user waits hours to restore thousands of photos and videos, then finds most of them do not open. |
| Videos without an index | An MP4 or MOV whose recording was cut off has its data but no index (`moov`), so no player opens it. Free repair tools exist but are command-line only and need a reference file. |
| Text interfaces | TestDisk and PhotoRec are powerful but hard for a layperson; one wrong choice writes to the wrong disk. |
| Shredding that does not shred | File shredders overwrite a file on an SSD and report success, while copies live on in snapshots, shadow copies, thumbnails and in flash blocks the overwrite never reached. |
| SSD expectations | Nobody tells the user that on an SSD with TRIM the deleted data is usually gone for good, and where else a copy may still exist. |

## 3. Who it is for

1. **The panicking user.** Deleted wedding photos from an SD card, formatted
   the wrong flash drive, emptied the Recycle Bin. Has never used a recovery
   tool. Needs a wizard, plain words, an honest chance and no risk of making
   it worse.
2. **The creator.** Camera, drone, dashcam or phone footage that will not play
   after a card error or a battery that died while recording. Needs video
   repair that works without understanding codecs.
3. **The technician.** Computer service shops (*tukang servis*), IT staff,
   data recovery freelancers. Needs disk images, a portable build on a USB
   stick, reports and erase certificates for customers (version 2).
4. **The person passing on a device.** Selling a laptop, returning an office
   PC, throwing away a drive. Needs erasure that is honest about what it can
   guarantee on that kind of drive.

## 4. Principles

These decide every trade-off. A feature that breaks one does not ship.

1. **Do no harm.** Ajian never writes to the disk it is recovering from.
   Restored files can only be saved to another disk. A disk that looks like it
   is failing is copied to an image first. Erasing needs the user to confirm
   the exact drive by name, and the system disk cannot be erased while it is
   running.
2. **Honest about the odds.** Before a scan, Ajian says how good the chances
   are on this kind of medium and why. After a scan, every file has a health
   badge from an actual decode, not a guess. Erasure says what it guarantees
   and what it does not.
3. **See before you restore.** The health check, every file's details and a
   preview come before anything is written, so nobody waits hours to save
   files that do not open.
4. **Private.** Everything runs on the user's machine. No upload of files,
   names or paths, ever. No account. The only network use is
   an opt-in update check, a report the user chooses to send, and usage
   statistics (counts only) that stay off unless the user turns them on.
5. **Plain language.** No sectors, clusters or inodes in the default view.
   Indonesian and English from the first release.
6. **Proven, not claimed.** Quality is measured on public datasets against
   other tools, and the numbers are published (see section 12).

## 5. What makes Ajian different

Every recovery tool promises to "recover everything". Ajian competes on what
happens after the scan: whether the files open, whether they can be found,
and whether the user was treated fairly.

| | Ajian | Most other tools | Version |
|---|---|---|---|
| **Health from a real decode** | Every file is decoded and marked intact, partial, repairable or broken before anything is restored | A preview for some files, a guessed "chance" for the rest | 1 |
| **Videos that play** | Fragmented and interleaved recordings are reassembled; cut-off MP4 and MOV get a new index from device profiles | Carving from header to footer; video repair is often a separate product | 1 |
| **Names, folders and dates** | From the filesystem, journals, the Recycle Bin and the file's own metadata, each with its source | `f1234567.jpg`, dated today, for anything carved | 1 |
| **First results in a minute** | The filesystem pass runs first and results stream in. Target: first files on screen within 60 seconds on a 64 GB card | Wait for the scan to end | 1 |
| **Found the way people remember** | Smart collections: by event ("17 Agu 2024 · 212 foto"), by camera or phone, WhatsApp media, screenshots, documents by title | A list by file type | 1 |
| **Restores that are proven** | Every restored file is hashed and opened again after writing; the report lists each one | "Done" | 1 |
| **Free and open source** | No account, no limits, code anyone can read | $70 to $150, usually renewing | 1 |
| **Local** | Indonesian first | English | 1 |
| **Honest odds** | Says when an SSD has wiped the data and where copies may remain | Scan anyway | 1 |
| **Public benchmark** | Method, datasets and results published and repeatable | Claims | 1 |
| **Erasure that is proven** | Lebur Saketi uses the right method for the medium and verifies with a recovery scan; certificate | Overwrite and report success | 2 |
| **Cek kartu** | A free test for fake-capacity and failing SD cards and flash drives, before they hold anything important | Separate tools | 2 |
| **Lembu Sekilan: protection before loss** | Named after the ajian that keeps every blow a hand-span away. Keeps a small record of names, folders and locations on chosen drives, so a later recovery is close to complete | Disk Drill has Recovery Vault | 2 |
| **Condition report for technicians** | A report with thumbnails and health counts to show a customer before the job | | 2 |

The first three rows are the product. If the benchmark does not show them
clearly ahead of PhotoRec and the paid tools, nothing else in this table
matters.

## 6. Versions and scope

Version 1 does one thing well: bring files back on Windows and macOS.

| | Version 1 | After version 1 (1.x) | Version 2 | Later |
|---|---|---|---|---|
| **Platforms** | Windows 10 and 11, macOS 13 and newer | | Linux | |
| **Sources** | SD cards, flash drives, external drives, internal hard drives, disk images (`.img`, `.dd`) | Failing drives (image first), internal SSD copies: Volume Shadow Copies, APFS and Time Machine snapshots, thumbnail caches | | Bootable Ajian Live USB, `.E01` |
| **Filesystems** (deleted entries with names) | FAT32, exFAT, NTFS, Windows Recycle Bin | HFS+, APFS, macOS Trash, lost partition tables | ext4, Btrfs | |
| **Deep scan** | Any disk, whatever the filesystem; formatted cards and drives; folders rebuilt from orphan directory data | | | |
| **File kinds** | Photos (JPEG, HEIC, PNG), videos (MP4, MOV), documents (DOCX, XLSX, PPTX, PDF) | Raw camera files, audio, archives | | |
| **Rawa Rontek** | MP4 and MOV rebuild, de-interleaving, fragments, partial JPEG | Documents and archives, raw files | | |
| **Lebur Saketi** | | | Shred, free-space wipe, whole-drive erase, certificate | |
| **Extras** | Smart collections, verified restore, sessions | | Cek kartu, Lembu Sekilan, condition report | |

Of Lebur Saketi, erasing files and folders is in the app already; free space,
drives and the certificate come with version 2. Sections 8 and 9 describe the whole product; this table says when each part arrives.

## 7. Pancasona: recover

### What the user does

1. **Choose where the files were.** Drives are shown as the user knows them:
   "SD card, SanDisk, 64 GB", "External drive, WD, 1 TB", "This PC (C:)",
   with a badge for the medium (HDD, SSD, flash) and a warning when the drive
   reports health problems. Disk images (`.img`, `.dd`, `.iso`, later `.E01`)
   can be opened too.
2. **See the chance before scanning.** For example: "SD card, files deleted:
   good chance" or "Internal SSD with TRIM on: deleted files are usually wiped
   by the drive itself. Ajian will look for copies in snapshots, the Recycle
   Bin and thumbnail caches instead."
3. **Say what to look for** (optional): everything, photos, videos,
   documents, audio, archives.
4. **Scan.** Results appear while the scan runs, with thumbnails. The scan can
   be paused, resumed after a restart, and saved as a session that opens again
   later without scanning the disk again.
5. **Pick files.** Browse by original folder, by type or on a timeline.
   Filter by deletion date, date taken, name, extension, size, health and
   more (see "Filters and sorting"). Preview photos, play videos, read
   documents, all before anything is written.
6. **Restore** to a folder on another disk. By default only intact files are
   selected. Before it starts, a restore plan says how many files, how much
   data, how long it will take and how much of it is intact. Original names
   and folders are kept where known. A summary and a CSV report say what was
   saved and what was not.

### Long scans

A large drive takes hours. While a scan or restore runs, Ajian keeps the
computer awake, and it keeps working when its window is closed: it stays in
the menu bar or the tray and shows a notification when the work is done. On a
laptop running on battery it says so before a long scan, and it saves its
place and pauses when the battery is low. Closing the lid still puts a laptop
to sleep; Ajian says that plainly and continues from the same place
afterwards. This is part of every edition, the free one included: a scan
that dies overnight is a broken product, not a missing extra.

### How a file is found

- **From the filesystem** (fast): deleted entries that FAT32, exFAT and NTFS
  still describe (HFS+, APFS and ext4 after version 1), with names, folders,
  dates and the exact location of every fragment.
- **From the raw data** (deep): signature carving over unallocated space, or
  the whole disk, with fragment-aware reassembly (Rawa Rontek built in).
- **From copies the system kept**, which is the main route on SSDs (the
  Windows Recycle Bin in version 1, the rest after it): Recycle Bin and Trash, Windows Volume Shadow Copies, APFS and Time Machine local
  snapshots, Btrfs snapshots, and thumbnail caches (`thumbcache_*.db`,
  QuickLook) that may still hold a picture of a deleted photo.
- **Formatted and lost partitions**: quick-formatted cards and drives are
  covered by the deep scan in version 1; repairing deleted or overwritten
  partition tables, as TestDisk does, comes after it.

### Names, folders and dates

PhotoRec names files `f1234567.jpg` and gives them the date of the restore.
Ajian recovers the original name, folder and dates from every place that
still records them, and says where each value came from.

**From the filesystem and the system's own records:**

| Source | Name | Original folder | Dates | Deletion date |
|---|---|---|---|---|
| FAT32 | Long name intact (the short 8.3 name loses its first letter) | Yes, from the parent folder's entries | Created, modified, accessed (day) | Not recorded |
| exFAT | Full name | Yes | Created, modified, accessed | Not recorded |
| NTFS | Full name, from the MFT record | Yes, through the parent reference, even when the parent folder is deleted too | Created, modified, MFT changed, accessed | Yes, from the change journal (`$UsnJrnl`) while it still holds the entry |
| ext4 | From directory blocks and the journal | Yes, where the directory survives | Modified, changed, accessed, created | Yes, the inode's deletion time |
| Recycle Bin (`$I` files) | Full name | Full original path | Size | Yes |
| Linux Trash (`.trashinfo`) | Full name | Full original path | | Yes |
| macOS Trash (`.DS_Store`) | Full name | "Put back" location | | No |

**From inside the file**, when the filesystem has forgotten it:

| Kind | What the file itself records |
|---|---|
| Photos | EXIF: date and time taken, camera make and model, lens, GPS, original resolution; the camera's file number in maker notes. |
| Videos | Creation time in the MP4/MOV header, duration, resolution, codec, device (for example `com.apple.quicktime.model`, GoPro and DJI metadata), GPS. |
| Office documents | Title, author, created and modified (`docProps/core.xml`). |
| PDF | Title, author, creation and modification date. |
| Audio | ID3 and similar tags: title, artist, album, year. |

A carved photo is named from its contents, for example
`2024-08-17 14.30.22 Canon EOS M50.jpg`, and its file dates are set to the
date it was taken.

**Rebuilding folders.** The deep scan also recognises orphan directory data:
FAT and exFAT folder clusters, NTFS MFT records and index blocks, ext4
directory blocks found anywhere on the disk. Those let Ajian put carved files
back into a folder tree even after a format, as far as the evidence goes.

**Provenance.** Every name, path and date shows where it came from
(filesystem, journal, Recycle Bin, inside the file, or derived) and how sure
it is. When something is not recorded, the UI says so ("Tanggal hapus tidak
tercatat di FAT32") instead of inventing it.

### Filters and sorting

All filters work on the session database, so they are instant even with a
million results, and they combine.

- **When:** deletion date, date taken or recorded, created, modified; presets
  such as "deleted today", "last 7 days", a range on a calendar or a
  timeline.
- **What:** kind (photo, video, document, audio, archive, other), extension,
  real format (Ajian detects the real format from the contents and flags a
  `.jpg` that is really a `.png`), size range.
- **Name and place:** name contains or matches a pattern, original folder (a
  folder tree to tick), source partition.
- **Quality:** health badge, playable or viewable percentage, duplicates
  hidden, embedded thumbnails hidden.
- **Media details:** camera or phone model, resolution, video duration,
  codec, has GPS.
- **Origin:** filesystem entry, carved, Recycle Bin, snapshot.

Sort by any of these. The search bar searches names and folders. In expert
mode it also accepts the same filters as text, for example
`video health:intact deleted:>2026-11-01 name:wedding`. Saved filters can be
reused in the next session.

**Smart collections** sit above the filters, for people who do not think in
filters: events (photos and videos taken close together, "17 Agu 2024 ·
212 foto, 9 video"), one per camera or phone, WhatsApp media, screenshots,
and documents by their title. They are built from the same metadata, so they
cost no extra scan time.

### Health check before restore

The point is that nobody waits hours to restore thousands of files that do
not open. Every found file is checked in the background, the ones on screen
first, in increasing depth:

| Level | How | Speed |
|---|---|---|
| 1. Structure | Pure Rust: markers, box tree, chunk checksums, central directories, expected sizes against what is on disk. | Thousands of files per second |
| 2. Sample decode | In a worker: a thumbnail, and for videos keyframes at 0, 25, 50, 75 and 100 percent of the duration plus the audio track. | Tens of files per second |
| 3. Full decode | Every frame of every picture, page or entry; on demand, and for the selected files before restore. | Depends on size |

Decoders often do not complain about garbage: a JPEG with a piece of another
file in the middle still "decodes", into grey or smeared stripes. Ajian also
looks for the signs of a wrong fragment: sudden jumps in the image's colour
and brightness between rows of blocks, a video's decode errors and concealed
frames, frame counts and timestamps that do not match the header, a ZIP
entry whose checksum fails.

The result is a badge and a percentage:

| Badge | Meaning |
|---|---|
| **Utuh** (intact) | Structure is valid and the whole file decodes cleanly. |
| **Sebagian** (partial) | Opens, but part is missing or wrong: "82% of the photo is clean", "plays 0:00 to 3:12 of 10:05". |
| **Bisa diperbaiki** (repairable) | Does not open as is, but Rawa Rontek recognises what is wrong and can try. |
| **Rusak** (broken) | Cannot be decoded. |
| **Belum dicek** (not checked yet) | Checking is still running. |

Noise is removed before the user sees it: thumbnails and previews embedded
inside other files (every JPEG carries one, and PhotoRec recovers them as
thousands of tiny separate photos) are attached to their parent; exact
duplicates are grouped by hash and shown once.

**Restore plan.** Before writing, Ajian shows: "812 files, 14.2 GB, all
intact, about 6 minutes to an external drive". Partial files can be restored
into a separate `Sebagian` folder, repairable ones are offered to Rawa Rontek
first. Restored files keep their recovered names, folders and dates.

**Where restored files go.** Everything goes into one folder the user picks
(on another disk), inside a folder per session, for example
`Ajian 2026-12-08 Kartu SD Sony A7/`. Inside it the user chooses the layout:

| Layout | Result |
|---|---|
| **Like the original** (default) | The original folder tree is rebuilt: `DCIM/100MSDCF/DSC09812.JPG`, `Documents/Skripsi/Bab 3.docx`. Files whose folder is unknown go to `_Tanpa folder/<kind>/<year-month>/`, by the date found inside them. |
| **By kind and date** | `Foto/2024-08/`, `Video/2024-08/`, `Dokumen/2024-08/` |
| **One folder** | Everything side by side; duplicate names get a number. |

In every layout, partial files go to `_Sebagian/` when the user includes
them, and `laporan-pemulihan.csv` lists every file with its original path,
dates and their sources, health and where it was saved. Names are made safe
for the destination (characters Windows forbids, reserved names such as
`CON`, paths over 260 characters) and the change is noted in the report.

**Preview** works on every found file before anything is restored: photos,
videos played up to the last intact frame with the playable part marked on
the timeline, documents, audio, and the metadata with its source. Previews
are decoded in a worker and never written to the source.

Restored files are never changed in any way; they are byte-for-byte what was
found. The one exception is a file that lies partly on places the drive cannot
read: what is missing is filled with zeros at its right place, the name says
`(sebagian)` or `(partial)`, and the file is never counted as whole or
verified. Such files are read last, with a limit on how often a failing drive
is asked again. When less than a tenth could be read, or less than half and
not the start, the file has failed.

## 8. Rawa Rontek: repair

Runs automatically inside a Pancasona scan, and on its own for a file the user
already has that will not open (drag and drop). Version 1 covers video and
partial photos; the items marked "later" follow.

- **Video**: rebuild the index of MP4 and MOV files whose recording was cut
  off, from the audio and video data itself (H.264, H.265, AAC, PCM). Uses a
  library of device profiles (GoPro, DJI, Sony, Canon, Panasonic, iPhone,
  common Android phones, dashcams) so that most repairs need no reference
  file; when the device is unknown, asks for one good video from the same
  device and settings.
- **Interleaved recordings**: some cameras write two or more files at the
  same time (for example a full video and a low-resolution proxy), so their
  clusters alternate on the card. Rawa Rontek separates the streams by
  following the codec data, which signature carving cannot do.
- **Fragmented files**: when a carved file breaks off, search the following
  free clusters for the piece that decodes as its continuation.
- **Photos**: show and save the part of a JPEG that decodes; replace a broken
  header with one from another photo by the same camera.
- **Documents and archives** (later): rebuild the central directory of ZIP,
  DOCX, XLSX and PPTX; rebuild the cross-reference table of PDF; fix PNG chunk
  checksums.
- **Raw camera files** (later): CR2, CR3, NEF, ARW, DNG, RAF.

The original file is never changed; a repair always writes a new file and
shows a before and after.

## 9. Lebur Saketi: erase

Version 2; not part of the first release.

### What it offers

| Action | HDD | SSD | SD card, flash drive |
|---|---|---|---|
| Shred files and folders | Overwrite, then delete | Delete and TRIM, plus a clear warning about what an SSD may keep | Overwrite, then delete, with the same kind of warning |
| Wipe free space | Overwrite free space | TRIM free space | Overwrite free space |
| Erase a whole drive | Overwrite once and verify | Drive's own sanitize command (NVMe Sanitize or Format with crypto erase, ATA Secure Erase) | Overwrite the whole device and verify |
| Remove copies | Recycle Bin, shadow copies, snapshots, thumbnail caches, recent-file lists that point to or contain the shredded files | same | same |

One overwrite pass is enough for modern hard drives (NIST SP 800-88).
Multi-pass schemes (DoD 5220.22-M, Gutmann) may be offered in expert mode for
people who ask for them by name, but the app never claims they are safer.

### Proof

- **Verify by recovery**: after erasing, Pancasona scans the erased area or
  drive and must find nothing. The result is shown as "0 files recoverable".
- **Certificate** for technicians: the drive's model, serial number and size,
  the method, the NIST SP 800-88 category (Clear or Purge), the verification
  result, date and time, as a PDF and a signed JSON file.

### Safety

- The drive to erase is chosen from a list and confirmed by typing its name.
- The system disk and any drive with mounted volumes in use cannot be erased.
  For the system disk the app explains the way that works: the operating
  system's own reset, or booting Ajian from a USB stick (later).
- A countdown with a cancel button before anything is destroyed.

### What it says honestly

- On SSDs and flash, overwriting a single file cannot guarantee that every
  physical copy is gone. For full certainty, erase the whole drive with its
  sanitize command, or use full-disk encryption from the start.
- On Macs with Apple silicon or a T2 chip, the internal drive is erased
  properly by "Erase All Content and Settings"; Ajian points there.

## 10. Expert mode

Off by default; a switch in settings.

- Create a disk image first, with retries and a map of unreadable areas (for
  failing drives), then work only on the image.
- Partition view, filesystem details, a hex view of any found file's location.
- Export results as CSV and DFXML; reports as PDF.
- The filter language in the search bar.
- Portable build for Windows that runs from a USB stick (version 2).

## 11. License

Free and open source under GPL-3.0-or-later. Everything Ajian does is in the
one app, for everyone, with no account.

## 12. How we know it is the best

A benchmark in this repository, run in CI. The method, the
datasets and the results are public, for anyone to repeat:

- **Datasets**: DFRWS 2006 and 2007 carving challenges (fragmented files),
  Digital Corpora disk images (including camera cards), and scenario images
  generated by our own scripts (camera cards with interleaved recordings,
  quick-formatted drives, NTFS and ext4 volumes with deleted files).
- **Compared with**: PhotoRec, Digler and, where licensing allows, others.
- **Measured**: files found; files byte-identical to the original (where the
  original is known); photos that decode fully; videos that play to the end;
  false positives; time.
- **Erase** (version 2): after every Lebur Saketi method on every scenario, no tool in
  the comparison recovers anything.

## 13. Platforms

| | Windows | macOS |
|---|---|---|
| Versions | 10 and 11, x64 and ARM64 | 13 and newer, Apple silicon and Intel |
| Packages | Signed installer, winget, Microsoft Store (Win32 installer) | Notarized DMG, Homebrew cask |

Linux follows in version 2. The full app cannot be in the Mac App Store: its
sandbox does not allow raw disk access.

Not in scope: recovering from phones directly over USB (Android and iOS do
not expose their storage), RAID reconstruction, and physical repair of
damaged drives. Ajian says so when it detects these cases and suggests a
professional lab for physical damage.
