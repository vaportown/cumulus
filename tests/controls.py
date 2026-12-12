"""Replay a known breaking change and two controls, using the public CLI."""

import json
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

CLI = Path(__file__).resolve().parents[1] / "cumulus"
FILE = "crates/vapor/src/land_cli.rs"
CASES = [
    ("Copyright", "d975b48b4545d62193a8f9794742c970d435631f", False),
    ("Enum order", "cb52dbed8ae82dc8fb01a4e19a31fb3768c822e3", False),
    ("Forge support", "61d9761d1ef3acb6be08f668740635957485bf1d", True),
]


def compare(repo, root, ref, selector):
    def source(revision):
        return subprocess.check_output(
            ["git", "-C", repo, "show", revision + ":" + FILE]
        )

    def git(*args):
        subprocess.run(["git", *args], cwd=root, check=True)

    git("init", "-q")
    code = root / "cli.rs"
    code.write_bytes(source(ref + "^"))
    git("add", "cli.rs")
    git(
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.org",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "Before",
    )
    claim = {
        "statement": "Only GitHub URLs are accepted.",
        "review": "Check URL parsing.",
        "sources": [{"path": "cli.rs", **selector}],
    }
    (root / "guide.md").write_text("<!-- claim[hosts] -->\nGitHub only.\n")
    (root / "cumulus.json").write_text(
        json.dumps(
            {"version": 1, "documents": ["guide.md"], "claims": {"hosts": claim}}
        )
    )

    def affected():
        return json.loads(
            subprocess.check_output(
                [sys.executable, CLI, "affected", "--since", "HEAD", "--json"], cwd=root
            )
        )

    assert affected() == []
    code.write_bytes(source(ref))
    return [row["id"] for row in affected()]


def run(repo):
    for name, ref, breaking in CASES:
        results = []
        for selector in ({}, {"contains": 'url.strip_prefix("https://github.com/")'}):
            with TemporaryDirectory() as temp:
                results.append(compare(repo, Path(temp), ref, selector))
        assert results == [["hosts"], ["hosts"] if breaking else []], (name, results)
        print(f"{name}: whole file {len(results[0])}, selected text {len(results[1])}")


if __name__ == "__main__":
    run(sys.argv[1])
