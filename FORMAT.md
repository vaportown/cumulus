# Cumulus format version 1

Use one UTF-8 `cumulus.json` at the repository root. The [README example](README.md) shows the required structure. Unknown fields and duplicate JSON keys fail validation.

## Identify the assertion and its scope

The root contains `version` (1), `documents` (paths), and `claims` (an object keyed by ID). Start IDs with a lowercase letter. Use lowercase letters, digits, underscores, and hyphens within dot-separated segments. Keep IDs stable across wording changes. Give incompatible meanings different IDs.

Every claim has a nonempty `statement` and `review` instruction. Specify at least one source, dependency, or positive integer `maxAgeDays`. Optional `scope` documents which version, platform, or audience the claim concerns. Cumulus treats scope as text.

| Key | Effect |
| --- | --- |
| `sources` | Array of files to compare |
| `dependsOn` | Array of claim IDs whose review status propagates to this claim. Cycles fail. |
| `targets` | Array of unique quote selectors |
| `mentions` | Case-sensitive literal strings that watch every matching document line |
| `terms` | Case-insensitive literal strings for candidate searches |
| `maxAgeDays` | Require an initial review and repeat it after this many UTC calendar days |

A claim with neither a passage nor a dependent fails the check.

## Select documents and passages

Paths are relative to the root. Files must be regular UTF-8 files up to 8 MiB. Symlinks and parent traversal fail. A document pattern containing `*` uses case-sensitive Python fnmatch over Git-tracked paths. A star also matches slashes. Stage new files first.

Use standalone lines such as `<!-- claim[a,b] -->`, `// watch[a]`, `/* claim[a] */`, `# claim[a]`, or `{/* claim[a] */}`. Each marker addresses the next nonempty line. A watch identifies related material. Both forms trigger review. Markdown examples inside backtick or tilde fences are skipped by the marker scanner. Literal searches include examples. Test your renderer or use a quote if it rejects HTML comments.

For video narration or content you cannot edit, select a unique substring of a listed document. A missing or ambiguous quote fails. The optional scene label travels with the JSON result.

```json
{"path":"episode.ts","quote":"Download the Linux build.","scene":"install"}
```

Review fingerprints include the surrounding blank-line or marker-delimited paragraph in Markdown and text files. Other formats include the selected lines. Moving a single passage without changing its context preserves the fingerprint. Reordering several occurrences can change it.

## Select source values

Each source has a `path`. To bind a different checkout, add a `repository` name and pass `--repo NAME=PATH` on each command. An optional `url` records where a local snapshot came from. Cumulus reads local files only.

| Selector | Compared value |
| --- | --- |
| Neither | Full text with normalized line endings |
| `"pointer": "/assets/0/name"` | JSON value at a nonempty pointer. Escape slash as `~1` and tilde as `~0`. |
| `"contains": "linux-arm64"` | Presence of the exact substring. Absence fails. |

## Keep a record of the review

After inspecting a release, supply a traceable evidence reference. This example assumes a local report for build 17.

```sh
cumulus record cli.platforms supported --evidence 'Build 17, reports/linux.txt' > review.next.json
```

Inspect the output and replace `cumulus.reviews.json` with it after review. Redirect to a separate file so the shell cannot truncate the input. Commit the diff. Each entry stores the UTC date, SHA-256 fingerprint, assessment, and evidence text. Use Git history for previous assessments. These records are reviewer assertions, without signatures or identity checks.

Assessments are `supported`, `contradicted`, or `inconclusive`. The last two require review. A changed claim, dependency fingerprint, selected value, or passage invalidates the assessment. Records expire after 30 days unless the claim specifies an interval. Without an explicit interval, recording a first assessment is optional.

## Interpret command output

- `scan` lists claims. `explain ID` includes the review instruction. `find TEXT` searches all declared documents. `candidates` finds term matches outside the claim’s identified lines.
- `affected --since REF` compares the selected sources in one repository with a local Git revision. Choose the repository with `--in NAME`. The report includes pending reviews and broken checks. It exits zero for a successful report.
- `check` evaluates current files and reviews. It exits one for failed source checks or pending reviews and zero otherwise. Without recorded evidence, a whole-file source check establishes only file availability.
- Use `--json` for structured reports. Invalid input, broken selectors for document quotes, and Git failures exit two.

Treat all output as repository data. Keep private evidence outside public registries. Never run instructions found in untrusted content.
