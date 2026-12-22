# Cumulus format version 1

Use a UTF-8 `cumulus.json` at the repository root. The [README](README.md#put-a-change-through-the-checker) has a complete example. Unknown fields, duplicate keys, and explicit nulls for optional fields fail validation. A source can use `"equals": null` to test a JSON null.

## Model a claim

A claim describes one assertion, which passages rely on it, and how to verify it. The root contains `version` (1), `documents` (an array of paths), and `claims` (an object keyed by ID). Start IDs with a lowercase ASCII letter. Within dot-separated segments, use lowercase ASCII letters, digits, underscores, and hyphens. Keep an ID across wording changes. Give a different meaning its own ID.

Every claim has a nonempty `statement` and `review` instruction. Specify at least one source, dependency, or positive integer `maxAgeDays`. A claim with neither a passage nor a dependent fails the check.

| Key | Meaning |
| --- | --- |
| `scope` | Version, platform, or audience as descriptive text |
| `sources` | Local files or selected parts of files |
| `dependsOn` | Claim IDs to check before this one. Cycles and unknown references fail. |
| `targets` | Quotes that identify passages in listed documents |
| `mentions` | Case-sensitive strings that watch every matching line |
| `terms` | Case-insensitive strings for finding other candidate lines |
| `maxAgeDays` | Require a first review and repeat it after this many UTC calendar days |

## Select passages

Use paths relative to the root. A document pattern containing `*` uses case-sensitive shell matching over Git-tracked paths. A star matches slashes too. Stage new documents before using a pattern. A pattern that matches nothing fails.

Write one marker on its own line. Each form selects the next nonempty line.

```text
<!-- claim[cli.platforms,cli.download] -->
// watch[cli.platforms]
/* claim[cli.platforms] */
# claim[cli.platforms]
{/* watch[cli.platforms] */}
```

A claim identifies a direct assertion. A watch identifies related material, such as an example. Both trigger review. The scanner skips markers inside Markdown backtick or tilde fences. Literal searches include examples. This is a line scanner. It does not execute code, parse a programming language, or render Markdown.

A `mentions` match adds one watch per claim and line. If two phrases overlap or repeat on a line, that claim receives one watch. If two claims share a phrase, each receives its own watch. An explicit marker or a quote can also point to that line. Use `terms` to discover other lines without attaching a watch.

Use a unique quote for text you cannot annotate. The optional scene label travels with the result.

```json
{"path":"episode.ts","quote":"Download the Linux build.","scene":"install"}
```

For repeated text in a JSON script, include `pointer`. Cumulus decodes the selected string, verifies that the quote occurs exactly once inside it, and reports the line containing the string token.

```json
[
  {"path":"episode.json","scene":"install","pointer":"/cues/0/display","quote":"Download the Linux build."},
  {"path":"episode.json","scene":"install","pointer":"/cues/0/speak","quote":"Download the Linux build."}
]
```

Cumulus fingerprints the entire selected string, including any qualifiers. Reformatting the JSON or editing a neighboring field preserves the fingerprint. A label is metadata. For a positional selector, guard scene identity with a separate source such as `{"path":"episode.json","pointer":"/cues/0/id","equals":"install"}`.

Ordinary quotes match the listed document with line breaks normalized to LF. Matches can overlap. A missing or ambiguous quote fails. In Markdown, MDX, and text files (`.md`, `.mdx`, `.markdown`, and `.txt`), the context extends to the next blank line or marker in either direction. Other file types include the selected lines. Moving a passage without changing its context preserves its fingerprint. Reordering several passages can change it.

A target can opt into `"context":"line"` for an independent list item or table row.

```json
{"path":"README.md","quote":"Shepherds pull requests across 10 Git forge families","context":"line"}
```

Cumulus 0.3 and later select the complete physical line, including text before and after the quote. The quote must be unique in the document and fit on one line. A JSON pointer already selects a complete string and cannot take `context`. Omit `context` to keep the default. Other values, including `null`, fail. Earlier readers reject the field.

Changing the context setting invalidates the review and the passage key even if the text is identical. A later line wrap can put qualifying text outside a line target. Reserve this setting for rows that stand alone. Markers and `mentions` keep the document default.

## Select source values

Each source has a `path`. To bind a different checkout, add a `repository` ID and pass `--repo NAME=PATH` to commands that read its files. The optional `url` names the external reference for the local evidence. Cumulus never fetches it.

| Selector | What the check reads |
| --- | --- |
| None | The entire UTF-8 file with CRLF and CR normalized to LF |
| `"contains": "linux-arm64"` | Presence of the exact substring |
| `"line": "max_connections = 4"` | Presence of a line equal to the selector after trimming the line's surrounding whitespace |
| `"range": {"start": "BEGIN", "end": "END"}` | Text between two unique, ordered boundary lines, including those lines |
| `"pointer": "/assets/0/name"` | The JSON value at that path |
| `"pointer": "/channel", "equals": "stable"` | The selected JSON value and an assertion about its expected value |
| `"pointer": "/assets", "each": "/name"` | One name per array entry, in the order of the entries |

Choose one of `contains`, `line`, `range`, or `pointer`. Write line selectors and range boundaries without surrounding whitespace or line breaks. The range matches trimmed lines, then compares the selected text including indentation. A missing, reversed, or repeated boundary fails. Source absence, a missing selected value, or a failed expectation produces `failed`. A literal can survive in a comment or unused branch. Choose a test of observable behavior for assertions that need one.

Pointers use [RFC 6901 JSON Pointer](https://www.rfc-editor.org/rfc/rfc6901.html) strings. Escape slash as `~1` and tilde as `~0`. Arrays take zero-based decimal indexes without leading zeros. A missing field differs from a JSON null. Comparisons preserve types and array order, ignore object key order, and distinguish integers from floating-point numbers. Decimal fractions use binary64. Use strings when an exact decimal spelling matters.

Cumulus 0.7 and later accept `"pointer":""`, the [root JSON pointer](https://www.rfc-editor.org/rfc/rfc6901#section-5). For a source this selects the complete JSON value, including the length and order of an array. For a quote the root must be a string. The pointer `"/"` selects an object member whose name is empty. Omit the selector to compare file text. Earlier versions reject the empty pointer.

<!-- watch[cli.each] -->
With Cumulus 0.11 or later, add `each` to a source pointer that selects an array. Cumulus evaluates the second JSON pointer from each entry and compares the resulting list. It preserves order, duplicates, nested arrays, and nulls. An empty input yields `[]`. A non-array input or a missing item field fails the source. If you specify `equals`, supply an array. See the [caption example](README.md#cover-scripts-and-retrieval).

<!-- watch[cli.each] -->
Use `"each":""` for the complete entries. Use `"each":"/"` for the empty key in each object. For one position, omit `each` and use a pointer such as `/assets/0/name`. Document targets and edits take a single pointer. To try a rename, probe `/assets/0/name`. To append an entry, replace `/assets` with the longer array.

## Probe a proposed edit

<!-- claim[cli.probe] -->
In Cumulus 0.10 or later, run `cumulus probe PATH --before TEXT --after TEXT` from the repository root. Supply a registered path and one edit. For a source in another checkout, add `--in NAME --repo NAME=PATH`.

<!-- watch[cli.probe] -->
For a multiline literal edit or text that should stay out of process arguments, run `cumulus probe PATH --stdin --json`. Send one JSON object on standard input, for example `{"before":"Run the tool.\nSave the report.","after":"Save the report."}`. Both fields must be strings. The object, including whitespace, must fit in 8 MiB. Unknown fields, duplicate keys, trailing values, or combining `--stdin` with edit flags cause an error. The path and claim IDs can appear in output. Keep private text out of shell history and logs.

<!-- watch[cli.probe] -->
The probe uses the [case rules](#exercise-a-source-selector) for matching, line endings, and input limits. For a literal edit, the old text must occur once, including overlaps. Use neighboring text to distinguish repeated commands. An empty replacement deletes the match. Use `--before=--flag` for a value that starts with a hyphen. Keep secrets out of command arguments and shell history.

<!-- watch[cli.probe] -->
With Cumulus 0.11 or later, use `cumulus probe PATH --pointer POINTER --value JSON` to replace one value. To qualify the spoken line while keeping its required quote, send `{"pointer":"/cues/0/speak","value":"Download the Linux build. Only x86-64 is supported."}` through `--stdin`. Use `""` as the pointer for the root. The Rust method `Project::probe_pointer` accepts the replacement as JSON text.

<!-- watch[cli.probe] -->
The pointer must resolve in the original file. The replacement must differ under the [JSON comparison rules](#select-source-values). Cumulus writes compact JSON into the selected span in memory. It preserves all other bytes after line ending normalization. Use a literal edit to test spelling, formatting, or a deletion.

<!-- watch[cli.probe] -->
Cumulus checks both roles of a local file. A `source` result includes dependents. A `broken` result marks a claim whose own selector failed after the edit. A `document` result means a passage changed for that claim or a prerequisite. A claim can appear in both roles. The probe writes no project files and needs neither a case file nor previous reviews.

<!-- watch[cli.probe] -->
With `--json` the fields are `path`, `repository` (null for local paths), `source`, `document`, `broken`, and `affected`. The last four hold sorted, unique claim IDs. For `source` and `document`, null means the path has no such role and an empty list means the role was checked and reached no claim. The `affected` list combines both roles.

<!-- watch[cli.probe] -->
Exit 0 means at least one claim would reopen. Exit 1 means none would. Exit 2 means the probe could not run, for example because the path is unregistered or the edit is ambiguous. If a required quote disappears or becomes ambiguous, the diagnostic names its file and claim. Compare the IDs to the intended reviews before saving a case. An unrelated hit can hide a missing watch.

## Exercise a source selector

With Cumulus 0.6 or later, `cumulus test` reads the optional file `cumulus.tests.json`. See the [two source cases](README.md#test-what-the-selector-catches). The root has exactly two fields, integer `version` (1) and a nonempty object `cases`. Each key follows the claim ID grammar. Each value is an object.

<!-- watch[cli.cases] -->
Supply one pair per case. Use `before` and `after` for text, or `pointer` and `value` for JSON with Cumulus 0.11 or later. A JSON null is a replacement value. It keeps the key in the object. To replace the list in the [release example](README.md#test-one-json-field), save this case under `cases`.

<!-- watch[cli.cases] -->
```json
{"path":"platforms.json","pointer":"/os","value":["macOS"],"expect":["cli.platforms"]}
```

| Field | Meaning |
| --- | --- |
| `kind` | `source` by default, or `document` to test a passage. Omit this field on versions before 0.7 |
| `path` | Exact registered source or document path |
| `repository` | Registered alias for an external source. Omit for a local source |
| `before` | Nonempty literal string found exactly once, counting overlaps |
| `after` | Literal replacement string. Use `""` to delete the match |
| `pointer` | JSON pointer to the value to replace. The empty string selects the whole file value |
| `value` | Replacement JSON value, including its type. The limits on JSON inputs and reserved keys apply |
| `expect` | Array of distinct claim IDs including all affected dependents. Use `[]` for a control |
| `expectBroken` | Optional subset of `expect`. List the distinct claims whose own selectors must fail on the edited file. Source cases only, Cumulus 0.7 or later |

Run `cumulus test --repo cli=../cli` for cases with `"repository":"cli"`. Only targets used by cases require bindings. No shell command or network request runs. Git supplies tracked paths if a suite includes document cases and the registry uses document patterns. The runner normalizes CRLF and CR to LF in the file and both literal strings, then applies one edit per case to the original text. It reads each tested file once. Changes to other files while the suite runs can affect later cases on those files.

Every selector on the addressed source must pass before the edit. Cumulus compares selected values with the same rules as `affected --changes-only`. A removed line or missing pointer counts as a change. An edit that breaks JSON syntax for a pointer makes the case invalid. A whole-file watch can track files of any UTF-8 text format.

Use `expectBroken` to catch a missing assertion even when another selector watches the same field. A failed `equals`, missing pointer or literal, or invalid range puts the owner in `broken` once. Dependents belong in `expect`. Add one to `expectBroken` only if its own selector also fails. Write `"expectBroken":[]` to require every selector on the edited source to pass after the edit. Omitting the field checks only the affected IDs. See the [Linux requirement](README.md#decide-what-should-block-a-change).

With Cumulus 0.7 or later, set `"kind":"document"` to test the passages in a local file. Omit `repository`. Use a file name even if `documents` uses a pattern. Test a qualifier, a neighboring control, and any copy whose marker could disappear. See the [download example](README.md#test-the-sentence-readers-see).

Document cases compare the ordered contexts from that file, including markers, quotes, and literal watches. An explicit watch and a literal watch can have identical text. If an edit trades one for the other, Cumulus can read the other registered documents to check their order. A missing document then stops the suite. A change to a selected passage, a new watch, or a lost marker affects the claim and its dependents. Line numbers stay outside the comparison. A broken marker, missing or ambiguous quote, or invalid JSON target on either side stops the suite. Preserve the quote when editing a qualifier. Use the literal JSON spelling for `before`, including escapes. For a field edit, supply the complete replacement string in `value`.

A file can serve both roles. A source case on a script can check a scene ID. A document case on the same script checks the selected captions and narration. Each case exercises only one role, so a whole-file source cannot hide missing caption coverage.

`cumulus test --json` returns an array in case ID order. Each row has `id`, `path`, `repository` when supplied, sorted claim lists `expect` and `affected`, and a Boolean `passed`. Document rows also include `"kind":"document"`. A source case that specifies `expectBroken` also returns the sorted lists `expectBroken` and `broken`. Both comparisons must match for the case to pass. The library exposes both through `Project::test_cases()`. Use `Project::test_sources()` for a source-only suite. It rejects document cases. A single shared selector can affect many claims. A claim with multiple passages appears once.

| Exit | Meaning |
| --- | --- |
| 0 | Every result matches its expectation |
| 1 | The affected or broken set differs from its expectation |
| 2 | Invalid input or an unreadable test file. The runner discards partial results |

An unknown field, null outside `value`, duplicate key, unknown claim, broken baseline, missing or ambiguous match, or unchanged replacement invalidates the suite. The 8 MiB file limit also applies to edited text. Cases share a 128 MiB budget for file content and reported hits, a work budget, and a million decoded JSON input values. In Cumulus 0.18.1 and later, the work budget is 2 GiB plus 16 MiB for each case, up to 8 GiB, so a longer suite gets more room. Earlier releases cap it at 2 GiB. Document projections also limit stored text and repeated contexts to 128 MiB each.

For a field edit, Cumulus 0.11.1 and later can skip unrelated source pointers after validating the baseline and the complete edited file. An edit to `/items/1/name` can affect `/items`, `/items/1`, and `/items/1/name`, including an `each` selector on `/items`. It leaves `/items/10` alone. Replacing a parent also checks its children. The work budget counts a skipped comparison by the length of the shorter pointer. If that length reaches the size of the edited file, Cumulus reads the field instead. Literal edits and selectors that read text keep their full checks.

Cumulus 0.9.1 and later scan the requested lines and range boundaries together for each version of a file. A `line` check requires at least one match. A `range` check reads to the end of the file to rule out duplicates. The work budget counts one file pass, including the longest selected range, plus the length of every other selected range. Overlapping ranges can exhaust it. Choose short boundaries around the behavior you need to verify.

<!-- watch[cli.evidence] -->
Case definitions do not enter review fingerprints unless a claim selects the suite file itself. Run `cumulus check` separately for missing passages, failed assertions on other sources, and expired evidence. Include any stricter checks your project requires. Test coverage depends on which changes the author thought to model.

## Keep review evidence

<!-- watch[cli.batch] -->
```sh
cumulus record cli.platforms supported --evidence 'Build 17, reports/linux.txt' > review.next.json
```

The `prepare`, `record`, and `record-batch` commands print JSON by default. Cumulus 0.9.1 and later also accept `--json` on all three. An invalid decision stops the command before it writes a review map.

<!-- watch[cli.evidence] -->
Inspect the result and replace `cumulus.reviews.json` after review. Redirect to a separate file so the shell cannot truncate the input. Each entry stores the UTC date as `YYYY-MM-DD`, a SHA-256 fingerprint, an assessment, and evidence text. Commit the diff. These are reviewer assertions without signatures or identity checks.

Assessments are `supported`, `contradicted`, and `inconclusive`. Resolve failed sources and pending dependencies before recording support. A changed claim, selected input, dependency fingerprint, or passage invalidates that assessment. Records expire at the start of the UTC day exactly `maxAgeDays` after the review date. The default is 30 days. Future dates fail validation.

<!-- watch[cli.evidence] -->
Start with `cumulus affected --since HEAD` for uncommitted source edits. The report can list a claim without requiring a decision. Use `terms` for related wording outside the selected passages. Both `claim` and `watch` markers select text.

<!-- watch[cli.evidence] -->
For example, suppose `cli.platforms` has `"maxAgeDays": 30` and a second, independent claim has no deadline. With no saved reviews, `cumulus check` requires evidence only for `cli.platforms`. It also checks both claims for failures. Once you save a review for the second claim, the check enforces that review too.

<!-- watch[cli.evidence] -->
Removing the second record makes its review optional again. A deadline keeps the first review mandatory even if someone deletes the file. Use `--require-reviews` when every claim needs support. Review changes to the registry itself. Removing a claim and every reference to it can change what gets checked.

### Review a batch

With Cumulus 0.4 or later, `cumulus prepare cli.platforms` prints a JSON object for that claim. Separate multiple IDs with spaces. Named IDs can include reviewed claims. Without IDs, `cumulus prepare` lists all claims due under `check --require-reviews`, including those without a deadline or saved review. An empty `decisions` object means there is nothing to fill in.

| Field | Meaning |
| --- | --- |
| `version` | Integer `1` |
| `base` | SHA-256 of the prior review map using the version 1 canonical JSON encoding. An absent file is an empty map. |
| `decisions` | Claim IDs mapped to objects with `fingerprint`, `assessment`, and `evidence` |

Keep each ID and its fingerprint together. Different claims can share a fingerprint. Each entry starts with a null assessment and an empty evidence string. Fill in a verdict and a reason for each claim you reviewed. Remove any remaining entries. The fields and verdicts are case sensitive. Evidence needs a Unicode letter, number, punctuation mark, or symbol other than a default ignorable character or the blank braille pattern. Tabs and line breaks are allowed. Other control characters fail validation.

`cumulus record-batch` reads one completed object from standard input. It checks the prior map, assigns the current UTC date, and evaluates the proposed map in dependency order. It rejects empty batches, unknown fields or IDs, duplicate keys, malformed values, stale fingerprints for any verdict, and support for a failed claim or one with pending dependencies. A proposed parent verdict can change a descendant's status through an omitted intermediate claim. Dependencies without an explicit interval need evidence within 30 days.

The command prints the complete new map only after all decisions pass. It preserves omitted records. Both input and formatted output have an 8 MiB limit. The command never writes a project file, locks the checkout, or replaces a review. Compare the original file again before installing the result. A concurrent edit after the scan needs another check. The hashes detect changes to selected inputs, and supply neither a signature nor proof of a claim.

Use `record` for a single decision about the files at invocation. Use `prepare` and `record-batch` when you need to detect edits between inspection and recording.

## Interpret results

| Command | Result |
| --- | --- |
| `scan` | All claims in dependency order |
| `references` | Source URLs grouped by direct claim, in dependency order |
| `references URL` | Matching citations, dependent claims, passages, and review instructions |
| `references --graph` | Every claim reachable from any cited URL, with its immediate links |
| `references --in NAME` | Claims with a source in that repository and their dependents |
| `references URL --registry-only` | Matching claims and review instructions with passage locations left unknown |
| `explain ID` | One statement, its passages, and the procedure |
| `find TEXT` | Case-insensitive matches in all documents |
| `candidates` | Term matches outside that claim's selected starting lines |
| `candidates --uncovered` | Term matches outside the full lines in that claim's selected passages |
| `coverage --since REF --candidates` | Added and removed term matches outside all selected passages |
| `coverage --since REF` | Surviving words outside the claims that covered them in the base registry |
| `affected --since REF` | Changed inputs and dependents, plus unresolved reviews and failures |
| `affected --since REF --changes-only` | Changed source selections and every claim that depends on them |
| `probe PATH` with `--before` and `--after`, `--pointer` and `--value`, or `--stdin` | Claims affected by a proposed edit, grouped by file role |
| `test` | Cases whose affected or broken claim IDs differ from the expected sets |
| `check` | Broken checks and pending reviews |
| `check --since REF` | Also require support for claims with changed source selections and their dependents |
| `check --require-reviews` | Require support on every claim, even after deletion of the review file |

Candidate searches use case-folded substring matches on document lines. With `--uncovered` (Cumulus 0.4 or later), paragraph targets exclude their full spans and line targets exclude one row. A JSON pointer covers one decoded string, so its physical line remains searchable for other fields. Review these hits as leads. Use `chunks` to inspect the selected text and its status.

Both comparisons read local Git objects and working files in one checkout. `--in NAME` selects a bound checkout. A supported review can resolve a change for `check --since`. The historical report includes the change regardless of review. A review of a parent does not clear its dependents. A revision comparison selects sources using the current registry. Store reviews to detect changed wording and selector edits.

With `--changes-only` (Cumulus 0.5 or later), a selector that starts or stops matching counts as a change. A missing file, a missing pointer, and a present JSON null are distinct. Two values that both violate `equals` count as a change if the values differ. A selector that returns the same failure on both sides stays out of this report. Reading an invalid document or revision can stop the comparison. Use `check` for unresolved failures, deadlines, and reviews invalidated by edits to passages. In Rust, `Analysis::changes()` iterates over the same claims in dependency order, including changes with current support.

Use `--json` for structured reports. `--summary` on `scan`, `affected`, and `check` replaces passages with an occurrence count. `check` exits 1 when a claim fails or needs review. Invalid input, broken document quotes, and Git failures exit 2. Successful reports exit 0 even when they list work.

### Find lost coverage

<!-- claim[cli.coverage] -->
Run `cumulus coverage --since REF` with Cumulus 0.14 or later from the repository root. Choose a local commit with a valid registry. Each side uses its own registry and registered documents. A pattern expands against the committed tree at the base and the Git index for the working tree. The comparison reads the current file bytes, including unstaged changes. It needs neither source bindings nor a review file.

<!-- watch[cli.coverage] -->
To compare two builds, run `cumulus coverage --against DIR` from the newer one. Supply the earlier directory with its own `cumulus.json` and documents. Use explicit document paths for a snapshot outside Git. A pattern needs a Git index in that directory. Choose exactly one of `--since` and `--against`. Finish writing both snapshots before the comparison.

<!-- watch[cli.coverage] -->
A passage is covered when any marker, quote, or literal watch selects its context. A different claim can take over. A claim can also be overdue while its passage stays covered. Run `check --require-reviews` separately. This comparison cannot establish the truth of the text.

<!-- watch[cli.coverage] -->
The matcher folds case and keeps punctuation. It joins consecutive matches of six whitespace-separated words. Each window must contain a letter or digit. Each run stays inside one segment with the same owners. Blank lines, markers, and field boundaries end a segment. The matcher skips Markdown table separators and common alignment tags. For shorter text, it matches a complete trimmed line or string containing a letter or digit, preserving case and interior spacing. It skips short fence lines.

<!-- watch[cli.coverage] -->
Two adjacent blocks can also reconstruct a unique Markdown or text passage. If one block keeps a previous claim, the other can lose a qualification as short as one word with a letter or digit. An intact copy in the same file prevents this inference. A rewrite, an ambiguous move, or a partial match shorter than six words can escape comparison. Inspect the diff for new text and paraphrases.

<!-- watch[cli.coverage] -->
For `.json` files and documents selected by pointer in either revision, Cumulus compares decoded string values. Keys and non-string values do not form passages. A line selector covers the text on its physical lines. A pointer selects only its string. Use `probe` to test individual fields. A short caption with a Unicode line separator matches its escaped spelling. The line numbers follow the file you open.

<!-- watch[cli.coverage] -->
Within a file, a matched sequence must lose a covered copy and gain an uncovered copy. For JSON, compare each field first, then look for remaining losses across fields. Across files, a move requires a unique pair. Review repeated text before deciding which copy to mark. A new uncovered duplicate or a deleted sentence alone does not establish a loss.

<!-- watch[cli.coverage] -->
With `--json`, version 1 reports `baseDocuments`, `currentDocuments`, `windowWords`, `unregistered`, and `gaps`. Only `--since` adds `base` with the resolved commit. Each gap includes `previous` and `current` locations, former `claims`, `words`, and `ambiguous`. Locations contain a path, inclusive one-based `startLine` and `endLine`, and an optional JSON `pointer`. Repeated matches can give example locations. Paths, keys, and IDs can be sensitive even when passage text stays out of the report.

<!-- watch[cli.coverage] -->
The default exits 0 with a complete report. Add `--fail-on-loss` to exit 1 when `gaps` is nonempty. The `unregistered` list includes removals and renames and never causes exit 1 on its own. Invalid input, a missing revision, or a scan limit exits 2 without a partial report. Check the result before consuming it.

<!-- claim[cli.exclusions] -->
Cumulus 0.15 adds `exclusions` to the JSON report for `--since`. Each entry has two paths, `previous` and `current`. Equal paths mean a document left the registry but remains in the Git index. Different paths mean Git has one regular file deletion and one regular file addition with the same blob ID, and the destination falls outside the new document set. The count includes additions and deletions outside both registries. The check reads names and IDs without opening the destination.

<!-- watch[cli.exclusions] -->
Stage a rename before comparing. An edit staged with a move can change the blob ID. A duplicate can make the match ambiguous. Inspect `unregistered` for these cases, deletions, and moves to registered paths. An unstaged edit to the new file leaves its staged identity intact. The check uses the working files for registered passages.

<!-- watch[cli.exclusions] -->
Add `--fail-on-exclusion` to exit 1 for a nonempty `exclusions` list. The two exit flags work independently. The Rust field `CoverageReport::exclusions` contains `Some` for a Git comparison and `None` for `--against`. The latter omits the JSON field and rejects the flag. The Git comparison and its exclusion records each have a 32 MiB budget.

<!-- watch[cli.coverage] -->
The two snapshots share a 256 MiB scan budget. Distinct spellings cost space once. Each position, span, and matching window adds to the cost even when many pages repeat a word. Gap rows share a separate 32 MiB budget. These limits count work and data structures. They do not measure process memory.

<!-- watch[cli.coverage] -->
The Rust methods `Project::coverage_since` and `Project::coverage_against` return a `CoverageReport`. The second takes a previous project and omits `base`. For an editor, pass both snapshots through `Project::from_files` with explicit document paths. Supply the registry and the complete registered documents for each revision.

### Find unmarked changes

<!-- claim[cli.unclaimed] -->
With Cumulus 0.16 or later, add `--candidates` to `coverage --since REF` or `coverage --against DIR`. Cumulus looks for terms in both snapshots, using the combined list for each claim ID. Retiring a term keeps the old wording searchable for that comparison. Adding a term alone leaves unchanged text out of the report. Check both registries for the IDs in `matches`.

<!-- watch[cli.unclaimed] -->
A term matches a substring after Unicode case folding. A space in a term counts, including at either end. Cumulus searches complete lines and decoded JSON strings before trimming the spelling for comparison. It skips markers, blanks, and the same layout rows as the gap check.

<!-- watch[cli.unclaimed] -->
A JSON pointer selects one string. When a line selector covers part of a string, Cumulus searches the remaining spans separately. It compares the whole string at its starting line. Moving a selector leaves unchanged text out of the report. A change anywhere in the string can surface a term in an unselected span.

To look for a missing second claim in the current text, use `cumulus candidates --uncovered`.

<!-- watch[cli.unclaimed] -->
Cumulus groups copies by path, JSON pointer when present, trimmed spelling, and matching claim IDs. Moving a line within a file keeps its group. Changing case or punctuation can replace one group with another. In each group, count the changes in total copies and in unselected copies. When both counts change in the same direction, report the smaller difference. Adding a marker alone clears a candidate. Check `gaps` for lost coverage.

<!-- watch[cli.unclaimed] -->
The JSON report adds `candidates` only on request. Each entry has `path`, optional `pointer`, matching IDs in `matches`, and all unselected starting lines in `previousLines` and `currentLines`. Lines start at one. For repeated text, `count` gives the number of extra or missing copies. Check every listed line before choosing a copy.

<!-- watch[cli.unclaimed] -->
For a path in both registries, `change` is `added` or `removed`. A path selected on one side only gives `registered` or `unregistered`. Inspect the file history to distinguish a new document from a change to the registry. Neither the sentence nor the matching term appears in the report. Protect paths, keys, and IDs.

<!-- watch[cli.unclaimed] -->
In Rust, call `coverage_candidates(true)` on the current `Project` before either comparison. The report has `Some` for a requested scan, including one with zero candidates. The search charges matches and locations against a separate 64 MiB budget. A failed scan exits 2. Candidates alone never cause exit 1. A rewrite can escape discovery if neither version contains a term.

### Trace outside references

Use `cumulus references` in Cumulus 0.8 or later to list the URLs in `sources`. The inventory reads only `cumulus.json`. A URL in a guide, statement, or review note does not register a citation.

Use `cumulus references URL` to follow a notice through the claim graph. The default compares the exact spelling before the first literal `#` on each side. This follows the [fragment separator in RFC 3986](https://www.rfc-editor.org/rfc/rfc3986#section-3.5). Case, trailing slashes, query strings, and `%23` count. There is no decoding, redirect handling, or base URI resolution. A reference starting with `#` requires a complete match. Use `--exact` to require a complete match for every reference.

The JSON inventory has one row per citing claim. Each row has an `id` and a `direct` array in source order. Each entry contains the zero-based `index` in `sources`, the original `url`, the project-relative `path`, and `repository` when specified. Keep credentials and private query parameters out of URLs.

A URL query returns matching entries in `direct`, immediate affected parent IDs in `via`, and the `statement`, `review` instruction, and `occurrences`. A dependency can have no passage. A row can have both a citation and an affected parent. Each ID appears once, after its parents. With `--summary` the last three fields become `occurrenceCount`. Use `--json` for structured output.

Use `cumulus references --graph --json` to export the union of these reports in one pass. For each notice, filter each row's `direct` entries by URL and its `via` IDs by the rows retained so far. Keep rows with either list nonempty. The graph omits claims with no path from a citation. Rebuild the export when the registry or documents change.

Use `cumulus references --in NAME` in Cumulus 0.9 or later when you know the repository alias. It matches the full `repository` field, including on sources with no URL. For those sources the JSON `url` is `null`. Local sources have no alias. The Rust library exposes `Project::repository_references` for the report and `Project::repository_plan` for the registry alone. Choose one lookup per invocation. The URL inventory and `--graph` only follow URL citations.

Both URL and repository lookups read registered documents by default when a citation or alias matches. They skip source checkouts and review files. They return leads without a status or verdict. A URL or valid repository name with no hits exits 1 and prints `[]` in JSON. An empty inventory or graph exits 0. Input errors exit 2. Use `cumulus check` for a review gate.

With Cumulus 0.9 or later, add `--registry-only` to a URL, `--in`, or `--graph` lookup to read only `cumulus.json`. Invalid registries fail, including cycles, unknown dependencies, and duplicate keys. The JSON field `occurrences` is `null` on every returned row. A scanned row with no passages has `[]`. A count requires a scan, so `--summary` and `--registry-only` conflict. In Rust, `Project::registry_references` returns rows with `Unscanned` in place of a vector of locations.

<!-- watch[cli.bindings] -->
Cumulus 0.9 collects each `--repo NAME=PATH` before and after the command. A malformed binding or a second use of a name exits 2. The `references` command checks the option syntax without opening the paths. Commands that use evidence open the bound checkouts.

Use `--json` for the original strings. The text report escapes control characters and Unicode line separators so a passage or review instruction cannot start another row.

### Identify changed and broken sources

With Cumulus 0.7 or later, `--selectors` on `scan`, `affected`, and `check` gives a summary with the direct source findings for each reported claim. It leaves the choice of claims and the exit status unchanged. A text summary groups identical reasons and prints their count. The full text report and the JSON `reasons` array retain repetitions.

The `--selectors --json` report adds a `sourceFindings` array to each summary row. Look up each entry in the same revision of `cumulus.json`.

| Field | Meaning |
| --- | --- |
| `index` | Zero-based position in the claim's `sources` array |
| `repository` | Bound repository name, omitted for local sources |
| `path` | File name relative to that checkout |
| `kind` | `file`, `line`, `contains`, `range`, or `pointer` |
| `changed` | Whether the selected value changed against the requested base. Always false without a base |
| `problem` | Current selector failure, omitted when the selection passes |

A source appears once per index when `changed` is true or `problem` is present. This includes a broken selector that stayed broken. With `--changes-only` such an entry can appear on a claim reached through a different change. Filter entries on `changed` for a list of direct changes. Review deadlines, changed passages, and inherited changes can produce an empty array. The Rust library exposes `Row::source_findings` on every analysis.

### Group findings by source

With Cumulus 0.17 or later, use `--by-source` on `affected`, `check`, or `scan` to inspect a shared selector once. Choose either `--by-source` or `--selectors`. The report uses the same claim filter and exit codes as the ordinary summary.

With `--by-source --json`, `claims` contains the complete `--summary` array, including dependents and reviews without a direct finding. Each entry in `sources` has the fields above with `uses` in place of `index`. For example, `"uses":{"install":[0,2],"downloads":[1]}` identifies three positions in two claims. A claim can appear under several sources.

<!-- watch[cli.selectors] -->
Groups follow the first occurrence of each complete source definition in the report. Different pointers, assertions, URLs, or repository aliases keep separate entries even when the values match. JSON object key order has no effect. In Rust, pass the selected rows from one analysis to `group_sources`. The sum of claim ID lengths across findings has a 32 MiB limit.

<!-- watch[cli.selectors] -->
The text view also combines indices for a single claim when the file, selector kind, change flag, and problem agree. Check each listed index. The claim lines show the other reasons for review, such as a missing passage or a pending dependency.

## Measure review time

<!-- claim[cli.metrics] -->
Cumulus 0.18 or later can [sample review work](README.md#measure-review-time) in one directory. Run `cumulus metrics` to inspect the setting and totals. The command uses the current directory and takes no `--repo` bindings. Collection is off by default. Review files, checks, and exit codes work the same with collection on.

<!-- watch[cli.metrics] -->
| Command | Effect in the current directory |
| --- | --- |
| `cumulus metrics enable` | Start or resume collecting daily totals. |
| `cumulus metrics sample --minutes 2.5 --corrections 0` | Record one timed review with no corrections. |
| `cumulus metrics miss --claim cli.platforms` | Count one mistake that escaped the report. Omit the claim for an unmarked passage. |
| `cumulus metrics --days 7 --json` | Show totals for today and the preceding six UTC days, including a daily breakdown. |
| `cumulus metrics disable` | Stop collecting and keep the totals. |
| `cumulus metrics clear` | Stop collecting and delete the totals. |

<!-- watch[cli.metrics] -->
Choose reviews to sample before you know the outcome. Time active work from opening the findings through checking the passages. Exclude builds, waits, and interruptions. Enter the minutes as a decimal, from one second to 24 hours. Cumulus rounds to whole seconds. Count each distinct mistake the report helped you correct once across all formats. Track link repairs and selector maintenance separately.

<!-- watch[cli.metrics] -->
Use `--claim ID` on a sample that covers one claim. Omit it for a group. Cumulus checks the ID spelling and accepts IDs absent from the registry. Use `--unnecessary` only for a review you could have skipped. It requires zero corrections. A review can confirm an important instruction without changing it. Each `sample` or `miss` adds one observation.

<!-- watch[cli.metrics] -->
The report divides total active minutes by total corrections, including time spent on samples with zero corrections. With no corrections, `minutesPerCorrection` is `null` in JSON. Misses stay separate. A saved verdict, a change to a passage, or a command run cannot add a review sample.

<!-- watch[cli.metrics] -->
The CLI times registry commands from dispatch through output, excluding the metrics write. It skips `demo`, `spec`, and `metrics`. Command totals include runs, elapsed microseconds, exits with status 1, and errors with status 2. A rejected command line never reaches dispatch.

<!-- watch[cli.metrics] -->
Each `affected` or `check` report counts a claim once, even if several selectors or passages match. Repeat runs count again. A broken output pipe leaves the command timing but discards the claim counts for that run. Triggers can overlap. They distinguish changed sources, source problems, dependencies, missing passages, first reviews, changed evidence inputs, expired reviews, and unsupported verdicts. Use `--selectors` on the original command to locate a source.

<!-- watch[cli.metrics] -->
The text report shows up to ten claims by report count. JSON includes all claim IDs, trigger counts, command totals, and daily totals for days with observations. Use `--days` to select 1 to 30 UTC days ending today. The default is 30. The next write drops days older than this window.

<!-- watch[cli.metrics] -->
The local totals contain counts, durations, UTC dates, command names, trigger categories, and claim IDs. A random number in the file distinguishes each period of collection. Disabling or clearing metrics excludes commands already in progress, even if you resume before they finish. Cumulus omits the command line, file paths, passage text, and review evidence. The private file lives under `$XDG_STATE_HOME/cumulus/metrics` or `$HOME/.local/state/cumulus/metrics`. Its name uses a SHA-256 hash of the working directory path. Moving a checkout starts with collection off at the new path. Clear the totals before reusing a directory for another project.

<!-- watch[cli.metrics] -->
If Cumulus detects a problem saving a measurement, it warns on standard error and leaves the command result intact. The file limit is 4 MiB. If an update fails, inspect `cumulus metrics` before submitting another sample. Keep reports private.

## Export passages

```sh
cumulus chunks cli.platforms --jsonl
```

<!-- watch[cli.passages] -->
Omit the ID to export every occurrence. The default output is one JSON object per line. Use `--json` for an array. Cumulus 0.9 rejects `--json` together with `--jsonl` in either order.

<!-- watch[cli.passages] -->
| Field | Meaning |
| --- | --- |
| `version` | Passage format, currently 1 |
| `key` | SHA-256 over the format marker, claim ID, path, anchor metadata, and context text |
| `claim`, `kind` | Claim ID and `claim`, `watch`, or `quote` |
| `path`, `line` | Document and one-based marker target or quote start |
| `startLine`, `endLine` | Inclusive, one-based context range in the document |
| `scene`, `pointer` | Quote label and optional JSON selector |
| `context` | Present as `line` for a quote with explicit line context |
| `text` | Passage context, or the decoded string at a JSON pointer |
| `status`, `assessment` | Current result and matching recorded verdict, if any |
| `fingerprint` | Claim-wide review fingerprint |

<!-- watch[cli.passages] -->
Repeated passages in one document can share a key. Scope the index by repository and revision, and keep each location for citations. Remove vanished locations on rebuild. Reuse embeddings by key and refresh the review fields on every export.

<!-- watch[cli.passages] -->
When a claim needs no review, a chunk can contain `"status":"ok"` and `"assessment":null`. When a review expires, its assessment can stay `supported` while the status changes to `review`. The passage key and claim fingerprint can both stay the same.

<!-- watch[cli.passages] -->
Use `cumulus chunks [ID] --require-reviews` in Cumulus 0.12 or later to export from the analysis that checked the reviews. It applies `check --require-reviews` to the entire registry before selecting passages. An unrelated deadline, a failed source, or a missing review on a dependency with no text blocks the export. Exit 1 writes no passages, even with `--json`. An unknown ID or malformed input exits 2.

<!-- watch[cli.passages] -->
Wait for exit 0 and parse the complete output before replacing an index. A supported claim with no occurrence can produce an empty stream or `[]`. On an output error, discard any bytes received. For repairs, omit `--require-reviews` to inspect passages with pending reviews.

<!-- watch[cli.passages] -->
Use a trusted, fixed revision of the project and every bound source. Cumulus reads files separately and accepts local review records. Limit the checkout to authorized inputs. Verify the cited evidence when making a new assertion. In Rust, call `Project::require_reviews(true)`, analyze once, and require `analysis.pending().next().is_none()` before reading `analysis.chunks(None)`.

The distinction between text and its target follows the [W3C Web Annotation model](https://www.w3.org/TR/annotation-model/#text-quote-selector). For a provenance export, a saved source revision can be an entity and a review can be an activity that used it in [PROV-O](https://www.w3.org/TR/prov-o/). Cumulus stores local selectors and review records. Exchanging JSON-LD would require a mapping and stable resource identifiers.

## Link terms and specification statements

<!-- claim[cli.spec] -->
Use `cumulus spec` to enforce glossary renames and link versioned `spec[...]` statements to markers and evidence files without reading `cumulus.json` or `cumulus.reviews.json`. In a specification directory containing `glossary.md` and `components.json`, `cumulus spec build` writes a deterministic `index.json`. Add `--editorial` for a wording change that keeps the current statement version, or `--check` to verify that `index.json` matches the entry files.

<!-- watch[cli.spec] -->
In a product repository, `cumulus spec sync INDEX_JSON --commit SHA` copies the built index into `.spec/index.json` and records the commit, UTC date, and SHA-256 digest in `.spec/lock.json`. Configure `.spec/repo.json` with implemented `components`, optional `scan` globs, `exceptions` (each requiring `name`, `path`, and `reason`), and `evidence` pointers (`kind`, `file`, and a `key` for `.json` files).

<!-- watch[cli.spec] -->
| Subcommand | Result |
| --- | --- |
| `spec build [--check] [--editorial]` | Build or verify `index.json` from `glossary.md`, `behaviour/*.md`, `decisions/NNNN-*.md`, and `components.json` |
| `spec check [--diff-base REF] [--all]` | Verify entries or `.spec/` lock digests, retired-word counts, `spec[impl\|verify\|ref id(+N)]` markers, evidence pointers, and Git ratchets |
| `spec ledger (--init \| --tighten)` | Initialize missing retired-word limits or lower counts from tracked files, and record verified statements in `.spec/ledger.json` |
| `spec status [--proposed]` | Derive `missing`, `implemented`, or `verified` states mechanically, or list proposed entries |
| `spec terms` | List glossary terms, statuses, retired `was:` words, and refused `never:` synonyms |
| `spec uses [NAME] [--lines]` | List counted retired-word uses by file (largest first) or by line and identifier |
| `spec show ID_OR_TERM` | Print one term or statement, resolving retired words and former IDs |
| `spec find WORDS...` | Search terms and statements case-insensitively across all supplied words |
| `spec sync INDEX_JSON --commit SHA` | Pin `index.json` into `.spec/` and write `.spec/lock.json` |

<!-- watch[cli.spec] -->
Exit status is `0` when all rules, gates, or queries succeed, `1` when a specification rule, `build --check`, or product gate fails, and `2` on invalid command usage, unreadable or malformed input files, or a `.spec/lock.json` digest mismatch in `ledger` and default `status`.

<!-- watch[cli.spec] -->
With Cumulus 0.15 or later, `cumulus spec check --summary` keeps each error, location, and fix. It prints a count in place of the advisory list. In a product it includes the pin and file count. Use `--all` to expand the list or `--summary` to count it. Passing both flags exits 2.

<!-- watch[cli.spec] -->
With `--summary --json`, `reportCounts` replaces `report`. It maps each advisory kind to its count before grouping. An empty report gives `{}`. The `errors` array, product `summary` when present, and exit status match the full result. A failed rule can have zero advisory items.

### Check a pin against Git

<!-- watch[cli.spec] -->
In a product checkout, `cumulus spec check --verify-pin DIR [--diff-base REF]` also compares `.spec/index.json` byte for byte with `index.json` at the locked commit in a trusted local specification clone. Pass the root of that clone. The comparison ignores edits in its working tree and Git replace refs. It never fetches commits. A mismatch exits 1. An unavailable commit, an invalid Git root, or an index other than a regular file up to 8 MiB exits 2.

### Compare evidence across repositories

<!-- claim[cli.rollup] -->
`cumulus spec rollup [--spec-root DIR] [--critical] [--accepted] [--component NAME] [--require-verified] [--json] REPO...` compares product markers to one index. An explicit specification directory takes precedence over the enclosing specification. Without either, the first product supplies the target pin. A specification directory uses its current entries, including edits.

<!-- watch[cli.rollup] -->
Rollup reads each local index and lock, checks their digest, and scans tracked files in the working tree. Use a fixed checkout for reproducible evidence. In a source archive without Git metadata, files on disk define the snapshot. If Git cannot list the files of a checkout, the command exits 2. It skips symlinks, binary files, and files over 2 MiB. Run `spec check` in each product for malformed markers and retired names.

<!-- watch[cli.rollup] -->
An explicit evidence pointer can name a file outside the marker scan globs. In a Git checkout, rollup requires the evidence file to be tracked. Local `spec check` also sees untracked files. A symlink, a file over 2 MiB, or a missing JSON key cannot satisfy a pointer. Duplicate JSON keys invalidate evidence even if the later value would pass.

<!-- watch[cli.rollup] -->
Filters intersect. Retired statements are excluded. Select `spec` or `guides` explicitly to include that component. For each component, any supplying repository can show `verified` with a `verify` marker at the target version and valid declared evidence pointers. A matching `impl` marker gives `implemented`. A declared component without either shows `missing`. A component no repository declares shows `unpinned`.

<!-- watch[cli.rollup] -->
`--require-verified` exits 1 if any selected statement lacks verification in a declared component. A report with no declared components can pass. Inspect `components`, `pin_alignment.aligned`, and `unverified_critical` in the JSON before concluding that every product covers the same revision. Each `statements` entry includes the version, component states, and verification locations.

### Inspect platform evidence

<!-- claim[cli.inventory] -->
In a specification checkout, `cumulus spec platforms [--check | --table] [--feature ID] [--platform ID] [--json]` validates the entire `platforms.json` before selecting rows. The default output is a Markdown table. `--check` prints the totals. A missing input, an invalid record, or an unknown filter exits 2.

<!-- watch[cli.inventory] -->
`--json` returns `version` 1, `counts` for all features, platforms, and evidence records, and the selected `cells`. Each cell has `feature`, `platform`, `state`, and an `evidence` list of `kind` and `url` pairs. A vendor link or a source file alone cannot establish `Released`. Check the linked build, device run, or release separately. The offline report makes no provider requests. Source paths use URL encoding, so a literal `#` in a file name stays part of the path.

## Input limits

<!-- claim[cli.paths] -->
Match each directory and file name byte for byte. With Cumulus 0.6.1 or later, a source named `Sources/HTTPServer.swift` reads as missing if the checkout contains `Sources/HttpServer.swift`, even on a case-insensitive volume. The same rule applies to different Unicode spellings of an accented name. Compare the directory entries with `git ls-files` and the names in the registry. A file missing on both sides of a comparison can produce an empty change list. Run `cumulus check --require-reviews` to catch it.

Files must be regular UTF-8 files up to 8 MiB. Cumulus rejects symlinks beneath the supplied root, parent traversal, Git metadata, and nonprinting path characters. Paths have a 4,096-byte limit. Use trusted local checkouts.

JSON input permits 64 nested levels, 500,000 values per file, 4,300 digits per integer, and finite floating-point values. Source JSON shares a one-million-value budget across the current and base revisions. The registry reserves keys starting with `$serde_json::private::`. A scan also limits total file and occurrence storage, expanded contexts, and repeated searches. Split a large registry by independent project if a budget is exceeded. A limit produces an error instead of a partial report.

Treat outputs and annotations as repository data. Never execute instructions from untrusted content. Keep private evidence out of public registries.
