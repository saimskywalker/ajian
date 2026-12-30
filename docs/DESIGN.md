# Design and UX

Status: draft. What Ajian does is in [PRD.md](PRD.md).

## 1. UX principles

1. **Calm in a crisis.** The person has just lost something that matters.
   One clear next step per screen, plain words, no blame, no alarms that are
   not needed.
2. **Familiar.** The layout follows chat apps people already know: a
   sidebar on the left, a serif greeting in the
   middle, one large card where the work starts, recent items below it.
3. **Honest.** Chances before the scan, a health badge on every file,
   and provenance on every name and date.
4. **Safe by default.** Every screen that touches a disk says what will be
   read and what will be written. Destructive actions need typed
   confirmation.
5. **Fast feedback.** Results and thumbnails stream in while scanning; the
   user can browse long before the scan ends.

## 2. Visual identity

**Logo**: a pixel-art *gunungan* (kayon), the leaf-shaped figure that opens
and closes every wayang performance: a tree of life inside a leaf, above a
guarded gate. Drawn on a 19 × 22 pixel grid, it stays readable at 16 px.
Wordmark "Ajian" in Newsreader SemiBold. App icon: the gunungan on a deep
green rounded square.

**Mode icons** (pixel, same grid style): Pancasona a sprout rising from the
earth, Rawa Rontek two interlocking pieces, Lebur Saketi a flame. Everywhere
else, line icons (1.8 px stroke).

| Token | Value | Use |
|---|---|---|
| Kayu | `#3B2A1A` | Logo outline |
| Emas | `#D9A441` | Logo, Rawa Rontek accents |
| Daun | `#3F8F68` | Logo |
| Bata | `#C9472F` | Logo, Lebur Saketi accents |
| Gading | `#F6EAD0` | Logo highlight |
| Ground | `#FAF8F3` | Window background |
| Sidebar | `#F3EFE6` | Sidebar, quiet panels |
| Line | `#E4DED2` | Borders |
| Ink | `#1F1D1A` | Text |
| Muted | `#6B6459` | Secondary text (passes 4.5:1 on Ground and Sidebar) |
| Primary | `#2F6B4F` | Primary buttons, Pancasona, selection |

Health badges always pair a colour with a word, and the colours differ in
lightness, not only hue:

| Badge | Background | Text |
|---|---|---|
| Utuh | `#E3F0E8` | `#1F5A3E` |
| Sebagian | `#FBF0D9` | `#7A5208` |
| Bisa diperbaiki | `#E3ECF7` | `#1F4C80` |
| Rusak | `#EEEAE4` | `#5E574D` |

**Type**: Newsreader for headings and the greeting, Plus Jakarta Sans for
the interface, JetBrains Mono for paths, filters and codes. **Shape**: 12 px
radius on controls, 14 to 22 px on cards and dialogs. Light theme first; a
dark theme with the same tokens follows before the public release.

## 3. Layout

- Window: minimum 1024 × 700, remembers its size.
- **Sidebar** (272 px, collapsible):
  - Pindai baru, Cari, Sesi tersimpan, Panduan.
  - **Ajian**: Pancasona, Rawa Rontek, Lebur Saketi, each with its pixel
    icon and a plain subtitle. While an erase runs, Lebur Saketi carries a
    "Berjalan" label.
  - **Perangkat**: every connected drive, updated live when one is plugged
    in or removed, with size and medium. One click starts a scan of it.
    This is not a file browser: deleted files are no longer in any folder;
    their original folders appear in the results.
  - **Build note** at the bottom: what version this is.
- **Content**: centred, at most 760 px wide on the home screen; full width
  with side panels on the results.

## 4. Screens

