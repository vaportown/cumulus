"""Fixtures for a repository change, invalid registries, and seeded dependency graphs."""

import json
import math
import random
import struct
import unicodedata

from cumulus_cli import snapshot


def save(file, value):
    file.write_text(json.dumps(value, ensure_ascii=False), encoding="utf8")


def claim(**fields):
    return dict(
        statement="The release includes Linux.", review="Inspect the assets.", **fields
    )


def workflow(compare):
    compare.case = "commands"
    for args in [("--help",), ("--version",), ("demo",), ("demo", "--json")]:
        compare(*args)
    for args in [
        ("check",),
        ("affected",),
        ("explain",),
        ("find",),
        ("scan", "--bogus"),
    ]:
        compare(*args, status=2)

    compare.case = "repository and video"
    root = compare.root
    upstream = root / "release assets"
    upstream.mkdir()
    published = upstream / "build.json"
    save(published, {"os/targets": {"~1": ["Linux", "macOS"]}, "theme": "grey"})
    snapshot(upstream)
    # The nested checkout stays outside the document patterns and the Git fixture.
    (root / ".gitignore").write_text("release assets/\n")
    (root / "docs/guide").mkdir(parents=True)
    guide = root / "docs/guide/東京.md"
    guide.write_text(
        "~~~md\n<!-- claim[example] -->\nLinux\n~~~\n"
        "<!-- claim[cli.support,ship.guide] -->\n\n"
        "  Install Linux.\r\nCheck the build.\r\n\r\nUnmarked Straße Σ café\n"
    )
    (root / "docs/page.mdx").write_text(
        "   ````tsx\n// claim[example]\n```\n// claim[example]\n````\n"
        "{/* watch[ship.guide] */}\nInstall Linux.\n"
    )
    (root / "docs/api.markdown").write_text("# claim[api]\rRun the installer.\r")
    (root / "install.rs").write_text(
        "/* claim[api] */\ninstall();\n// watch[api]\ninstall();\n"
        "\x1f//\x1fwatch[\x1fapi\x1f]\x1f\n\x1f\n\x1finstall();\x1f\n"
    )
    (root / "scene.txt").write_text(
        "Narration\nDownload Linux.\nPick a build.\n\nSubtitles\nClip 7\nClip 7\n"
    )
    selector = root / "targets [1].txt"
    selector.write_bytes(b"stable\r\nlinux\r\n")
    config = dict(
        version=1,
        documents=[
            "docs/*.m[d]",
            "docs/p?ge*.mdx",
            "docs/*.markdown",
            "install.rs",
            "scene.txt",
        ],
        claims={
            "ship.guide": claim(dependsOn=["cli.support", "api"], terms=["linux"]),
            "scene": claim(
                dependsOn=["ship.guide"],
                mentions=["Clip"],
                terms=["Linux", "STRASSE"],
                targets=[
                    dict(
                        path="scene.txt",
                        quote="Download Linux.\nPick a build.",
                        scene="intro.🎬",
                    )
                ],
            ),
            "api": claim(sources=[dict(path=selector.name)]),
            "cli.support": claim(
                sources=[
                    dict(
                        path=published.name,
                        repository="release",
                        pointer="/os~1targets/~01/0",
                        url="https://example.org/build",
                    )
                ],
                scope="Linux x86_64",
                terms=["STRASSE", "σ"],
                maxAgeDays=10,
            ),
        },
    )
    save(root / "cumulus.json", config)
    snapshot(root)
    (root / "docs/untracked.md").write_text("<!-- claim[unknown] -->\nUntracked\n")
    compare("check", status=2)
    compare.flags = ["--repo", "release=release assets"]
    for args in [
        ("scan",),
        ("check",),
        ("candidates",),
        ("find", "STRASSE"),
        ("find", "ς"),
        ("explain", "scene"),
        ("affected", "--since", "HEAD"),
    ]:
        for extra in [(), ("--json",)]:
            caption = None
            if not extra and args[0] in {"scan", "check", "explain", "affected"}:
                caption = "  scene.txt:2  Download Linux.\nPick a build."
            compare(*args, *extra, status=int(args[0] == "check"), caption=caption)
    for args in [
        ("explain", "missing"),
        ("check", "--repo", "release=."),
        ("affected", "--since", "HEAD", "--in", "missing"),
        ("affected", "--since", "unknown-revision"),
        ("record", "scene", "maybe", "--evidence", "Build 17"),
        ("record", "scene", "supported", "--evidence", " "),
        ("record", "scene", "supported", "--evidence", "\x1f"),
        ("record", "scene", "supported"),
    ]:
        compare(*args, status=2)

    compare.case = "unused checkout"
    compare(
        "affected",
        "--since",
        "HEAD",
        "--in",
        "unused",
        "--repo",
        "unused=.",
        hardened=True,
    )
    compare.case = "review history"
    compare(
        "record",
        "ship.guide",
        "supported",
        "--evidence",
        "Pending parent",
        hardened=True,
    )
    file = root / "cumulus.reviews.json"
    for key, verdict in [
        ("cli.support", "supported"),
        ("ship.guide", "supported"),
        ("scene", "contradicted"),
        ("scene", "inconclusive"),
        ("scene", "supported"),
    ]:
        previous = file.read_bytes() if file.exists() else None
        record = compare("record", key, verdict, "--evidence", "Build 17 · 東京 🚀")
        if previous != (file.read_bytes() if file.exists() else None):
            raise AssertionError("record changed the saved evidence")
        save(file, record)
        compare("check", "--json", status=int(verdict != "supported"))
    record["cli.support"]["date"] = "2000-02-29"
    save(file, record)
    compare("check", "--json", status=1)
    save(file, compare("record", "cli.support", "supported", "--evidence", "Build 18"))
    guide.write_text("\n" + guide.read_text())
    selector.write_bytes(b"stable\nlinux\n")
    compare("check", "--json")
    original = guide.read_text()
    guide.write_text(original.replace("Check the build.", "Check the preview."))
    compare("check", "--json", status=1)
    guide.write_text(original)
    compare.case = "cross-repository changes"
    for platform, theme in [("Linux", "blue"), ("macOS", "blue")]:
        save(published, {"os/targets": {"~1": [platform]}, "theme": theme})
        compare("affected", "--since", "HEAD", "--in", "release", "--json")
    published.unlink()
    compare(
        "check",
        "--json",
        status=1,
        missing_hashes=("cli.support", "ship.guide", "scene"),
    )
    compare("record", "cli.support", "supported", "--evidence", "Build 19", status=2)
    compare(
        "record",
        "cli.support",
        "inconclusive",
        "--evidence",
        "Missing build",
        missing_hashes=("cli.support",),
    )
    compare(
        "record", "ship.guide", "supported", "--evidence", "Build 19", hardened=True
    )


