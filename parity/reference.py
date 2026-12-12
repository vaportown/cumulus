#!/usr/bin/env python3
"""Find passages to review when their sources change."""

import argparse
import datetime as dt
import fnmatch
import hashlib
import json
import re
import subprocess
import sys
import tempfile
from graphlib import TopologicalSorter
from pathlib import Path, PurePosixPath

VERSION = "0.1.0"
ID = re.compile(r"[a-z][a-z0-9_-]*(?:\.[a-z0-9_-]+)*")
START = re.compile(r"^\s*(<!--|//|#|\{/\*|/\*)\s*(claim|watch)\[")
END = {"<!--": "-->", "//": "", "#": "", "{/*": "*/}", "/*": "*/"}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON key")
    return obj


def load(text):
    return json.loads(
        text,
        object_pairs_hook=unique,
        parse_constant=lambda _: require(False, "nonfinite number"),
    )


def digest(data):
    return hashlib.sha256(json.dumps(data, sort_keys=True).encode()).hexdigest()


def string(value):
    return isinstance(value, str) and bool(value.strip())


def fields(obj, required, optional=""):
    require(
        isinstance(obj, dict)
        and set(required.split())
        <= obj.keys()
        <= set((required + " " + optional).split()),
        f"expected {required}, optional {optional or 'none'}",
    )


def sequence(obj, key):
    result = obj.get(key, [])
    require(isinstance(result, list), f"{key} must be an array")
    return result


def path(name):
    require(
        string(name)
        and all(ch.isprintable() for ch in name)
        and "\\" not in name
        and ":" not in name
        and all(p not in ("", ".", "..", ".git") for p in name.split("/"))
        and not PurePosixPath(name).is_absolute(),
        "use repository-relative paths",
    )
    return name


def read(root, name):
    file = root
    for part in path(name).split("/"):
        file /= part
        require(not file.is_symlink(), f"{name}: symlinks are unsupported")
    if not file.exists():
        return None
    require(
        file.is_file() and file.stat().st_size <= 8_388_608,
        f"{name}: expected a file up to 8 MiB",
    )
    return file.read_text(encoding="utf8")


def markers(name, lines):
    fence = None
    pending = None
    for n, line in enumerate(lines, 1):
        if name.lower().endswith((".md", ".mdx", ".markdown")):
            if fence:
                if line.strip().rstrip(fence[0]) == "" and len(line.strip()) >= len(
                    fence
                ):
                    fence = None
                continue
            start = re.match(r"^ {0,3}(`{3,}|~{3,})", line)
            if start:
                fence = start[1]
        m = START.match(line)
        if m:
            close = END[m[1]]
            ids, sep, tail = line[m.end() :].partition("]")
            keys = [s.strip() for s in ids.split(",")]
            require(
                not pending
                and sep
                and tail.strip() == close
                and all(ID.fullmatch(i) for i in keys),
                f"{name}:{n}: invalid marker",
            )
            pending = (m[2], keys)
        elif pending and line.strip():
            for key in pending[1]:
                yield key, pending[0], n
            pending = None
    require(not pending, f"{name}: marker has no target")


