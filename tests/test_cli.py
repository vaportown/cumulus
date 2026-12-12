import copy
import datetime as dt
import json
import random
import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

CLI = Path(__file__).resolve().parents[1] / "cumulus"
api = runpy.run_path(str(CLI))


class Test(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.doc = self.root / "readme.md"
        self.doc.write_text("<!-- claim[cli.os] -->\nSupports Linux\nand macOS.\n")
        self.source = self.root / "release.json"
        self.source.write_text('{"os":["linux"],"color":true}')
        self.claim = dict(
            statement="Runs on Linux",
            review="Inspect builds",
            sources=[dict(path="release.json", pointer="/os/0")],
        )
        self.config = dict(
            version=1, documents=["readme.md"], claims={"cli.os": self.claim}
        )

    def cli(self, *args, code=0):
        (self.root / "cumulus.json").write_text(json.dumps(self.config))
        p = subprocess.run(
            [sys.executable, CLI, *args], cwd=self.root, capture_output=True, text=True
        )
        self.assertEqual(p.returncode, code, (p.stdout, p.stderr))
        return p.stdout

    def record(self):
        output = self.cli("record", "cli.os", "supported", "--evidence", "Build 17")
        (self.root / "cumulus.reviews.json").write_text(output)
        self.cli("check")

    def test_documented_demo(self):
        output = self.cli("demo")
        self.assertIn(
            "```text\n" + output + "```", (CLI.parent / "README.md").read_text()
        )
        self.assertEqual(
            len(json.loads(self.cli("demo", "--json"))[0]["occurrences"]), 2
        )

    def test_qualifier(self):
        self.doc.write_text("Supports Linux")
        self.claim["targets"] = [dict(path="readme.md", quote="Supports Linux")]
        self.record()
        self.doc.write_text("Deprecated: Supports Linux")
        self.cli("check", code=1)

    def test_paragraph(self):
        self.record()
        self.doc.write_text("\n" + self.doc.read_text())
        self.cli("check")
        self.doc.write_text(self.doc.read_text().replace("macOS", "Windows"))
        self.cli("check", code=1)

    def test_selector(self):
        self.record()
        self.source.write_text('{"os":["linux"],"color":false}')
        self.cli("check")
        self.source.write_text('{"os":["bsd"]}')
        self.cli("check", code=1)
        self.source.write_text("{}")
        self.assertIn("pointer missing", self.cli("check", code=1))

    def test_fences(self):
        self.doc.write_text(
            "```md\n<!-- claim[bad] -->\ntext\n```\n" + self.doc.read_text()
        )
        self.cli("check")
        self.doc.write_text("// claim[typo]\ntext")
        self.cli("check", code=2)

    def test_bad_record(self):
        self.record()
        file = self.root / "cumulus.reviews.json"
        original = file.read_text()
        for field, bad in (("date", None), ("fingerprint", []), ("fingerprint", "x")):
            data = json.loads(original)
            data["cli.os"][field] = bad
            file.write_text(json.dumps(data))
            self.cli("check", code=2)

    def test_age(self):
        self.claim["maxAgeDays"] = 10
        self.cli("check", code=1)
        self.record()
        review = json.loads((self.root / "cumulus.reviews.json").read_text())
        for days in (9, 10):
            today = dt.date.fromisoformat(review["cli.os"]["date"]) + dt.timedelta(
                days=days
            )
            rows, _ = api["analyze"](
                self.root, self.config, records=review, today=today
            )
            self.assertEqual(rows["cli.os"]["status"], "ok" if days < 10 else "review")

    def test_graph(self):
        self.config["claims"]["child"] = dict(
            statement="Install", review="Read", dependsOn=["cli.os"]
        )
        self.doc.write_text("// watch[child]\nInstall")
        self.source.unlink()
        self.assertIn("review cli.os", self.cli("check", code=1))
        self.claim["dependsOn"] = ["child"]
        self.cli("check", code=2)

    def test_scene(self):
        self.claim["targets"] = [dict(path="readme.md", quote="Linux", scene="install")]
        self.assertIn("install", self.cli("scan", "--json"))
        self.doc.write_text("Linux twice Linux")
        self.cli("check", code=2)

    def test_missing(self):
        self.claim["sources"] = [dict(path="release.json", contains="windows")]
        self.cli("check", code=1)
        self.doc.write_text("Unmarked")
        self.assertIn("no occurrences", self.cli("check", code=1))

    def test_cross_repo(self):
        self.claim["sources"][0]["repository"] = "upstream"
        self.cli("check", code=2)
        self.cli("check", "--repo", "upstream=.")

    def test_invalid(self):
        self.doc.unlink()
        self.doc.symlink_to(self.source)
        self.cli("check", code=2)
        for bad in ("../oops", ".git/config", "/tmp", "x//y", "a/./b"):
            self.config["documents"] = [bad]
            self.cli("check", code=2)
        with self.assertRaises(ValueError):
            api["load"]('{"key":1,"key":2}')

    def test_impact(self):
        for old, expected in [
            ('{"os":["linux"]}', "ok"),
            ('{"os":["bsd"]}', "review"),
            (None, "review"),
        ]:
            rows, _ = api["analyze"](
                self.root, self.config, (None, lambda _, old=old: old)
            )
            self.assertEqual(rows["cli.os"]["status"], expected)

    def test_mentions(self):
        self.claim["mentions"] = ["Linux"]
        self.doc.write_text("Linux\nLinux")
        self.assertIn("readme.md:1,2", self.cli("scan"))
        self.assertEqual(
            len(json.loads(self.cli("scan", "--json"))[0]["occurrences"]), 2
        )

    def test_real_git(self):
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
                "Initial",
            ],
        ):
            subprocess.run(["git", *args], cwd=self.root, check=True)
        self.config["documents"] = ["*.md"]
        self.assertEqual(self.cli("affected", "--since", "HEAD"), "")
        self.source.write_text('{"os":["bsd"]}')
        self.assertIn("release.json changed", self.cli("affected", "--since", "HEAD"))
        self.cli("affected", "--since", "missing", code=2)

    def test_mutations(self):
        rng = random.Random(33)
        for _ in range(300):
            variant = copy.deepcopy(self.config)
            claim = variant["claims"]["cli.os"]
            target = rng.choice([variant, claim, claim["sources"][0]])
            key = rng.choice(list(target))
            target[key] = rng.choice([None, 1, [], {}, "", ["."], False])
            try:
                api["analyze"](self.root, variant)
            except ValueError:
                pass


if __name__ == "__main__":
    unittest.main()
