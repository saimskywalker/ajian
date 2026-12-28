"""PhotoRec, the baseline every Ajian change is compared with."""

from __future__ import annotations

import subprocess
from pathlib import Path

NAME = "photorec"


def version() -> str:
    out = subprocess.run(["photorec", "/version"], capture_output=True, text=True).stdout
    for line in out.splitlines():
        if "PhotoRec" in line:
            return line.strip()
    return "PhotoRec (version unknown)"


def recover(image: Path, out: Path) -> None:
    """Carve everything PhotoRec knows from the whole image, with its default options."""
    out = out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    done = subprocess.run(
        [
            "photorec", "/log", "/d", str(out / "recup"),
            "/cmd", str(image.resolve()),
            "partition_none,fileopt,everything,enable,wholespace,search",
        ],
        cwd=out,
        capture_output=True,
        text=True,
        timeout=1800,
    )
    if done.returncode != 0:
        log = out / "photorec.log"
        tail = log.read_text(errors="replace")[-2000:] if log.exists() else ""
        raise RuntimeError(f"photorec failed on {image.name}:\n{done.stdout[-2000:]}\n{done.stderr}\n{tail}")
