"""Compare the native CLI with the published Python CLI on the same working tree."""

import argparse
import datetime as dt
import hashlib
import json
import re
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tests"))
from cases import generated, invalid, stress, workflow
from cumulus_cli import CLI, ROOT

REFERENCE = Path(__file__).with_name("reference.py").resolve()
SHA256 = "ce0f4605aab3cceffc3051958a17e95d46b3d8528f33a3f895bbb25ed27737b3"


def unique(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("Duplicate key in a JSON report")
    return obj


def difference(expected, actual, path="$"):
    """Preserve JSON types and array order. A mismatch in a private project prints no data."""
    if type(expected) is not type(actual):
        return path
    if isinstance(expected, dict):
        if expected.keys() != actual.keys():
            return path
        for key in expected:
            if where := difference(expected[key], actual[key], f"{path}.{key}"):
                return where
    elif isinstance(expected, list):
        if len(expected) != len(actual):
            return path
        for i, (left, right) in enumerate(zip(expected, actual, strict=True)):
            if where := difference(left, right, f"{path}[{i}]"):
                return where
    elif expected != actual:
        return path
    return None


class Compare:
    def __init__(self, root, bindings=()):
        self.root = root
        self.flags = [item for binding in bindings for item in ("--repo", binding)]
        self.count = 0
        self.case = "project"

    def run(self, command, args):
        return subprocess.run(
            [*command, *args, *self.flags],
            cwd=self.root,
            capture_output=True,
            encoding="utf8",
        )

    @staticmethod
    def validate(label, result, statuses):
        if result.returncode not in statuses:
            raise AssertionError(
                f"{label} expected {statuses}, got exit {result.returncode}"
            )
        if result.returncode == 2:
            if (
                result.stdout
                or not result.stderr.strip()
                or "panicked at" in result.stderr
            ):
                raise AssertionError("Expected a diagnostic on stderr and empty stdout")
        elif result.stderr:
            raise AssertionError("Unexpected stderr on a successful report")

    def __call__(
        self, *args, status=0, hardened=False, missing_hashes=(), caption=None
    ):
        self.count += 1
        statuses = (status,) if isinstance(status, int) else status
        try:
            # Re-run the pair if the two processes observed different UTC dates.
            for _ in range(2):
                day = dt.datetime.now(dt.UTC).date()
                old = self.run([sys.executable, "-I", REFERENCE], args)
                new = self.run([CLI], args)
                if dt.datetime.now(dt.UTC).date() == day:
                    break
            self.validate("Python", old, statuses)
            self.validate("Rust", new, (2,) if hardened else (old.returncode,))
            if new.returncode == 2:
                return None
            if args == ("--version",):
                version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"][
                    "version"
                ]
                if old.stdout.strip() != "0.1.0" or new.stdout.strip() != version:
                    raise AssertionError("Expected the package version")
            elif args == ("--help",):
                for name in (
                    "demo",
                    "scan",
                    "check",
                    "affected",
                    "find",
                    "candidates",
                    "explain",
                    "record",
                ):
                    if name not in old.stdout or name not in new.stdout:
                        raise AssertionError(f"Missing command {name}")
            elif "--json" in args or args[0] == "record":
                expected = json.loads(old.stdout, object_pairs_hook=unique)
                actual = json.loads(new.stdout, object_pairs_hook=unique)
                if missing_hashes:
                    # Missing files and pointers deliberately break the old
                    # missing/null collision. All other fields must still match.
                    def by_id(report):
                        if isinstance(report, list):
                            return {row["id"]: row for row in report}
                        return report

                    for key in missing_hashes:
                        left = by_id(expected)[key]
                        right = by_id(actual)[key]
                        if left["fingerprint"] == right[
                            "fingerprint"
                        ] or not re.fullmatch(r"[0-9a-f]{64}", right["fingerprint"]):
                            raise AssertionError(
                                "Expected a distinct missing-input hash"
                            )
                        left["fingerprint"] = right["fingerprint"]
                if where := difference(expected, actual):
                    raise AssertionError(f"Different JSON at {where}")
                return actual
            else:
                expected = old.stdout
                if caption is not None:
                    # The reference prints this one passage across two rows.
                    # Require a single escaped newline at the same location.
                    if expected.count(caption) != 1 or caption.count("\n") != 1:
                        raise AssertionError("Expected one two-line caption")
                    expected = expected.replace(caption, caption.replace("\n", r"\n"))
                if expected != new.stdout:
                    raise AssertionError("Different text reports")
        except (AssertionError, ValueError) as exc:
            raise AssertionError(f"{self.case}, {' '.join(args)}: {exc}") from exc


def replay(root, bindings, since):
    resolved = []
    for binding in bindings:
        name, separator, path = binding.partition("=")
        if not separator or not path:
            raise ValueError("Use --repo NAME=PATH")
        resolved.append(f"{name}={Path(path).resolve(strict=True)}")
    root = root.resolve(strict=True)
    Compare(root)("--version")
    compare = Compare(root, resolved)
    rows = compare("scan", "--json")
    pending = compare("check", "--json", status=(0, 1))
    compare("explain", rows[0]["id"], "--json")
    compare("find", "vapor", "--json")
    hits = compare("candidates", "--json")
    compare("affected", "--since", since, "--json")
    for binding in bindings:
        compare(
            "affected", "--since", since, "--in", binding.partition("=")[0], "--json"
        )
    count = sum(len(row["occurrences"]) for row in rows)
    print(
        f"Matched {compare.count} reports. Claims {len(rows)}, occurrences {count},"
        f" pending reviews {len(pending)}, candidates {len(hits)}."
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=20261212)
    parser.add_argument("--cases", type=int, default=40)
    parser.add_argument(
        "--stress",
        action="store_true",
        help="Also compare binary64 values and all Unicode case folds",
    )
    parser.add_argument(
        "--project",
        type=Path,
        help="Read a local registry instead of generating fixtures",
    )
    parser.add_argument("--repo", action="append", default=[], metavar="NAME=PATH")
    parser.add_argument("--since", default="HEAD")
    args = parser.parse_args()
    if hashlib.sha256(REFERENCE.read_bytes()).hexdigest() != SHA256:
        raise AssertionError("The Python reference differs from the 0.1.0 release")
    if args.project:
        if args.stress:
            parser.error("--stress uses a generated project")
        replay(args.project, args.repo, args.since)
        return
    if args.repo or args.since != "HEAD":
        parser.error("--repo and --since need --project")
    if args.cases < 0:
        parser.error("--cases must be nonnegative")
    count = 0
    for suite in (workflow, invalid, generated):
        with tempfile.TemporaryDirectory() as directory:
            compare = Compare(Path(directory))
            if suite is generated:
                suite(compare, args.seed, args.cases)
            else:
                suite(compare)
            count += compare.count
    if args.stress:
        with tempfile.TemporaryDirectory() as directory:
            compare = Compare(Path(directory))
            stress(compare, args.seed)
            count += compare.count
    print(
        f"Passed {count} CLI comparisons with seed {args.seed} and {args.cases} generated projects."
    )


if __name__ == "__main__":
    main()
