#!/usr/bin/env python3
"""Run a recovery tool over the scenario images and score what comes back.

For every file that was deleted or lost to a format, the score says whether
the tool found it, whether the result is byte-identical to the original, and
whether it opens: a photo decodes fully, a video plays to its end, a document
is structurally whole. See README.md.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib
import json
import shutil
import subprocess
import sys
import time
import zipfile
from pathlib import Path

HEAD = 4096


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def duration(path: Path) -> float | None:
    out = subprocess.run(
        ["ffprobe", "-v", "error", "-show_entries", "format=duration",
         "-of", "default=nw=1:nk=1", str(path)],
        capture_output=True, text=True,
    ).stdout.strip()
    try:
        return float(out)
    except ValueError:
        return None


def decodes(path: Path) -> bool:
    """True when ffmpeg decodes the whole file without a single complaint."""
    done = subprocess.run(
        ["ffmpeg", "-v", "error", "-xerror", "-i", str(path), "-f", "null", "-"],
        capture_output=True, text=True,
    )
    return done.returncode == 0 and not done.stderr.strip()


def opens(path: Path, kind: str, original: Path) -> bool:
    if kind == "photo":
        return decodes(path)
    if kind == "video":
        want, got = duration(original), duration(path)
        return bool(want and got and got >= want * 0.98 and decodes(path))
    data = path.read_bytes()
    if data.startswith(b"%PDF"):
        return b"startxref" in data and b"%%EOF" in data[-1024:]
    try:
        with zipfile.ZipFile(path) as z:
            return z.testzip() is None and "word/document.xml" in z.namelist()
    except (zipfile.BadZipFile, OSError):
        return False


def load_originals(samples: Path) -> dict[str, dict]:
    """The sample files by SHA-256, with the head used to recognise them."""
    originals = {}
    for path in sorted(samples.iterdir()):
        if path.is_file():
            originals[sha256(path)] = {"path": path, "head": path.read_bytes()[:HEAD]}
    return originals


def score(truth: dict, originals: dict[str, dict], recovered: list[Path]) -> dict:
    # Sort every recovered file under the original it starts like, if any.
    by_original: dict[str, list[Path]] = {}
    unknown = 0
    unknown_kinds: dict[str, int] = {}
    for path in recovered:
        with path.open("rb") as f:
            head = f.read(HEAD)
        for digest, original in originals.items():
            if head[:len(original["head"])] == original["head"]:
                by_original.setdefault(digest, []).append(path)
                break
        else:
            unknown += 1
            kind = path.suffix.lstrip(".").lower() or "none"
            unknown_kinds[kind] = unknown_kinds.get(kind, 0) + 1

    rows = []
    for entry in truth["files"]:
        if entry["state"] == "kept":
            continue
        candidates = by_original.get(entry["sha256"], [])
        identical = any(
            p.stat().st_size == entry["size"] and sha256(p) == entry["sha256"] for p in candidates
        )
        original = originals[entry["sha256"]]["path"]
        usable = identical or any(opens(p, entry["kind"], original) for p in candidates)
        rows.append({
            "path": entry["path"],
            "kind": entry["kind"],
            "contiguous": entry["contiguous"],
            "found": bool(candidates),
            "identical": identical,
            "opens": usable,
        })

    def count(key: str, kind: str | None = None) -> int:
        return sum(1 for r in rows if r[key] and (kind is None or r["kind"] == kind))

    return {
        "image": truth["image"],
        "targets": len(rows),
        "found": count("found"),
        "identical": count("identical"),
        "opens": count("opens"),
        "photos": [count("opens", "photo"), sum(r["kind"] == "photo" for r in rows)],
        "videos": [count("opens", "video"), sum(r["kind"] == "video" for r in rows)],
        "documents": [count("opens", "document"), sum(r["kind"] == "document" for r in rows)],
        "recovered_files": len(recovered),
        "unknown_files": unknown,
        "unknown_kinds": dict(sorted(unknown_kinds.items(), key=lambda kv: -kv[1])),
        "files": rows,
    }


def table(tool: str, version: str, results: list[dict]) -> str:
    lines = [
        f"### {tool}",
        "",
        version,
        "",
        "| Image | Lost files | Found | Identical | Open | Photos | Videos | Documents | Other output | Seconds |",
        "|---|---|---|---|---|---|---|---|---|---|",
    ]
    total = {"targets": 0, "found": 0, "identical": 0, "opens": 0, "unknown_files": 0, "seconds": 0.0}
    kinds = {"photos": [0, 0], "videos": [0, 0], "documents": [0, 0]}
    for r in results:
        lines.append(
            f"| {r['image'].removesuffix('.img')} | {r['targets']} | {r['found']} | {r['identical']} "
            f"| {r['opens']} | {r['photos'][0]}/{r['photos'][1]} | {r['videos'][0]}/{r['videos'][1]} "
            f"| {r['documents'][0]}/{r['documents'][1]} | {r['unknown_files']} | {r['seconds']:.1f} |"
        )
        for key in total:
            total[key] += r[key]
        for key, pair in kinds.items():
            pair[0] += r[key][0]
            pair[1] += r[key][1]
    lines.append(
        f"| **Total** | **{total['targets']}** | **{total['found']}** | **{total['identical']}** "
        f"| **{total['opens']}** | **{kinds['photos'][0]}/{kinds['photos'][1]}** "
        f"| **{kinds['videos'][0]}/{kinds['videos'][1]}** "
        f"| **{kinds['documents'][0]}/{kinds['documents'][1]}** "
        f"| **{total['unknown_files']}** | **{total['seconds']:.1f}** |"
    )
    other: dict[str, int] = {}
    for r in results:
        for kind, n in r["unknown_kinds"].items():
            other[kind] = other.get(kind, 0) + n
    if other:
        top = sorted(other.items(), key=lambda kv: -kv[1])[:8]
        lines += ["", "Other output by extension: " + ", ".join(f"{k} {n}" for k, n in top)]
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--tool", default="photorec", help="a module in bench/tools")
    parser.add_argument("--out", type=Path, default=Path("bench/out"))
    parser.add_argument("--keep", action="store_true", help="keep the recovered files")
    args = parser.parse_args()

    sys.path.insert(0, str(Path(__file__).parent))
    tool = importlib.import_module(f"tools.{args.tool}")

    truths = sorted(args.out.glob("*.truth.json"))
    if not truths:
        print(f"no scenario images in {args.out}; run bench/scenarios/build.py first", file=sys.stderr)
        return 2
    originals = load_originals(args.out / "samples")

    results = []
    for truth_path in truths:
        truth = json.loads(truth_path.read_text())
        work = args.out / "recovered" / tool.NAME / truth["image"].removesuffix(".img")
        shutil.rmtree(work, ignore_errors=True)
        started = time.monotonic()
        tool.recover(truth_path.with_name(truth["image"]), work)
        seconds = time.monotonic() - started
        recovered = [p for p in work.rglob("*") if p.is_file() and p.suffix not in (".log", ".xml")]
        result = score(truth, originals, recovered)
        result["seconds"] = round(seconds, 2)
        results.append(result)
        if not args.keep:
            shutil.rmtree(work, ignore_errors=True)
        print(f"{truth['image']}: {result['opens']}/{result['targets']} open", file=sys.stderr)

    version = tool.version()
    results_dir = args.out / "results"
    results_dir.mkdir(parents=True, exist_ok=True)
    (results_dir / f"{tool.NAME}.json").write_text(
        json.dumps({"tool": tool.NAME, "version": version, "images": results}, indent=2) + "\n"
    )
    markdown = table(tool.NAME, version, results)
    (results_dir / f"{tool.NAME}.md").write_text(markdown)
    print(markdown)
    return 0


if __name__ == "__main__":
    sys.exit(main())
