"""Use the same executable across the CLI, migration, and history tests."""

import os
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def executable():
    if binary := os.environ.get("CUMULUS_BIN"):
        return Path(binary).resolve(strict=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    for profile in ("debug", "release"):
        candidate = target / profile / "cumulus"
        if candidate.is_file():
            return candidate.resolve()
    return ROOT / "cumulus"


CLI = executable()


def snapshot(root):
    """Keep temporary snapshots independent of the caller's index and Git settings."""
    env = {
        name: value for name, value in os.environ.items() if not name.startswith("GIT_")
    }
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
    for args in (
        ["init", "-q"],
        ["add", "."],
        [
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "Before",
        ],
    ):
        subprocess.run(["git", *args], cwd=root, env=env, check=True)