def validate(config):
    fields(config, "version documents claims")
    require(
        type(config["version"]) is int and config["version"] == 1, "expected version 1"
    )
    docs = [path(p) for p in sequence(config, "documents")]
    require(len(set(docs)) == len(docs), "duplicate document")
    claims = config["claims"]
    require(isinstance(claims, dict) and claims, "expected named claims")
    graph = {}
    for key, c in claims.items():
        require(ID.fullmatch(key), f"invalid id {key}")
        fields(
            c,
            "statement review",
            "sources dependsOn targets maxAgeDays terms scope mentions",
        )
        require(string(c["statement"]) and string(c["review"]), f"{key}: missing text")
        age = c.get("maxAgeDays", 30)
        require(type(age) is int and age > 0, f"{key}: invalid review interval")
        require(string(c.get("scope", "all")), f"{key}: invalid scope")
        require(all(string(t) for t in sequence(c, "terms")), f"{key}: invalid terms")
        require(
            all(string(t) for t in sequence(c, "mentions")), f"{key}: invalid mentions"
        )
        graph[key] = sequence(c, "dependsOn")
        require(
            all(string(d) and d in claims for d in graph[key]),
            f"{key}: unknown dependency",
        )
        sources = sequence(c, "sources")
        require(
            sources or graph[key] or "maxAgeDays" in c,
            f"{key}: add a source or review interval",
        )
        for s in sources:
            fields(s, "path", "contains pointer url repository")
            if "repository" in s:
                require(
                    string(s["repository"]) and ID.fullmatch(s["repository"]),
                    "invalid repository",
                )
            path(s["path"])
            require(
                all(string(v) for v in s.values())
                and not ("contains" in s and "pointer" in s),
                f"{key}: choose one selector",
            )
            if "pointer" in s:
                require(
                    s["pointer"].startswith("/")
                    and not re.search(r"~(?![01])", s["pointer"]),
                    f"{key}: invalid JSON pointer",
                )
        for t in sequence(c, "targets"):
            fields(t, "path quote", "scene")
            require(
                path(t["path"]) and all(string(v) for v in t.values()),
                f"{key}: target needs a document and a unique quote",
            )
    return list(TopologicalSorter(graph).static_order())


def project(source, text):
    if text is None:
        return None, "missing"
    if "contains" in source:
        found = source["contains"] in text
        return found, None if found else "expected text absent"
    if "pointer" in source:
        value = load(text)
        for token in source["pointer"][1:].split("/"):
            token = token.replace("~1", "/").replace("~0", "~")
            if (
                isinstance(value, list)
                and re.fullmatch("0|[1-9][0-9]*", token)
                and int(token) < len(value)
            ):
                value = value[int(token)]
            elif isinstance(value, dict) and token in value:
                value = value[token]
            else:
                return None, "pointer missing"
        return value, None
    return text, None


def documents(root, patterns):
    """Expand patterns against tracked files, without following directory symlinks."""
    tracked = None
    names = set()
    for pattern in patterns:
        if "*" not in pattern:
            names.add(pattern)
            continue
        if tracked is None:
            tracked = subprocess.check_output(
                ["git", "-C", root, "ls-files", "-z"], encoding="utf8"
            ).split("\0")[:-1]
        matches = {n for n in tracked if fnmatch.fnmatchcase(n, pattern)}
        require(matches, f"{pattern}: no tracked documents")
        names.update(matches)
    return sorted(names)


def context(target, docs):
    """Bind evidence to the containing paragraph, independently of line numbers."""
    lines = docs[target["path"]]
    start = target["line"] - 1
    end = start + 1 + target["text"].count("\n")
    if target["path"].lower().endswith((".md", ".mdx", ".markdown", ".txt")):
        while start and lines[start - 1].strip() and not START.match(lines[start - 1]):
            start -= 1
        while end < len(lines) and lines[end].strip() and not START.match(lines[end]):
            end += 1
    return [target["path"], target["kind"], lines[start:end]]