def invalid(compare):
    root = compare.root
    registry = root / "cumulus.json"
    doc = root / "doc.md"
    text = "<!-- claim[a] -->\naaa\n"
    doc.write_text(text)
    source = root / "catalog.json"
    source.write_text('{"os":"Linux"}')
    repo = dict(version=1, documents=[doc.name])
    selector = dict(path=source.name, pointer="/os")
    valid = claim(sources=[selector])

    def config(**changes):
        return dict(repo, claims={"a": {**valid, **changes}})

    for index, data in enumerate(
        [
            [],
            {},
            dict(config(), version=True),
            dict(config(), claims={}),
            dict(config(), claims={"A": valid}),
            dict(config(), unknown=1),
            dict(config(), documents=[doc.name, doc.name]),
            dict(config(), documents=["../file"]),
            dict(config(), documents=[".git/HEAD"]),
            dict(config(), documents=["bad\\file"]),
            dict(config(), documents=["/root"]),
            config(review=" "),
            config(review="\x1f"),
            config(raw={}),
            config(scope=""),
            config(scope=None),
            config(maxAgeDays=None),
            config(maxAgeDays=False),
            config(maxAgeDays=0),
            config(sources=[]),
            config(dependsOn=["a"]),
            config(dependsOn=["missing"]),
            config(sources=[dict(selector, contains="x")]),
            config(sources=[dict(selector, raw={})]),
            config(sources=[dict(selector, pointer=None)]),
            config(sources=[dict(selector, url=None)]),
            config(sources=[dict(selector, repository=None)]),
            config(sources=[[source.name]]),
            config(sources=[dict(selector, pointer="/~2")]),
            config(sources=[dict(selector, pointer="os")]),
            config(terms="Linux"),
            config(mentions=[None]),
            config(targets=[dict(path=doc.name, quote="aa")]),
            config(targets=[dict(path=doc.name, quote="aaa", scene=None)]),
            config(targets=[[doc.name, "aaa"]]),
            config(targets=[dict(path="other.md", quote="missing")]),
        ]
    ):
        compare.case = f"invalid registry {index}"
        save(registry, data)
        compare("check", "--json", status=2)
    for raw in [b"", b"{", b'{"version":1,"version":1}', b"\xff"]:
        registry.write_bytes(raw)
        compare("check", status=2)
    compare.case = "Git metadata"
    save(registry, config(sources=[dict(path=".GiT/ignored")]))
    compare("check", status=1, hardened=True)
    save(registry, config())
    compare.case = "invalid markers"
    for raw in [
        "<!-- claim[a] -->",
        "// watch[b]\nx",
        "# claim[a]\n# watch[a]\nx",
        "/* claim[a]\nx",
        "// claim[a,]\nx",
    ]:
        doc.write_text(raw)
        compare("check", status=2)
    doc.write_text(text)
    compare.case = "invalid reviews"
    file = root / "cumulus.reviews.json"
    record = dict(
        date="2020-01-01",
        fingerprint="0" * 64,
        assessment="supported",
        evidence="Release log",
    )
    for data in [
        [],
        {"unknown": record},
        {"a": None},
        {"a": dict(record, date="9999-12-31")},
        {"a": dict(record, date="2021-02-29")},
        {"a": dict(record, evidence="")},
        {"a": dict(record, evidence="\x1f")},
        {"a": dict(record, assessment="unknown")},
        {"a": dict(record, fingerprint="A" * 64)},
    ]:
        save(file, data)
        compare("check", status=2)
    save(file, {"a": dict(record, date="20200101")})
    compare("check", status=1, hardened=True)
    file.unlink()
    compare.case = "numeric and string fingerprints"
    tokens = [
        "-0",
        "-0.0",
        "1e-4",
        "1e-5",
        "1e15",
        "1e16",
        "1e100",
        "5e-324",
        "1.7976931348623157e308",
        "18446744073709551617",
        "-" + "9" * 4300,
        r'{"$serde_json::private::Number":"123","a":"\u007f\f\b"}',
    ]
    source.write_text('{"os":[' + ",".join(tokens) + "]}")
    compare("scan", "--json")
    compare.case = "source bounds"
    source.write_text('{"os":' + "[" * 65 + "0" + "]" * 65 + "}")
    compare("check", hardened=True)
    for raw in [
        b'{"os":1,"os":2}',
        rb'{"os":1,"\u006fs":2}',
        b'{"os":NaN}',
        b'{"os":Infinity}',
        b"\x80",
    ]:
        source.write_bytes(raw)
        compare("check", status=2)
    source.write_text('{"os":1e999}')
    compare("check", hardened=True)
    with source.open("wb") as output:
        output.truncate(8_388_609)
    compare("check", status=2)
    source.unlink()
    source.symlink_to(doc.name)
    compare("check", status=2)
    (root / "link").symlink_to(".", target_is_directory=True)
    save(registry, config(sources=[dict(path="link/doc.md")]))
    compare("check", status=2)
    compare.case = "historical symlink"
    save(registry, config(sources=[dict(path=source.name)]))
    snapshot(root)
    source.unlink()
    source.write_text("Release 18")
    compare("affected", "--since", "HEAD", "--json", hardened=True)


