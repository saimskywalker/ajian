#!/usr/bin/env python3
"""Check that each scenario image matches its truth file.

Kept files must be on the filesystem with the right content. Deleted and
formatted files must be gone from the filesystem while their data is still in
the image. The fragmented and interleaved scenarios must really contain files
in more than one piece. Linux and root, like build.py.
"""

from __future__ import annotations

import json
import os
import sys
import tempfile
from pathlib import Path

from build import mount, sha256, unmount


def check(truth_path: Path) -> tuple[list[str], str]:
    truth = json.loads(truth_path.read_text())
    image = truth_path.with_name(truth["image"])
    problems: list[str] = []
    files = truth["files"]

    if sha256(image) != truth["image_sha256"]:
        problems.append("image changed since it was built")

    with tempfile.TemporaryDirectory(prefix="ajian-verify-") as tmp:
        mountpoint = Path(tmp)
        mount(truth["filesystem"], image, mountpoint, read_only=True)
        try:
            for entry in files:
                on_disk = mountpoint / entry["path"]
                if entry["state"] == "kept":
                    if not on_disk.is_file():
                        problems.append(f"kept file is missing: {entry['path']}")
                    elif sha256(on_disk) != entry["sha256"]:
                        problems.append(f"kept file has other content: {entry['path']}")
                elif on_disk.exists():
                    problems.append(f"{entry['state']} file is still listed: {entry['path']}")
        finally:
            unmount(mountpoint)

    gone = [e for e in files if e["state"] != "kept"]
    for entry in gone:
        if entry["data_offset"] is None:
            problems.append(f"data no longer in the image: {entry['path']}")
    pieces = [e for e in gone if not e["contiguous"]]

    scenario = truth["scenario"]
    if scenario == "fragmented" and not pieces:
        problems.append("no file is fragmented")
    if scenario == "interleaved" and len(pieces) < len(gone):
        problems.append("the two recordings are not interleaved")
    if scenario == "deleted" and pieces:
        problems.append(f"{len(pieces)} files are fragmented in the plain scenario")

    kept = len(files) - len(gone)
    summary = f"{kept} kept, {len(gone)} gone, {len(pieces)} in pieces"
    return problems, summary


def main() -> int:
    if sys.platform != "linux" or os.geteuid() != 0:
        print("This needs Linux and root (it mounts loop images).", file=sys.stderr)
        return 2
    out = Path(sys.argv[1] if len(sys.argv) > 1 else "bench/out")
    truths = sorted(out.glob("*.truth.json"))
    if not truths:
        print(f"no truth files in {out}", file=sys.stderr)
        return 2

    failed = 0
    print("| Image | Result | Files |")
    print("|---|---|---|")
    for truth_path in truths:
        problems, summary = check(truth_path)
        name = truth_path.name.removesuffix(".truth.json")
        print(f"| {name} | {'ok' if not problems else 'FAILED'} | {summary} |")
        for problem in problems:
            print(f"|  | {problem} |  |")
        failed += bool(problems)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