def analyze(root, config, base=None, records=None, today=None, repos=None):
    order = validate(config)
    today = today or dt.datetime.now(dt.UTC).date()
    docs = {}
    claims = config["claims"]
    occurrences = {k: [] for k in claims}
    for name in documents(root, config["documents"]):
        text = read(root, name)
        require(text is not None, f"{name}: document missing")
        lines = docs[name] = text.splitlines()
        for k, kind, n in markers(name, lines):
            require(k in claims, f"{name}:{n}: unknown claim {k}")
            occurrences[k].append(
                dict(path=name, line=n, kind=kind, text=lines[n - 1].strip())
            )
    rows = {}
    for key in order:
        c = claims[key]
        reasons, problems, inputs = [], [], {}
        for t in c.get("targets", []):
            name, quote = t["path"], t["quote"]
            require(name in docs, f"{name}: target outside documents")
            text = "\n".join(docs[name])
            pos = text.find(quote)
            require(
                pos >= 0 and text.find(quote, pos + 1) < 0,
                f"{name}: {key} quote missing or ambiguous",
            )
            occurrences[key].append(
                dict(
                    path=name,
                    line=1 + text.count("\n", 0, pos),
                    text=quote,
                    kind="quote",
                    scene=t.get("scene"),
                )
            )
        if c.get("mentions"):
            for name, lines in docs.items():
                for n, line in enumerate(lines, 1):
                    if any(term in line for term in c["mentions"]):
                        occurrences[key].append(
                            dict(path=name, line=n, kind="watch", text=line.strip())
                        )
        for s in c.get("sources", []):
            name = s["path"]
            repo = s.get("repository")
            source_root = (repos or {}).get(repo) if repo else root
            require(source_root, f"bind {repo} with --repo {repo}=PATH")
            value, error = project(s, read(source_root, name))
            inputs[digest(s)] = digest(value)
            if error:
                problems.append(f"{name} {error}")
            elif base and base[0] == repo:
                old, missing = project(s, base[1](name))
                if missing or digest(old) != digest(value):
                    reasons.append(f"{name} changed")
        for dep in c.get("dependsOn", []):
            inputs[dep] = rows[dep]["fingerprint"]
            if rows[dep]["status"] != "ok":
                reasons.append(f"review {dep}")
        targets = occurrences[key]
        if not targets and not any(
            key in other.get("dependsOn", []) for other in claims.values()
        ):
            problems.append("no occurrences")
        fp = digest([c, inputs, [context(t, docs) for t in targets]])
        assessment = None
        record = (records or {}).get(key)
        if key in (records or {}):
            fields(record, "date fingerprint assessment evidence")
            require(
                string(record["date"])
                and string(record["fingerprint"])
                and re.fullmatch("[0-9a-f]{64}", record["fingerprint"]),
                f"{key}: expected a review date and SHA-256 fingerprint",
            )
            days = (today - dt.date.fromisoformat(record["date"])).days
            require(
                days >= 0
                and string(record["evidence"])
                and record["assessment"]
                in ("supported", "contradicted", "inconclusive"),
                f"{key}: invalid assessment",
            )
            if record["fingerprint"] != fp:
                reasons.append("evidence inputs changed")
            else:
                assessment = record["assessment"]
                if assessment != "supported":
                    reasons.append(assessment)
                if days >= c.get("maxAgeDays", 30):
                    reasons.append("review due")
        elif "maxAgeDays" in c:
            reasons.append("first review due")
        rows[key] = dict(
            id=key,
            status="failed" if problems else "review" if reasons else "ok",
            reasons=problems + reasons,
            fingerprint=fp,
            assessment=assessment,
            occurrences=targets,
            **c,
        )
    require(not (set(records or {}) - set(rows)), "review for unknown claim")
    return rows, docs


def git_base(root, ref):
    def git(*args):
        return subprocess.check_output(
            ["git", "-C", root, *args], text=True, encoding="utf8"
        )

    commit = git("rev-parse", "--verify", "--end-of-options", ref + "^{commit}").strip()
    require(not git("rev-parse", "--show-prefix").strip(), "run at the repository root")

    def lookup(name):
        spec = commit + ":" + path(name)
        if not git("ls-tree", "-z", commit, "--", ":(literal)" + name):
            return None
        require(
            int(git("cat-file", "-s", spec)) <= 8_388_608, f"{name}: base over 8 MiB"
        )
        return git("cat-file", "blob", spec)

    return lookup


def demo(root):
    files = {
        "README.md": "<!-- claim[cli.platforms] -->\nThe CLI runs on macOS and Linux.",
        "install.md": "# Install\n\n<!-- claim[cli.platforms] -->\nDownload the Linux build.",
    }
    for name, body in files.items():
        (root / name).write_text(body, encoding="utf8")
    (root / "platforms.json").write_text('{"os":["macOS"]}', encoding="utf8")
    config = dict(
        version=1,
        documents=list(files),
        claims={
            "cli.platforms": dict(
                statement="The CLI ships for Linux.",
                sources=[dict(path="platforms.json", pointer="/os")],
                review="Check the release targets.",
            )
        },
    )
    return analyze(root, config, (None, lambda _: '{"os":["macOS","Linux"]}'))[0]