def generated(compare, seed, cases):
    root = compare.root
    rng = random.Random(seed)
    samples = ["Straße", "cafe\u0301", "İ", "東京", "ς", "🔬", "ﬃ", "Ёжик"]
    values = [
        None,
        True,
        False,
        -27,
        0,
        42,
        1.25,
        1e-8,
        1e20,
        -0.0,
        "a\n\x00\tb",
        {"ß": samples, "📚": 2},
    ]
    endings = ["\n", "\r", "\r\n", "\u0085", "\u2028", "\u2029"]
    for index in range(cases):
        compare.case = f"seed {seed}, project {index}"
        names = [f"cli.asset-{i}" for i in range(rng.randint(2, 8))]
        claims, lines = {}, []
        missing = set()
        save(
            root / "value.json", {"targets": [rng.choice(values), rng.choice(samples)]}
        )
        for i, name in enumerate(names):
            term = rng.choice(samples)
            deps = rng.sample(names[:i], k=rng.randint(0, min(i, 3)))
            sources = (
                []
                if deps and rng.choice([True, False])
                else [
                    dict(
                        path="value.json",
                        **rng.choice(
                            [
                                {},
                                dict(pointer="/targets"),
                                dict(pointer="/targets/0"),
                                dict(pointer="/targets/01"),
                                dict(contains="targets"),
                                dict(contains="absent"),
                            ]
                        ),
                    )
                ]
            )
            # Only the noncanonical array index selects a missing value.
            # Dependencies are drawn from earlier entries, before shuffling.
            if any(
                s.get("pointer") == "/targets/01" for s in sources
            ) or missing.intersection(deps):
                missing.add(name)
            claims[name] = claim(
                sources=sources,
                dependsOn=deps,
                terms=[term.casefold()],
                scope=f"{term} {i}",
            )
            kind = rng.choice(["claim", "watch"])
            lines.extend(
                [
                    f"<!-- {kind}[{name}] -->",
                    "",
                    f"  {term} / {i}  ",
                    "Scope " + rng.choice(samples),
                    "",
                ]
            )
        rng.shuffle(names)
        lines.extend(samples)
        (root / "doc.md").write_text(rng.choice(endings).join(lines))
        save(
            root / "cumulus.json",
            dict(version=1, documents=["doc.md"], claims={n: claims[n] for n in names}),
        )
        compare("scan", "--json", missing_hashes=missing)
        compare("candidates", "--json")


