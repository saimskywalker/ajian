#!/usr/bin/env python3
"""Build disk images with a known history, to measure recovery against.

Each image comes with a truth file that lists every original file: its path,
size, SHA-256, dates, what happened to it, and whether its data still lies in
one piece on the disk.

Linux only, and it needs root: the images are formatted and mounted through
loop devices. See README.md.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import mmap
import os
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

IMAGE_SIZE = 128 * 1024 * 1024
FILESYSTEMS = ("fat32", "exfat", "ntfs")
SCENARIOS = ("deleted", "fragmented", "interleaved", "quickformat")

# 2024-08-17 14:30:22 UTC. Even seconds, because FAT stores two-second steps.
BASE_TIME = 1723905022
ZIP_TIME = (2024, 8, 17, 14, 30, 22)


def run(*cmd: str, quiet: bool = True) -> None:
    out = subprocess.DEVNULL if quiet else None
    subprocess.run(cmd, check=True, stdout=out, stderr=subprocess.PIPE if quiet else None)


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


# ---------------------------------------------------------------- samples


def make_photo(path: Path, index: int) -> None:
    run(
        "ffmpeg", "-y", "-v", "error", "-f", "lavfi",
        "-i", "testsrc2=size=1600x1200:rate=1",
        "-ss", str(index), "-frames:v", "1",
        "-vf", f"hue=h={index * 31 % 360}",
        "-q:v", "3", "-bitexact", "-map_metadata", "-1", str(path),
    )


def make_video(path: Path, index: int, seconds: int) -> None:
    # Like a camera: the index (moov) is written after the data.
    run(
        "ffmpeg", "-y", "-v", "error",
        "-f", "lavfi", "-i", f"testsrc2=size=1280x720:rate=30,hue=h={index * 70}",
        "-f", "lavfi", "-i", f"sine=frequency={330 + index * 110}:sample_rate=48000",
        "-t", str(seconds),
        "-c:v", "libx264", "-preset", "veryfast", "-b:v", "3M", "-pix_fmt", "yuv420p",
        "-c:a", "aac", "-b:a", "128k", "-bitexact", "-map_metadata", "-1", str(path),
    )


def make_docx(path: Path, title: str, paragraphs: int) -> None:
    body = "".join(
        f"<w:p><w:r><w:t>{title}, paragraf {n + 1}. "
        f"{'Lorem ipsum dolor sit amet. ' * 12}</w:t></w:r></w:p>"
        for n in range(paragraphs)
    )
    parts = {
        "[Content_Types].xml": (
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
            '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
            '<Default Extension="xml" ContentType="application/xml"/>'
            '<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>'
            '<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>'
            "</Types>"
        ),
        "_rels/.rels": (
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
            '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>'
            '<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>'
            "</Relationships>"
        ),
        "word/document.xml": (
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">'
            f"<w:body>{body}</w:body></w:document>"
        ),
        "docProps/core.xml": (
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" '
            'xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" '
            'xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">'
            f"<dc:title>{title}</dc:title><dc:creator>Rina</dc:creator>"
            '<dcterms:created xsi:type="dcterms:W3CDTF">2024-08-01T09:00:00Z</dcterms:created>'
            '<dcterms:modified xsi:type="dcterms:W3CDTF">2024-08-17T14:30:22Z</dcterms:modified>'
            "</cp:coreProperties>"
        ),
    }
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, text in parts.items():
            info = zipfile.ZipInfo(name, date_time=ZIP_TIME)
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, text)


def make_pdf(path: Path, title: str, lines: int) -> None:
    text = "BT /F1 12 Tf 72 760 Td 14 TL " + "".join(
        f"({title} baris {n + 1}) Tj T* " for n in range(lines)
    ) + "ET"
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R "
        b"/Resources << /Font << /F1 5 0 R >> >> >>",
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(text), text.encode()),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        b"<< /Title (%s) /Author (Rina) /CreationDate (D:20240801090000Z) >>" % title.encode(),
    ]
    out = bytearray(b"%PDF-1.4\n")
    offsets = []
    for number, obj in enumerate(objects, start=1):
        offsets.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, obj)
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    for offset in offsets:
        out += b"%010d 00000 n \n" % offset
    out += b"trailer\n<< /Size %d /Root 1 0 R /Info 6 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (
        len(objects) + 1, xref)
    path.write_bytes(bytes(out))


def make_samples(folder: Path) -> list[dict]:
    """Create the sample files once. Returns them with their place on the card."""
    folder.mkdir(parents=True, exist_ok=True)
    plan: list[tuple[str, str, object]] = []
    for i in range(1, 11):
        sub = "DCIM/100MSDCF" if i <= 6 else "DCIM/101MSDCF"
        plan.append((f"{sub}/DSC{9810 + i:05d}.JPG", "photo", lambda p, i=i: make_photo(p, i)))
    for i, seconds in enumerate((8, 8, 20), start=1):
        plan.append((f"PRIVATE/M4ROOT/CLIP/C{40 + i:04d}.MP4", "video",
                     lambda p, i=i, s=seconds: make_video(p, i, s)))
    for i in range(1, 4):
        plan.append((f"Documents/Skripsi/Bab {i}.docx", "document",
                     lambda p, i=i: make_docx(p, f"Skripsi Bab {i}", 40 * i)))
    for i in range(1, 3):
        plan.append((f"Documents/Laporan {i}.pdf", "document",
                     lambda p, i=i: make_pdf(p, f"Laporan {i}", 30 * i)))

    samples = []
    for number, (card_path, kind, make) in enumerate(plan):
        local = folder / card_path.replace("/", "__")
        if not local.exists():
            make(local)
        samples.append({
            "path": card_path,
            "kind": kind,
            "local": local,
            "size": local.stat().st_size,
            "sha256": sha256(local),
            "mtime": BASE_TIME + number * 60,
        })
    return samples


# ------------------------------------------------------------- filesystems


def mkfs(fs: str, image: Path) -> None:
    if fs == "fat32":
        run("mkfs.vfat", "-F", "32", "-n", "AJIAN", str(image))
    elif fs == "exfat":
        run("mkfs.exfat", "-L", "AJIAN", str(image))
    elif fs == "ntfs":
        run("mkfs.ntfs", "-F", "-Q", "-L", "AJIAN", str(image))
    else:
        raise ValueError(fs)


def mount(fs: str, image: Path, mountpoint: Path, read_only: bool = False) -> None:
    options = "loop,ro" if read_only else "loop"
    kinds = {"fat32": ["vfat"], "exfat": ["exfat"], "ntfs": ["ntfs3", "ntfs-3g"]}[fs]
    if fs == "fat32":
        options += ",tz=UTC"
    last: Exception | None = None
    for kind in kinds:
        try:
            run("mount", "-t", kind, "-o", options, str(image), str(mountpoint))
            return
        except subprocess.CalledProcessError as error:
            last = error
    raise RuntimeError(f"cannot mount {image} as {fs}: {last.stderr.decode().strip() if last else ''}")


def unmount(mountpoint: Path) -> None:
    run("sync")
    run("umount", str(mountpoint))


def new_image(image: Path) -> None:
    with image.open("wb") as f:
        f.truncate(IMAGE_SIZE)


# --------------------------------------------------------------- scenarios


def copy_in(sample: dict, root: Path) -> None:
    target = root / sample["path"]
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(sample["local"], target)
    os.utime(target, (sample["mtime"], sample["mtime"]))


def scenario_deleted(samples: list[dict], root: Path) -> dict[str, str]:
    """Files copied to a card, then some deleted, one folder with all it holds."""
    for sample in samples:
        copy_in(sample, root)
    run("sync")
    state = {}
    for number, sample in enumerate(samples):
        path = sample["path"]
        in_removed_folder = path.startswith("DCIM/101MSDCF/")
        state[path] = "deleted" if in_removed_folder or number % 2 == 1 else "kept"
    for path, what in state.items():
        if what == "deleted" and not path.startswith("DCIM/101MSDCF/"):
            (root / path).unlink()
    shutil.rmtree(root / "DCIM/101MSDCF")
    return state


def fill_with_holes(root: Path) -> None:
    """Fill the disk, then free every other filler, so only small holes remain."""
    fill = root / "FILL"
    fill.mkdir()
    block = bytes(range(256)) * 256  # 64 KiB
    names = []
    for n in range(100_000):
        name = fill / f"F{n:05d}.BIN"
        try:
            name.write_bytes(block)
            names.append(name)
        except OSError:
            name.unlink(missing_ok=True)
            break
    run("sync")
    for name in names[::2]:
        name.unlink()
    run("sync")


def scenario_fragmented(samples: list[dict], root: Path) -> dict[str, str]:
    """Files written into a nearly full card, so they land in pieces, then deleted."""
    fill_with_holes(root)
    chosen = [s for s in samples if s["kind"] in ("photo", "video")][:9] + \
             [s for s in samples if s["kind"] == "video"][-1:]
    seen, picked = set(), []
    for sample in chosen:
        if sample["path"] not in seen:
            seen.add(sample["path"])
            picked.append(sample)
    for sample in picked:
        copy_in(sample, root)
    run("sync")
    for sample in picked:
        (root / sample["path"]).unlink()
    return {s["path"]: "deleted" for s in picked}


def scenario_interleaved(samples: list[dict], root: Path) -> dict[str, str]:
    """Two recordings written at the same time, as cameras with a proxy file do."""
    videos = [s for s in samples if s["kind"] == "video"][:2]
    photos = [s for s in samples if s["kind"] == "photo"][:4]
    for sample in photos:
        copy_in(sample, root)
    handles = []
    for sample in videos:
        target = root / sample["path"]
        target.parent.mkdir(parents=True, exist_ok=True)
        handles.append((sample, target.open("wb"), sample["local"].open("rb")))
    chunk = 128 * 1024
    active = True
    while active:
        active = False
        for _, out, source in handles:
            data = source.read(chunk)
            if data:
                out.write(data)
                out.flush()
                os.fsync(out.fileno())
                active = True
    for sample, out, source in handles:
        out.close()
        source.close()
        os.utime(root / sample["path"], (sample["mtime"], sample["mtime"]))
    run("sync")
    state = {s["path"]: "kept" for s in photos}
    for sample in videos:
        (root / sample["path"]).unlink()
        state[sample["path"]] = "deleted"
    return state


def scenario_quickformat(samples: list[dict], root: Path) -> dict[str, str]:
    """A full card that is then quick-formatted. The format happens after unmount."""
    for sample in samples:
        copy_in(sample, root)
    return {s["path"]: "formatted" for s in samples}


RECIPES = {
    "deleted": scenario_deleted,
    "fragmented": scenario_fragmented,
    "interleaved": scenario_interleaved,
    "quickformat": scenario_quickformat,
}


# ------------------------------------------------------------------- truth


def locate(image: mmap.mmap, content: bytes) -> tuple[int | None, bool]:
    """Where a file's data starts in the image, and whether it is in one piece."""
    head = content[:4096]
    first = None
    position = image.find(head)
    while position != -1:
        if first is None:
            first = position
        if image[position:position + len(content)] == content:
            return position, True
        position = image.find(head, position + 1)
    return first, False