def report(rows, machine):
    if machine:
        print(json.dumps(list(rows), indent=2))
        return
    for row in rows:
        print("  ".join([row["status"], row["id"], *row["reasons"]]))
        seen = {}
        for t in row["occurrences"]:
            seen.setdefault((t["path"], t["text"]), []).append(str(t["line"]))
        for (name, text), numbers in seen.items():
            print(f"  {name}:{','.join(numbers)}  {text}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", action="version", version=VERSION)
    sub = parser.add_subparsers(dest="cmd", required=True)
    for cmd, help_text in {
        "demo": "Replay a removed Linux build in a temporary folder",
        "check": "Check markers, sources, and recorded reviews",
        "affected": "Compare source values with a Git revision",
        "find": "Search registered documents, including unmarked lines",
        "scan": "List claims and their occurrences",
        "explain": "Show a claim and its review instructions",
        "candidates": "Find unmarked lines matching claim terms",
        "record": "Print updated reviews to stdout for inspection",
    }.items():
        p = sub.add_parser(cmd, help=help_text)
        p.add_argument("--repo", action="append", default=[], metavar="NAME=PATH")
        if cmd != "record":
            p.add_argument("--json", action="store_true")
        if cmd == "affected":
            p.add_argument("--since", required=True)
            p.add_argument("--in", dest="source_repo", metavar="NAME")
        if cmd in ("explain", "record", "find"):
            p.add_argument("query")
        if cmd == "record":
            p.add_argument(
                "assessment", choices=["supported", "contradicted", "inconclusive"]
            )
            p.add_argument("--evidence", required=True)
    args = parser.parse_args()
    if args.cmd == "demo":
        with tempfile.TemporaryDirectory() as directory:
            report(demo(Path(directory)).values(), args.json)
        return 0
    root = Path.cwd()
    config = read(root, "cumulus.json")
    require(config, "add cumulus.json in this directory or run cumulus demo")
    old = read(root, "cumulus.reviews.json")
    records = load(old) if old is not None else {}
    require(isinstance(records, dict), "invalid reviews")
    today = dt.datetime.now(dt.UTC).date()
    repos = {}
    for binding in args.repo:
        name, _, folder = binding.partition("=")
        require(
            ID.fullmatch(name)
            and folder
            and Path(folder).is_dir()
            and name not in repos,
            "use --repo NAME=PATH once per repository",
        )
        repos[name] = Path(folder).resolve()
    base = None
    if args.cmd == "affected":
        repo = args.source_repo
        require(not repo or repo in repos, "bind the selected repository with --repo")
        base = (repo, git_base(repos.get(repo, root), args.since))
    rows, docs = analyze(root, load(config), base, records, today, repos)
    if args.cmd in ("find", "candidates"):
        hits = []
        for name, lines in docs.items():
            for n, line in enumerate(lines, 1):
                if args.cmd == "find":
                    matches = (
                        [args.query] if args.query.casefold() in line.casefold() else []
                    )
                else:
                    matches = [
                        k
                        for k, row in rows.items()
                        if any(
                            term.casefold() in line.casefold()
                            for term in row.get("terms", [])
                        )
                        and not any(
                            t["path"] == name and t["line"] == n
                            for t in row["occurrences"]
                        )
                    ]
                if matches:
                    hits.append(
                        dict(path=name, line=n, text=line.strip(), matches=matches)
                    )
        if args.json:
            print(json.dumps(hits, indent=2))
        else:
            for hit in hits:
                print("{path}:{line}  {text}".format(**hit))
        return 0
    if args.cmd in ("explain", "record"):
        require(args.query in rows, "unknown claim")
        row = rows[args.query]
        if args.cmd == "record":
            require(string(args.evidence), "supply evidence")
            require(
                args.assessment != "supported" or row["status"] != "failed",
                "resolve failed source checks before recording support",
            )
            records[args.query] = dict(
                date=today.isoformat(),
                fingerprint=row["fingerprint"],
                assessment=args.assessment,
                evidence=args.evidence,
            )
            print(json.dumps(records, indent=2, sort_keys=True))
        elif args.json:
            report([row], True)
        else:
            print(row["statement"])
            report([row], False)
            print(row["review"])
        return 0
    pending = [r for r in rows.values() if r["status"] != "ok"]
    report(rows.values() if args.cmd == "scan" else pending, args.json)
    return int(args.cmd == "check" and bool(pending))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, OSError, RecursionError, subprocess.CalledProcessError) as e:
        print(f"cumulus: {e}", file=sys.stderr)
        sys.exit(2)
