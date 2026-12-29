# Fuzz targets

Everything the engine reads from a disk is untrusted, so every parser gets a
fuzz target. The targets run with [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz)
(libFuzzer). This crate is not a member of the engine workspace: it needs
nightly, and `cargo clippy --workspace` and `cargo test --workspace` in
`engine/` do not build it.

| Target | What it checks |
|---|---|
| `exif_metadata` | Reading a JPEG with an arbitrary EXIF block never panics, and every date, offset, orientation and text it gives is in the range it promises. |
| `fat_scan` | The FAT scan never panics on a FAT12, FAT16 or FAT32 volume made of arbitrary bytes, and every extent and free run it reports lies inside the source. |
| `ntfs_scan` | The NTFS scan never panics on a volume made of arbitrary bytes, with and without a boot sector, valid record checks and a `$MFT` record written for it, and every extent and free run it reports lies inside the source. |
| `io_sources` | `Window` and `Cached` over a `MemSource` return the same bytes as a slice of the data, for any window, block size, cache capacity, offset and length. |
| `partitions` | `partitions` never panics on arbitrary MBR and GPT data (with the GPT checksums repaired, so the entry array is reached), and every partition it reports lies inside the source. |
| `pdf_metadata` | Reading a PDF with an arbitrary Info dictionary never panics, and every date, offset and text it gives is in the range it promises. |
| `rebuild_mp4` | `rebuild_mp4` never panics on arbitrary data with up to four files starting in it, and every file it puts back lies in the free space it was given, has exactly the length it reports and shares no cluster with another. |
| `repair_mp4` | Repairing never panics on a recording and a reference with arbitrary damage or made of arbitrary bytes, and every file it writes passes its own check, measures as whole and uses no more media than the input has. |

## Running a target

Once:

```
rustup toolchain install nightly
cargo install cargo-fuzz --locked
```

Then, from `engine/`:

```
cargo +nightly fuzz list
cargo +nightly fuzz run io_sources -- -max_total_time=60
```

`+nightly` is needed every time because `engine/rust-toolchain.toml` pins
stable. Without `-max_total_time` the target runs until it crashes or you
stop it.

A crash writes its input to `fuzz/artifacts/<target>/`. To run that input
again, and to shrink it:

```
cargo +nightly fuzz run io_sources fuzz/artifacts/io_sources/crash-<hash>
cargo +nightly fuzz tmin io_sources fuzz/artifacts/io_sources/crash-<hash>
```

`corpus/` and `artifacts/` are not committed. When a crash is a real bug,
fix it and turn the shrunk input into a unit test in the crate that had the
bug.

## Adding a target

From `engine/`:

```
cargo +nightly fuzz add <name>
```

This creates `fuzz/fuzz_targets/<name>.rs` and adds its `[[bin]]` entry to
`fuzz/Cargo.toml`. Add the crate under test to `[dependencies]` by path if it
is not there yet, and add a row to the table above. CI finds targets with
`cargo fuzz list`, so the workflow does not change.

Rules for a target:

- Never panic on purpose for input that is merely invalid: return early.
  A panic means a bug.
- Where there is a simple second way to get the answer, compare with it.
  "Does not crash" finds less than "gives the right bytes".
- Keep memory bounded. Clamp every size taken from the input (the
  `io_sources` target stays under 64 KiB per buffer) so that a slow or
  out-of-memory run points at the engine, not at the target.

## In CI

`.github/workflows/fuzz.yml` runs every target for 60 seconds on pull
requests that touch `engine/`, and for 10 minutes every night. If a target
crashes, the job fails and the crashing input is attached to the run as the
`fuzz-artifacts` artifact.
