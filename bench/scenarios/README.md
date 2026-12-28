# Scenario images

Disk images with a known history. Recovery is measured against them: we know
exactly which files were there, what happened to each, and what its bytes
were.

## Build

Linux and root (the images are formatted and mounted through loop devices):

```sh
sudo apt-get install -y dosfstools exfatprogs ntfs-3g ffmpeg
sudo python3 bench/scenarios/build.py --all
sudo python3 bench/scenarios/verify.py
```

One image: `--fs exfat --scenario fragmented`. Output goes to `bench/out/`,
which is never committed. On macOS and Windows, download the images from the
"Scenarios" workflow run instead.

## What is built

Three filesystems (`fat32`, `exfat`, `ntfs`), 128 MiB each, times four
scenarios:

| Scenario | History |
|---|---|
| `deleted` | A camera card with photos, videos and documents. Half the files are deleted, and one folder with everything in it. |
| `fragmented` | The card is filled, every other filler file is freed, then photos and videos are written into the holes and deleted. |
| `interleaved` | Two videos are written at the same time, chunk by chunk, then deleted. |
| `quickformat` | A full card, then formatted again without wiping. |

The sample files are generated (test patterns, a sine tone, plain documents),
so nothing private or copyrighted is involved. They carry no EXIF data;
scenarios from real cameras come later.

## The truth file

Next to each `<fs>-<scenario>.img` is `<fs>-<scenario>.truth.json`:

```json
{
  "image": "exfat-deleted.img",
  "filesystem": "exfat",
  "scenario": "deleted",
  "image_sha256": "...",
  "files": [
    {
      "path": "DCIM/100MSDCF/DSC09812.JPG",
      "kind": "photo",
      "size": 184223,
      "sha256": "...",
      "modified": 1723905082,
      "state": "deleted",
      "data_offset": 4718592,
      "contiguous": true
    }
  ]
}
```

- `state`: `kept`, `deleted` or `formatted`.
- `modified`: seconds since 1970, UTC.
- `data_offset`: where the file's first bytes are in the image, or `null` if
  they are gone.
- `contiguous`: whether the whole file lies in one piece at that offset.
  `false` means a tool that cuts from header to footer cannot get it back.