def build(fs: str, scenario: str, samples: list[dict], out: Path) -> Path:
    image = out / f"{fs}-{scenario}.img"
    new_image(image)
    mkfs(fs, image)
    with tempfile.TemporaryDirectory(prefix="ajian-mnt-") as tmp:
        mountpoint = Path(tmp)
        mount(fs, image, mountpoint)
        try:
            state = RECIPES[scenario](samples, mountpoint)
        finally:
            unmount(mountpoint)
    if scenario == "quickformat":
        mkfs(fs, image)

    by_path = {s["path"]: s for s in samples}
    files = []
    with image.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for path, what in state.items():
            sample = by_path[path]
            entry = {
                "path": path,
                "kind": sample["kind"],
                "size": sample["size"],
                "sha256": sample["sha256"],
                "modified": sample["mtime"],
                "state": what,
            }
            if what != "kept":
                offset, whole = locate(data, sample["local"].read_bytes())
                entry["data_offset"] = offset
                entry["contiguous"] = whole
            files.append(entry)

    truth = {
        "image": image.name,
        "filesystem": fs,
        "scenario": scenario,
        "image_size": IMAGE_SIZE,
        "image_sha256": sha256(image),
        "files": files,
    }
    truth_path = out / f"{fs}-{scenario}.truth.json"
    truth_path.write_text(json.dumps(truth, indent=2) + "\n")
    return truth_path


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--fs", choices=FILESYSTEMS, action="append")
    parser.add_argument("--scenario", choices=SCENARIOS, action="append")
    parser.add_argument("--all", action="store_true", help="every filesystem and scenario")
    parser.add_argument("--out", type=Path, default=Path("bench/out"))
    args = parser.parse_args()

    if sys.platform != "linux" or os.geteuid() != 0:
        print("This needs Linux and root (it formats and mounts loop images).", file=sys.stderr)
        return 2
    filesystems = FILESYSTEMS if args.all or not args.fs else tuple(args.fs)
    scenarios = SCENARIOS if args.all or not args.scenario else tuple(args.scenario)

    args.out.mkdir(parents=True, exist_ok=True)
    samples = make_samples(args.out / "samples")
    for fs in filesystems:
        for scenario in scenarios:
            truth = build(fs, scenario, samples, args.out)
            print(f"built {truth.name.removesuffix('.truth.json')}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
