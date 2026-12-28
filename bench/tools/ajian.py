"""Ajian, through the internal tool `ajian-dev`."""

from __future__ import annotations

import os
import subprocess
from pathlib import Path

NAME = "ajian"

ENGINE = Path(__file__).resolve().parents[2] / "engine"


def binary() -> Path:
    """The tool from AJIAN_DEV, or a release build of the workspace."""
    given = os.environ.get("AJIAN_DEV")
    if given:
        return Path(given)
    subprocess.run(["cargo", "build", "--release", "-p", "ajian-dev"], cwd=ENGINE, check=True)
    return ENGINE / "target" / "release" / "ajian-dev"


def version() -> str:
    commit = subprocess.run(
        ["git", "rev-parse", "--short", "HEAD"], cwd=ENGINE, capture_output=True, text=True
    ).stdout.strip()
    return f"Ajian ({commit or 'unknown commit'})"


def recover(image: Path, out: Path) -> None:
    """Restore every deleted file Ajian finds on the image."""
    out = out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    done = subprocess.run(
        [str(binary()), "recover", str(image.resolve()), str(out / "restored")],
        capture_output=True,
        text=True,
        timeout=1800,
    )
    (out / "ajian.log").write_text(done.stderr)
    if done.returncode != 0:
        raise RuntimeError(f"ajian-dev failed on {image.name}:\n{done.stderr[-2000:]}")
