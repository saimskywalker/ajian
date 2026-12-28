# Benchmark

Measures recovery tools against disk images whose history is known.

```sh
sudo python3 bench/scenarios/build.py --all     # the images (Linux, root)
sudo python3 bench/run.py --tool photorec       # run a tool and score it
```

Results go to `bench/out/results/<tool>.md` and `.json`. Nothing under
`bench/out/` is committed. The "Scenarios" workflow does both steps on every
pull request that touches `bench/`, and shows the table in its summary.

## What is scored

Only files that were lost count: deleted, or gone in a format. For each one:

| Column | Meaning |
|---|---|
| Found | The tool returned a file that starts with the original's first 4096 bytes. |
| Identical | A returned file has the original's size and SHA-256. |
| Open | The file is usable: identical, or a photo that ffmpeg decodes without one error, a video that decodes cleanly to at least 98% of its length, a document that is structurally whole. |
| Photos, Videos, Documents | "Open" per kind, out of the lost files of that kind. |
| Other output | Returned files that match no original: false positives, fragments and embedded thumbnails. The user has to sort through these. |
| Seconds | Wall time of the tool on that image. |

"Open" is the number that matters. A tool can find every file and still give
back videos that do not play.

## Adding a tool

One module in `bench/tools/` with three things:

```python
NAME = "ajian"

def version() -> str: ...

def recover(image: Path, out: Path) -> None:
    """Write everything recovered from `image` somewhere under `out`."""
```

Then `python3 bench/run.py --tool ajian`.

## The baseline

PhotoRec 7.2 with its default options, on the twelve scenario images
(December 2026):

| | Lost files | Open after recovery |
|---|---|---|
| Deleted, on three filesystems | 33 | 33 |
| Quick format | 54 | 54 |
| Fragmented | 30 | 0 |
| Two recordings at once | 6 | 0 |
| **All** | **123** | **87** |

PhotoRec gets back everything that lies in one piece and nothing that does
not. It also returns no names, folders or dates, which the table does not
score yet. Those two gaps are what Ajian has to close.

## Where Ajian stands

The same images, with what is on `main` (December 2026: FAT and exFAT
entries, structure-following deep scan with two-fragment reassembly, no NTFS
parser yet):

| | Lost files | PhotoRec | Ajian |
|---|---|---|---|
| Deleted, on three filesystems | 33 | 33 | 33 |
| Quick format | 54 | 54 | 54 |
| Fragmented | 30 | 0 | 21 |
| Two recordings at once | 6 | 0 | 2 |
| **All** | **123** | **87** | **110** |

What is still lost: fragmented files on NTFS (9 of 10; the deep scan alone
puts back only what is in two pieces, and the NTFS file records that list
every fragment are not read yet) and interleaved recordings on FAT32 and
NTFS (4 of 6). On FAT32 and exFAT Ajian also returns the original names,
folders and dates.

Ajian's "other output" on the fragmented images is about 1,000 files each:
the filler files the generator writes to force fragmentation, which were
deleted too and are found with their names. They are not false positives.

PhotoRec's "other output" on these images is about 13,000 files with the extension
`dovecot`: one of its signatures fires on the generated sample data. Read
that column with care until real camera footage is part of the scenarios.
