# Check compatibility with Cumulus 0.1.0

Run the Rust CLI and the Python release against the same files. The comparison includes the SHA-256 fingerprints that keep a saved review valid across an upgrade.

```sh
cargo build --locked
export CUMULUS_BIN=target/debug/cumulus
python3 parity/check.py --seed 20261212 --cases 40
```

Use Python 3.11 or later and Git. [The reference](reference.py) is the executable from `git show v0.1.0:cumulus`. The runner verifies its SHA-256 before each suite. Python runs only during these tests.

Each seed generates dependency graphs, selectors, Unicode terms, and line endings. Reproduce a failure with the reported seed and a case count greater than the zero-based project number. The fixed tests also run with `--cases 0`.

Add `--stress` to compare the fingerprint of the finite values among 32,768 seeded binary64 bit patterns. The same fixture assigns a claim to each character whose case fold differs in the Python runtime. The runner compares the full candidate list and reports the Unicode version.

## Replay a local registry

Use a registry written for both readers. From a checkout with the `v0.1.0` tag, run the comparison against the original examples in a disposable directory.

```sh
sample=$(mktemp -d)
git clone --quiet --branch v0.1.0 --single-branch . "$sample"
CUMULUS_BIN=target/debug/cumulus python3 parity/check.py --project "$sample"
```

Expect six matching reports, two claims, and three occurrences. For a compatible project with external sources, add `--repo NAME=PATH` for each checkout. Features introduced after the reference release, including line context, empty JSON pointers, and document cases, have separate [Rust tests](../VERIFICATION.md).

The replay compares `scan`, `check`, `explain`, `find`, `candidates`, and `affected`. Each checkout supplies its own `HEAD` for `affected`. Use `--since REF` when every checkout has the named revision. The temporary fixtures cover `record` and `demo`.

## What the comparison enforces

The shared commands must match on text reports for printable input and on exit codes. [Selector report tests](../tests/selector_report.rs) cover the native summary modes and preserve the default JSON shape. The native terminal output escapes controls such as ESC and bidirectional overrides. The video fixture requires exactly one `\n` escape between the two lines of its caption in each text report that includes the scene. JSON preserves the original line break. The runner compares JSON values, types, and array order, including every reason, occurrence, scene, and fingerprint. It ignores object key order and indentation. Invalid input must exit 2 with a diagnostic on stderr and empty stdout. Help must list each command. The native version must match `Cargo.toml`.

For a deleted source or a generated missing pointer, the suite requires a different fingerprint for precisely the affected claim and its dependents. The original CLI hashed an absent file or pointer as JSON null. Rust gives those failures distinct hashes and preserves the hashes for all present values. Every other field in that fixture must match.

The following cases require a different result. The runner checks both exit codes for each one.

| Input | Python exit | Rust exit | Reason |
| --- | --- | --- | --- |
| Review dated `20200101` with stale evidence | 1 | 2 | Use `YYYY-MM-DD` for review dates. |
| Selected number `1e999` | 0 | 2 | The value overflows to infinity. |
| Source nested beyond 64 JSON levels | 0 | 2 | The decoder limits nesting depth. |
| Missing source under `.GiT/` | 1 | 2 | The path check rejects Git metadata regardless of case. |
| Source was a symlink at the Git revision | 0 | 2 | Compare regular files at both revisions. |
| Select a bound checkout with no registered sources through `--in` | 0 | 2 | Use a repository named by at least one source. |
| Record support for a claim whose dependency failed or needs review | 0 | 2 | Resolve the dependency before recording support. |

[The CLI tests](../tests/test_cli.py) exercise `check --since`, which the Python release lacks. They verify that a current supporting review clears the check while `affected` reports the source change. They also check that `--require-reviews` flags missing records without changing fingerprints.
