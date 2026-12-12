"""Replay two Vapor changes from a local clone, without changing its checkout."""

import json
import subprocess
import sys
import tempfile
from pathlib import Path

CLI = Path(__file__).resolve().parents[1] / "cumulus"
FEATURE = "61d9761d1ef3acb6be08f668740635957485bf1d"
FIX = "4cb592244830b0d3f00cb2798da35b1b9f37e9a9"
GUIDE = "crates/vapor/src/guide.md"
DOC = "docs/landing.md"
SOURCE = "crates/vapor/src/land_cli.rs"


def replay(repo, root):
    def checkout(ref):
        for name in (GUIDE, DOC, SOURCE):
            dest = root / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(
                subprocess.check_output(["git", "-C", repo, "show", ref + ":" + name])
            )

    def run(*args):
        return json.loads(
            subprocess.check_output([sys.executable, CLI, *args, "--json"], cwd=root)
        )

    checkout(FEATURE + "^")
    config = dict(
        version=1,
        documents=[DOC, GUIDE],
        claims={
            "land.forges": dict(
                statement="The command accepts only github.com pull requests.",
                review="Compare the limitations with the supported hosts in CLI help.",
                sources=[dict(path=SOURCE)],
                targets=[dict(path=DOC, quote="GitHub only")],
                terms=["on `github.com`"],
            )
        },
    )
    (root / "cumulus.json").write_text(json.dumps(config))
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
        subprocess.run(["git", *args], cwd=root, check=True)
    assert run("affected", "--since", "HEAD") == []
    checkout(FEATURE)
    (row,) = run("affected", "--since", "HEAD")
    (candidate,) = run("candidates")
    assert row["occurrences"][0]["line"] == 179 and candidate["line"] == 25
    print(row["reasons"], row["occurrences"], candidate)
    checkout(FIX)
    result = subprocess.run(
        [sys.executable, CLI, "check"], cwd=root, capture_output=True, text=True
    )
    assert result.returncode == 2 and "quote missing" in result.stderr
    print(result.stderr.strip())
    claim = config["claims"]["land.forges"]
    claim.update(
        statement="The command lists forge support.",
        terms=["on `github.com`"],
        sources=[dict(path=SOURCE, contains="vapor land --forges")],
        targets=[
            dict(path=DOC, quote="Forge capabilities vary by host"),
            dict(path=GUIDE, quote="lists merge and recall support per forge"),
        ],
    )
    (root / "cumulus.json").write_text(json.dumps(config))
    assert run("check") == [] and run("candidates") == []
    print("Updated both anchors and checked the CLI help.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        replay(sys.argv[1], Path(folder))
