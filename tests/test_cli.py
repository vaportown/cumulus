import copy
import datetime as dt
import json
import os
import random
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from cumulus_cli import CLI, ROOT, snapshot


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

    def cli(self, *args, code=0, raw=None, stdin=None):
        (self.root / "cumulus.json").write_text(
            json.dumps(self.config) if raw is None else raw
        )
        p = subprocess.run(
            [CLI, *args], cwd=self.root, input=stdin, capture_output=True, text=True
        )
        self.assertEqual(p.returncode, code, (p.stdout, p.stderr))
        if code == 2:
            self.assertEqual(p.stdout, "")
            self.assertTrue(p.stderr.strip())
        return p.stdout

    def save_review(self, key="cli.os", verdict="supported", *args):
        output = self.cli("record", key, verdict, "--evidence", "Build 17", *args)
        (self.root / "cumulus.reviews.json").write_text(output)

    def record(self):
        self.save_review()
        self.cli("check")

    def test_documented_demo(self):
        output = self.cli("demo")
        self.assertIn("```text\n" + output + "```", (ROOT / "README.md").read_text())
        self.assertEqual(
            len(json.loads(self.cli("demo", "--json"))[0]["occurrences"]), 2
        )

    def test_start_with_a_report_then_require_one_review(self):
        help_text = self.cli("--help")
        command = "cumulus affected --since HEAD"
        self.assertIn(command, help_text)
        args = command.split()[1:]
        self.doc.write_text(self.doc.read_text() + "\nThe sample uses color.\n")
        self.config["claims"]["cli.color"] = dict(
            statement="The sample uses color",
            review="Inspect the theme",
            sources=[dict(path="release.json", pointer="/color")],
            targets=[dict(path="readme.md", quote="The sample uses color.")],
        )
        self.cli("check")
        snapshot(self.root)
        self.source.write_text('{"os":["bsd"],"color":false}')
        output = self.cli(*args)
        self.assertIn("cli.os", output)
        self.assertIn("cli.color", output)
        self.assertFalse((self.root / "cumulus.reviews.json").exists())
        self.cli("check")
        self.claim["maxAgeDays"] = 30
        pending = self.cli("check", code=1)
        self.assertIn("cli.os", pending)
        self.assertNotIn("cli.color", pending)
        self.source.write_text('{"os":["linux"],"color":false}')
        self.assertIn("cumulus prepare cli.platforms", self.cli("prepare", "--help"))
        packet = json.loads(self.cli("prepare", "cli.os"))
        self.assertEqual(list(packet["decisions"]), ["cli.os"])
        packet["decisions"]["cli.os"].update(assessment="supported", evidence="Build 17")
        saved = self.cli("record-batch", stdin=json.dumps(packet))
        self.assertEqual(list(json.loads(saved)), ["cli.os"])
        (self.root / "cumulus.reviews.json").write_text(saved)
        self.cli("check")
        self.assertEqual(list(json.loads(self.cli("prepare"))["decisions"]), ["cli.color"])
        self.assertIn("cli.color", self.cli(*args))
        self.assertIn("cli.color", self.cli("check", "--since", "HEAD", code=1))
        self.assertIn("cli.color", self.cli("check", "--require-reviews", code=1))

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
        file = self.root / "cumulus.reviews.json"
        review = json.loads(file.read_text())
        for days in (9, 10):
            # If midnight passes between writing the fixture and reading it, retry.
            for _ in range(2):
                today = dt.datetime.now(dt.UTC).date()
                review["cli.os"]["date"] = (today - dt.timedelta(days=days)).isoformat()
                file.write_text(json.dumps(review))
                rows = json.loads(self.cli("scan", "--json"))
                if today == dt.datetime.now(dt.UTC).date():
                    break
            self.assertEqual(rows[0]["status"], "ok" if days < 10 else "review")

    def test_require_reviews_covers_every_claim_without_changing_fingerprints(self):
        self.config["claims"]["install"] = dict(
            statement="Install", review="Read", dependsOn=["cli.os"]
        )
        self.doc.write_text(self.doc.read_text() + "\n// watch[install]\nInstall")
        records = self.root / "cumulus.reviews.json"
        strict = ("check", "--require-reviews", "--json")

        def fingerprints(rows):
            return {row["id"]: row["fingerprint"] for row in rows}

        original = fingerprints(json.loads(self.cli("scan", "--json")))
        for state in ("missing", "empty"):
            with self.subTest(records=state):
                if state == "empty":
                    records.write_text("{}")
                self.cli("check")
                rows = json.loads(self.cli(*strict, code=1))
                self.assertEqual(fingerprints(rows), original)
                self.assertTrue(all(row["status"] == "review" for row in rows))
        self.save_review()
        rows = json.loads(self.cli(*strict, code=1))
        self.assertEqual([row["id"] for row in rows], ["install"])
        for verdict in ("contradicted", "inconclusive"):
            self.save_review("install", verdict)
            self.cli(*strict, code=1)
        self.save_review("install")
        self.assertEqual(json.loads(self.cli(*strict)), [])
        saved = json.loads(records.read_text())
        for field, value in (("date", "2000-01-01"), ("fingerprint", "0" * 64)):
            with self.subTest(invalidated=field):
                bad = copy.deepcopy(saved)
                bad["install"][field] = value
                records.write_text(json.dumps(bad))
                self.assertEqual(
                    json.loads(self.cli(*strict, code=1))[0]["id"], "install"
                )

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

    def test_duplicate_key(self):
        raw = json.dumps(self.config).replace(
            '"version": 1', '"version": 1, "version": 1'
        )
        self.cli("check", code=2, raw=raw)

    def test_missing_base(self):
        value = self.source.read_bytes()
        self.source.unlink()
        snapshot(self.root)
        self.source.write_bytes(value)
        rows = json.loads(self.cli("affected", "--since", "HEAD", "--json"))
        self.assertEqual(rows[0]["status"], "review")
        self.assertEqual(rows[0]["reasons"], ["release.json changed"])

    def test_mentions(self):
        self.claim["mentions"] = ["Linux"]
        self.doc.write_text("Linux\nLinux")
        self.assertIn("readme.md:1,2", self.cli("scan"))
        self.assertEqual(
            len(json.loads(self.cli("scan", "--json"))[0]["occurrences"]), 2
        )

    def test_real_git(self):
        snapshot(self.root)
        self.config["documents"] = ["*.md"]
        self.assertEqual(self.cli("affected", "--since", "HEAD"), "")
        self.source.write_text('{"os":["linux"]}')
        self.assertEqual(self.cli("affected", "--since", "HEAD"), "")
        self.source.write_text('{"os":["bsd"]}')
        self.assertIn("release.json changed", self.cli("affected", "--since", "HEAD"))
        self.cli("affected", "--since", "missing", code=2)

    def test_summary_preserves_counts_and_omits_passages(self):
        self.claim["mentions"] = ["Linux"]
        self.doc.write_text("Linux release\nLinux release")
        snapshot(self.root)
        self.source.write_text("{}")
        for args, code in [
            (("scan",), 0),
            (("check",), 1),
            (("affected", "--since", "HEAD"), 0),
        ]:
            with self.subTest(command=args[0]):
                full = json.loads(self.cli(*args, "--json", code=code))[0]
                summary = self.cli(*args, "--json", "--summary", code=code)
                row = {
                    key: full[key] for key in ("id", "status", "reasons", "fingerprint")
                }
                row["occurrenceCount"] = 2
                self.assertEqual(json.loads(summary), [row])
                text = self.cli(*args, "--summary", code=code)
                self.assertIn("occurrences=2", text)
                self.assertNotIn("Linux release", text)
                self.assertNotIn("readme.md", text)

    def test_terminal_controls_are_escaped_only_in_text(self):
        passage = "Linux \x1b \u202e build"
        self.doc.write_text(f"// claim[cli.os]\n{passage}")
        for args in [("scan",), ("find", "Linux")]:
            with self.subTest(command=args[0]):
                report = self.cli(*args)
                self.assertNotIn("\x1b", report)
                self.assertNotIn("\u202e", report)
                row = json.loads(self.cli(*args, "--json"))[0]
                hit = row["occurrences"][0] if args[0] == "scan" else row
                self.assertEqual(hit["text"], passage)

    def test_git_hook_environment_cannot_redirect_history(self):
        snapshot(self.root)
        with tempfile.TemporaryDirectory() as directory:
            other = Path(directory)
            (other / self.source.name).write_text('{"os":["bsd"]}')
            snapshot(other)
            with patch.dict(
                os.environ, GIT_DIR=str(other / ".git"), GIT_WORK_TREE=directory
            ):
                self.assertEqual(self.cli("affected", "--since", "HEAD"), "")

    def test_check_since(self):
        snapshot(self.root)
        gate = ("check", "--since", "HEAD", "--json")
        self.source.write_text('{"os":["linux"],"color":false}')
        self.assertEqual(json.loads(self.cli(*gate)), [])
        self.source.write_text('{"os":["bsd"]}')
        self.cli("check")
        self.assertEqual(json.loads(self.cli(*gate, code=1))[0]["id"], "cli.os")
        for verdict in ("inconclusive", "contradicted"):
            self.save_review("cli.os", verdict)
            self.assertEqual(
                json.loads(self.cli(*gate, code=1))[0]["assessment"], verdict
            )
        self.doc.write_text("<!-- claim[cli.os] -->\nSupports BSD.")
        self.save_review()
        self.assertEqual(json.loads(self.cli(*gate)), [])
        self.assertIn("release.json changed", self.cli("affected", "--since", "HEAD"))
        file = self.root / "cumulus.reviews.json"
        review = json.loads(file.read_text())
        review["cli.os"]["date"] = "2000-01-01"
        file.write_text(json.dumps(review))
        self.assertIn("review due", json.loads(self.cli(*gate, code=1))[0]["reasons"])
        self.save_review()
        self.doc.write_text("<!-- claim[cli.os] -->\nSupports Linux.")
        self.cli(*gate, code=1)
        self.cli("check", "--since", "missing", code=2)

    def test_check_since_in_bound_repository(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            upstream = root / self.source.name
            upstream.write_bytes(self.source.read_bytes())
            snapshot(root)
            self.claim["sources"][0]["repository"] = "release"
            flags = ("--repo", f"release={directory}")
            gate = ("check", "--since", "HEAD", "--in", "release", *flags)
            self.cli(*gate)
            upstream.write_text('{"os":["linux-arm64"]}')
            self.cli(*gate, code=1)
            self.save_review("cli.os", "supported", *flags)
            self.cli(*gate)
            upstream.unlink()
            self.cli(*gate, code=1)

    def test_reviewing_a_parent_does_not_renew_child_evidence(self):
        self.config["claims"]["child"] = dict(
            statement="Install", review="Read", dependsOn=["cli.os"]
        )
        self.doc.write_text(self.doc.read_text() + "\n// watch[child]\nInstall")
        snapshot(self.root)
        self.save_review("child")
        self.source.write_text('{"os":["linux-arm64"]}')
        gate = ("check", "--since", "HEAD", "--json")
        rows = json.loads(self.cli(*gate, code=1))
        self.assertEqual([r["id"] for r in rows], ["cli.os", "child"])
        self.assertIn("review cli.os", rows[1]["reasons"])
        self.save_review("cli.os")
        rows = json.loads(self.cli(*gate, code=1))
        self.assertEqual([r["id"] for r in rows], ["child"])
        self.assertIn("evidence inputs changed", rows[0]["reasons"])
        self.save_review("child")
        self.cli(*gate)

    def test_failed_source_blocks_support_through_dependencies(self):
        for key, parent in (("child", "cli.os"), ("leaf", "child")):
            self.config["claims"][key] = dict(
                statement="Install", review="Read", dependsOn=[parent]
            )
        self.doc.write_text("// watch[leaf]\nInstall")
        self.source.unlink()
        rows = json.loads(self.cli("scan", "--json"))
        self.assertEqual([r["status"] for r in rows], ["failed", "review", "review"])
        for key in ("child", "leaf"):
            self.cli("record", key, "supported", "--evidence", "Build 17", code=2)
        self.save_review("leaf", "inconclusive")

    def test_mutations(self):
        rng = random.Random(33)
        for _ in range(300):
            variant = copy.deepcopy(self.config)
            claim = variant["claims"]["cli.os"]
            target = rng.choice([variant, claim, claim["sources"][0]])
            key = rng.choice(list(target))
            target[key] = rng.choice([None, 1, [], {}, "", ["."], False])
            code = 2
            if key == "pointer" and target[key] == "":
                # The empty pointer selects the complete release object.
                self.cli("check", raw=json.dumps(variant))
                target[key] = "/os/~2"
            elif variant == self.config:
                code = 0
            elif key == "documents" and variant[key] == []:
                code = 1
            with self.subTest(field=key, value=target[key]):
                self.cli("check", code=code, raw=json.dumps(variant))


if __name__ == "__main__":
    unittest.main()