def stress(compare, seed):
    """Check binary64 spelling and every changed case fold in this Python runtime."""
    rng = random.Random(seed)
    values = []
    for _ in range(32_768):
        number = struct.unpack(">d", rng.getrandbits(64).to_bytes(8, "big"))[0]
        if math.isfinite(number):
            values.append(number)
    save(compare.root / "numbers.json", {"values": values})

    letters = {}
    for i in range(0x110000):
        char = chr(i)
        if char != char.casefold():
            letters[f"letter.{i:x}"] = char
    claims = {
        "alphabet": claim(dependsOn=list(letters)),
        "numbers": claim(sources=[dict(path="numbers.json", pointer="/values")]),
    }
    for key, char in letters.items():
        claims[key] = claim(dependsOn=["numbers"], terms=[char.casefold()])
    document = "// claim[numbers,alphabet]\nCorpus\n" + "\n".join(letters.values())
    (compare.root / "text.md").write_text(document, encoding="utf8")
    save(
        compare.root / "cumulus.json",
        dict(version=1, documents=["text.md"], claims=claims),
    )

    compare.case = f"stress, seed {seed}, Unicode {unicodedata.unidata_version}"
    if any(row["status"] != "ok" for row in compare("scan", "--json")):
        raise AssertionError("Expected a valid dependency graph")
    compare("candidates", "--json")
    print(
        f"Matched {len(values)} finite values and {len(letters)} case folds in Unicode {unicodedata.unidata_version}."
    )