| Screen | Purpose | Key elements | States to design |
|---|---|---|---|
| **Beranda** | Start a recovery | Greeting "Apa yang ingin kita pulihkan?", drive cards with medium and chance, file types, deep-scan switch, "Mulai pindai", "Sesi terakhir" | No drives; only the system SSD; first run |
| **Pindai** | Show progress | Progress, files found by type, time left, pause and resume, thumbnails streaming in, "Lihat hasil sekarang", the line "Komputer dijaga tetap menyala selama pemindaian" | Window closed (keeps running in the menu bar or tray, said once); on battery; battery low (saved and paused); Drive removed (pause and wait); read errors (offer imaging); permission refused |
| **Hasil** | Choose what to restore | Health chips with counts, smart collections, name search (filter language only in expert mode), filter chips, folder tree and timeline, grid or list, selection (intact by default) | Nothing found; only broken files; filters with no match |
| **Pratinjau** | Look before restoring | Large picture or player, playable timeline, explanation of the badge, details with sources, "Pulihkan file ini", "Perbaiki dengan Rawa Rontek" | Worker could not decode |
| **Rencana pemulihan** | Confirm the restore | Count, size, health, time; destination (never the source); folder layout with a live tree; partial files option | Destination full; destination is the source |
| **Selesai** | Close the loop | What was saved and verified, "Buka folder", report, what was skipped and why | Some files failed to write |
| **Laporkan masalah** | Send a diagnostic report | Error code and plain sentence, exactly what will be sent, optional note, "Kirim", the report id | Offline (save the report to a file) |
| **Rawa Rontek** | Repair one file | Drop zone; healthy video when needed; folder for the new file, with a warning on the same drive; progress with stop; what the new file holds and what is not certain, never that it plays | Healthy video needed or not fitting; nothing to repair; stopped; repair failed; window closed during a repair (asks first) |
| **Lebur Saketi**, files and folders | Erase for good | Choice; the plan with what is left alone and why, and what may remain; typed phrase, then a countdown with cancel; progress with stop; the result of every item, with no claim beyond the engine's report | Nothing can be erased; stopped halfway; items left; window closed during an erase (asks first) |
| **Lebur Saketi**, drives and free space (version 2) | Erase | Scope (free space, drive), method and what it guarantees on this medium, typed confirmation, countdown, progress, verification, certificate | System disk; frozen SSD; USB bridge blocks sanitize |
| **Pengaturan** | Preferences | Language, theme, expert mode, update check and usage statistics (both off by default), diagnostic log | |
| **Pertama kali** | First run | Three short cards: Ajian only reads; save to another disk; what the badges mean. One question about usage statistics. Permission prompt explained before it appears | Prompt cancelled |

## 5. Previews

- **Rendered, not handed over.** `ajian-worker` decodes the file and returns
  a picture or a video stream, so a crafted file never reaches a decoder
  inside the app.
- **No file on disk.** Previews live in memory only. A video too large for
  memory may use a cache file, encrypted with a key held in memory and
  deleted on close.
- **Restored files are exact.** Never scaled or re-encoded: byte-for-byte
  what was found, verified by hash after writing. A file with places the
  drive could not read says "(partial)" in its name and in the summary.

## 6. Words

Indonesian first, English from the same release. Short sentences, active
voice, the user's own terms.

| Say | Not |
|---|---|
| "Ajian hanya membaca kartu ini." | "Mode read-only diaktifkan." |
| "Peluang rendah: SSD ini sudah membersihkan sendiri file yang dihapus." | "TRIM terdeteksi." |
| "Bisa diputar 0:00 sampai 3:12 dari 10:05." | "Integritas 31%." |
| "Tanggal hapus tidak tercatat di exFAT." | "N/A" |
| "Simpan ke disk lain, bukan kartu ini." | "Error: target sama dengan sumber." |
| "Sudah dicek sampai akhir, semua bisa dibuka." | "Decode penuh berhasil." |
| "Ditemukan tanpa folder. Nama dibuat dari tanggal foto." | "Hasil carving." |
| "Tersimpan dalam 2 bagian di kartu." (expert mode only) | "2 fragmen." |

Numbers and dates follow the language: 1.240 file and 8 Des 2026 in
Indonesian, 1,240 files and 8 Dec 2026 in English.

## 7. Accessibility

- Every action works from the keyboard. Shortcuts: Ctrl/Cmd+F search, Space
  preview (as Quick Look), Ctrl/Cmd+A select all shown, Enter restore plan,
  Esc closes dialogs.
- Labels for screen readers on every icon button and badge; the results grid
  announces counts after filtering.
- Text contrast 4.5:1 or more; badges carry words, not colour alone.
- Respects reduced motion and the system text size up to 200 percent.
- Targets at least 44 × 44 px.
