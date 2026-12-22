# Cumulus

**See which docs a code change affects**

<!-- watch[cli.demo] -->
When a release drops Linux, two unchanged guides can send readers to a missing download. The Cumulus CLI links instructions to their sources and flags both passages for review.

[Try it](#start) · [Ask your agent](#ask-your-agent) · [Compare approaches](#how-it-compares) · [Set up a project](#put-a-change-through-the-checker) · [Check a pull request](#check-a-pull-request) · [Measure review time](#measure-review-time)

## Start

<!-- watch[cli.demo] -->
Use Homebrew on an Apple silicon Mac or Linux (ARM64 or x86-64). Run this from any directory.

<!-- watch[cli.demo] -->
```sh
brew install vaportown/tap/cumulus &&
  cumulus demo
```

<!-- claim[cli.demo] -->
The demo removes Linux from a sample release in memory. It finds two instructions without editing any files.

<!-- watch[cli.demo] -->
```text
review  cli.platforms  platforms.json changed
  README.md:2  The CLI runs on macOS and Linux.
  install.md:4  Download the Linux build.
```

<!-- watch[cli.demo] -->
Check the release. If Linux support ended, update both guides. If the build failed, fix the build. A color change in the same file leaves both instructions alone.

If Homebrew stops, [install a signed binary](#install-a-pinned-release).

### Ask your agent

Paste this into a coding agent in your project.

<!-- watch[cli.demo,cli.cases] -->
```text
Set up Cumulus (https://github.com/vaportown/cumulus) in this repo.
Find one handwritten instruction that a code change could break.
If tests already protect every such instruction, explain and stop.
Check for an install and config first. Use the official README
to install if needed. Run cumulus demo and expect two passages.
Link the chosen instruction to the specific field or code it uses.
Reuse matching claims. Add a test edit that should flag it and a
nearby edit that should not. Run cumulus test and show both results.
Show the diff and how to run the report on my next change.
Leave CI and metrics alone. Do not commit or publish.
```

### Install the review skill

For repeat reviews, give your agent the [maintain-content skill](skills/maintain-content/SKILL.md). It shows the agent how to trace a change to the affected passages and check the evidence.

Install the [Cumulus CLI](#start) first. With Node.js available, run the [Skills CLI](https://www.skills.sh/docs/cli) in your project and select your agent.

```sh
npx skills add vaportown/cumulus --skill maintain-content --project
```

Ask the agent to use `maintain-content` to review your diff and show which instructions need a second look.

## How it compares

| Question | Start with | What to look for |
| --- | --- | --- |
| Which tracked Markdown files mention “Linux”? | [Git search](https://git-scm.com/docs/git-grep) | Run `git grep -n Linux -- '*.md'` for a one-time audit. Check each match in context. |
| Which builds can I download? | A release test | Fetch the expected files. Generate the platform table from that list if it contains the whole answer. |
| Does the download link work? | [lychee](https://lychee.cli.rs/) | Check the target URL. A link to the releases page can work after a Linux build disappears. |
| Can a tool suggest edits across the docs? | [Detail](https://docs.detail.dev/features/doc-fixes/) | Review suggested fixes when you want help finding connections you haven’t recorded. |
| Which instructions rely on the build list? | Cumulus | Link the instructions to that field. A change flags each marked step, even one that says “the build” without naming Linux. |

Cumulus reads local files through its CLI or Rust library. Git supplies revision history and tracked file lists. You choose what to connect and decide whether a flagged sentence is wrong.

When an outside reference changes, [trace the URL](#start-with-a-release-notice) to the passages that depend on it. Cumulus runs the lookup offline.

[Download a release](https://github.com/vaportown/cumulus/releases/latest) · [Read the format](FORMAT.md) · [See the Vapor example](https://vapor.town/blog/documentation-drift)

## Start with one decision

Pick an instruction that could send a reader to the wrong download, change what they pay, or expose data they meant to keep private. Link the passages that depend on the same fact to one claim. Leave transitions and opinions to copy review.

Start with a [report on the pull request](#check-a-pull-request). Require evidence only when a mistake would change what someone does. If a test already catches the error, add a claim only for an instruction that could stay wrong after the test passes.

## Put a change through the checker

Create the four files below in an empty Git repository. To try a project with tests included, [download the example](https://vapor.town/examples/documentation-drift.zip) and follow the [walkthrough](https://vapor.town/blog/documentation-drift).

<!-- watch[cli.cases] -->
Use Cumulus 0.7 or later. Save the release targets in `platforms.json`.

<!-- watch[cli.demo] -->
```json
{"os":["macOS","Linux"],"color":"clay"}
```

Put this passage in `README.md`.

```md
<!-- claim[cli.platforms] -->
The CLI runs on macOS and Linux.
```

Use the same marker above the download step in `install.md`.

```md
# Install

<!-- claim[cli.platforms] -->
Download the Linux build.
```

Give both passages one review procedure in `cumulus.json`.

<!-- watch[cli.demo] -->
```json
{
  "version": 1,
  "documents": ["README.md", "install.md"],
  "claims": {
    "cli.platforms": {
      "statement": "The CLI ships for Linux.",
      "sources": [{"path": "platforms.json", "pointer": "/os"}],
      "review": "Inspect the release assets and test the Linux download.",
      "terms": ["Linux", "Ubuntu"]
    }
  }
}
```

Commit the starting files. Change only the color and run this command. Expect no output. Remove Linux from the list and run it again. Expect the two passages from the demo.

```sh
cumulus affected --since HEAD
```

<!-- watch[cli.impact] -->
Both runs exit 0. The pointer limits the comparison to operating systems. With these four files, rewording a marked sentence alone won’t show up in the source comparison. You can stop here without creating a review file. Restore the original list before trying the next edit.

### Find related wording without requiring review

Add a blank line after the download step, then write “Build from source on Ubuntu.” Search for the terms in the claim.

```sh
cumulus candidates --uncovered
```

<!-- watch[cli.discovery] -->
```text
install.md:6  Build from source on Ubuntu.
```

The build instructions may work without a Linux download. Leave the line unmarked if it stands on its own. A match on `terms` gives you a lead. Both `claim` and `watch` markers attach text to a review. Remove the sample line and its blank line before continuing.

Run `cumulus explain cli.platforms` to inspect the two linked passages. The [search rules](FORMAT.md#interpret-results) explain how `cumulus candidates --uncovered` treats paragraphs and JSON fields.

## Try an edit without changing a file

<!-- claim[cli.probe] -->
With Cumulus 0.10 or later, try a sentence from the example above. Add a restriction that a reader would care about.

<!-- watch[cli.probe] -->
```sh
cumulus probe install.md --before 'Download the Linux build.' --after 'Download the Linux build on x86-64 only.'
```

<!-- watch[cli.probe] -->
Expect `document  cli.platforms`. Cumulus applies the edit in memory and lists the reviews it would reopen. A change to the heading should leave this claim alone.

<!-- watch[cli.probe] -->
```sh
cumulus probe install.md --before '# Install' --after '# Download'
```

<!-- watch[cli.probe] -->
The second command exits 1 because it reaches no claim. If you see that result for the restriction, check the marker above the download step. Keep both edits as [regression cases](#test-the-sentence-readers-see).

<!-- watch[cli.probe] -->
For a transcript or a private passage, send the two strings through [standard input](FORMAT.md#probe-a-proposed-edit) with `cumulus probe PATH --stdin --json`.

## Test one JSON field

<!-- watch[cli.probe] -->
Restore the original `platforms.json` with both operating systems and the color clay. With Cumulus 0.11 or later, drop Linux from the release and try a color change without touching the file.

<!-- watch[cli.probe] -->
```sh
cumulus probe platforms.json --pointer /os --value '["macOS"]'
cumulus probe platforms.json --pointer /color --value '"green"'
```

<!-- watch[cli.probe] -->
The first command prints `source  cli.platforms`. The second exits 1. The quotes around `"green"` make it a JSON string. If a caption and a voice track contain the same words, use a pointer such as `/cues/0/speak` to edit the voice track alone.

## Test what the selector catches

Save these two edits as `cumulus.tests.json`. Removing Linux should reach both guides. Changing the color should leave both alone.

<!-- watch[cli.cases] -->
```json
{
  "version": 1,
  "cases": {
    "drop-linux": {
      "path": "platforms.json",
      "before": ",\"Linux\"",
      "after": "",
      "expect": ["cli.platforms"]
    },
    "recolor": {
      "path": "platforms.json",
      "before": "clay",
      "after": "green",
      "expect": []
    }
  }
}
```

<!-- watch[cli.cases] -->
```sh
cumulus test
```

<!-- watch[cli.cases] -->
Expect `2 of 2 cases passed`. Each case starts from the file on disk and edits a private copy in memory. The two passages share one claim ID, so `drop-linux` expects one result. Run `cumulus explain cli.platforms` to check that both passages are attached.

Try removing `, "pointer": "/os"` from the source in `cumulus.json`. The whole file becomes evidence. The color case reports `unexpected cli.platforms`. Restore the pointer and try `"/color"`. The Linux case reports `missed cli.platforms`. Put `"/os"` back and keep both tests in CI.

<!-- watch[cli.cases] -->
When the product changes, check the source and update the example edit with it. A test whose old text disappeared stops with an error. See [source cases](FORMAT.md#exercise-a-source-selector) for dependency chains and cross-repository examples.

### Test the sentence readers see

The source cases can pass after someone removes the marker in `install.md`. Add these two entries to `cases`. They exercise the guide independently of the release file.

```json
{
  "restrict-download": {
    "kind": "document",
    "path": "install.md",
    "before": "Download the Linux build.",
    "after": "Download the Linux build on x86-64 only.",
    "expect": ["cli.platforms"]
  },
  "rename-heading": {
    "kind": "document",
    "path": "install.md",
    "before": "# Install",
    "after": "# Download",
    "expect": []
  }
}
```

Run `cumulus test`. Expect `4 of 4 cases passed`. Delete the marker above the download step and run the command again. The two source cases pass, but `restrict-download` reports `missed cli.platforms`. Restore the marker. Use this pair of tests for instructions that can drift apart across a guide, a caption, and a spoken line.

## Find a passage that lost its marker

<!-- claim[cli.coverage] -->
An edit can keep the marker and leave the instruction outside its reach. With Cumulus 0.14 or later, start from the committed example above. Add one sentence and a blank line to `install.md`.

<!-- watch[cli.coverage] -->
```md
# Install

<!-- claim[cli.platforms] -->
Choose your platform.

Download the Linux build.
```

<!-- watch[cli.coverage] -->
```sh
cumulus coverage --since HEAD
```

<!-- watch[cli.coverage] -->
The marker covers “Choose your platform.” The comparison finds the four words that used to follow it.

<!-- watch[cli.coverage] -->
```text
install.md:6  4 words without a claim  cli.platforms at install.md:4
```

<!-- watch[cli.coverage] -->
Remove the blank line between the sentences and run the command again. Expect zero gaps. For two independent instructions, give each its own marker. Keep a case for the download sentence so the next edit tests it directly.

<!-- watch[cli.coverage] -->
Use `--json` to inspect the old and new locations without printing the passage. A match asks for review. Someone may have narrowed the claim on purpose. Check the [matching rules and limits](FORMAT.md#find-lost-coverage) before adding `--fail-on-loss` to CI.

<!-- watch[cli.coverage] -->
For generated pages, keep a copy of the last build’s registry and its registered documents. From the new build, run `cumulus coverage --against ../previous --json`. Give each snapshot explicit paths to compare the two directories without Git.

### Find a claim in a heading

<!-- claim[cli.unclaimed] -->
A heading can start making a promise before anyone marks it. With Cumulus 0.16 or later, start with the four committed files. Change `# Install` to `# Install on Linux` in `install.md`. Leave the marker above the download step in place.

<!-- watch[cli.unclaimed] -->
```sh
cumulus coverage --since HEAD --candidates
```

<!-- watch[cli.unclaimed] -->
The first line points to the new heading. The registry lists Linux as a search term for `cli.platforms`.

<!-- watch[cli.unclaimed] -->
```text
candidate  install.md  cli.platforms  added 1  previous []  current [1]
```

<!-- watch[cli.unclaimed] -->
Put `<!-- watch[cli.platforms] -->` on its own line above the heading. Run the comparison again. The candidate disappears. Try this edit in memory. Expect `document  cli.platforms`.

<!-- watch[cli.unclaimed] -->
```sh
cumulus probe install.md --before '# Install on Linux' --after '# Install on Windows'
```

<!-- watch[cli.unclaimed,cli.cases] -->
Run `cumulus test` with the four cases. The `rename-heading` case reports `unexpected cli.platforms`. The heading used to be a control. It makes a platform claim after your edit.

<!-- watch[cli.unclaimed,cli.cases] -->
In `rename-heading`, set `before` to `# Install on Linux`, `after` to `# Install on Windows`, and `expect` to `["cli.platforms"]`. Run `cumulus test` again. All four cases should pass. Remove the marker above the heading and expect `missed cli.platforms`. Restore the marker.

<!-- watch[cli.unclaimed] -->
If someone makes that replacement before you mark the heading, the new version can lose the only matching term. Compare against the commit with the unmarked Linux heading. The report points to the previous line. Read both sides of the diff. [Candidate matches](FORMAT.md#find-unmarked-changes) are suggestions. They leave the exit code alone.

### Check a whole file move

<!-- claim[cli.exclusions] -->
Moving a file can put every paragraph outside the registry. To try it with Cumulus 0.15 or later, start with a fresh copy of the committed example. In `cumulus.json`, change `documents` to `["*.md"]`. Stage the move so Git can see both names.

<!-- watch[cli.exclusions] -->
```sh
git mv install.md install.txt
cumulus coverage --since HEAD --fail-on-exclusion
```

<!-- watch[cli.exclusions] -->
The command exits 1. The first line names the file you can add to `documents`.

<!-- watch[cli.exclusions] -->
```text
identical file outside the registry  install.txt  from install.md
```

<!-- watch[cli.exclusions] -->
Add `"install.txt"` beside `"*.md"` and repeat the comparison. It exits 0. The two paths have the same content in Git. If you also edit the file before staging it, inspect `unregistered` in the JSON report. The match needs identical contents and a unique pair.

## Decide what should block a change

<!-- watch[cli.evidence] -->
If a missing download would block installation, add `"maxAgeDays": 30` to the `cli.platforms` claim. Run `cumulus check`. It exits 1 until you record support. Choose an interval that fits the release schedule. Leave it out of the sample for the other exercises.

<!-- watch[cli.evidence] -->
A claim with neither a deadline nor a saved review can appear in the report without requiring evidence. Once you save a review, the check enforces it. It expires after 30 UTC days unless the claim specifies an interval. A broken source or a pending prerequisite can also fail the check. [See how review requirements combine](FORMAT.md#keep-review-evidence).

Before adding more required reviews, [measure what the reviews caught](#measure-review-time). Narrow a noisy check and try the risky edit again.

| Question | Command |
| --- | --- |
| Which claims depend on a vendor page? | `cumulus references URL --summary` |
| What uses the CLI checkout? | `cumulus references --in cli --summary` (0.9+) |
| Which claims can I trace before building the guides? | `cumulus references URL --registry-only` (0.9+) |
| Would this sentence change reopen a review? | `cumulus probe PATH --before TEXT --after TEXT` (0.10+) |
| Which edits mention a term outside every claim? | `cumulus coverage --since origin/main --candidates` (0.16+) |
| Did a file move out of scope? | `cumulus coverage --since origin/main --fail-on-exclusion` (0.15+) |
| Which edits reach the wrong claims? | `cumulus test` |
| Are any checks broken or reviews due? | `cumulus check` |
| Which sources changed, and what else needs review? | `cumulus affected --since origin/main --summary` |
| Which claims rely on sources that changed in this revision? | `cumulus affected --since origin/main --changes-only` |
| Does each affected claim have current support? | `cumulus check --since origin/main` |
| Does every claim have current support? | `cumulus check --require-reviews` |

Use `"equals"` with a pointer to test a specific value on every run. For example, `{"path":"package.json","pointer":"/bin/vlint","equals":"./dist/cli.js"}` checks both the field and its value. A pointer alone reports changes relative to a revision or review.

Suppose the second entry must be Linux. Add `{"path":"platforms.json","pointer":"/os/1","equals":"Linux"}` beside the `/os` selector and add `"expectBroken":["cli.platforms"]` to `drop-linux`. Run `cumulus test`, then remove the second selector and run it again. The list change reaches the same claim both times. Only the first run catches a broken requirement. The second reports `expected failure for cli.platforms`. Remove both additions if order is irrelevant.

Inspect every linked passage and the evidence. If Linux support ended, correct both guides and the statement. If the build shipped and the list was wrong, restore Linux in the list. Cite the build report when you record the review.

<!-- watch[cli.batch] -->
```sh
cumulus record cli.platforms supported --evidence 'Build 17, reports/linux.txt' > review.next.json
```

Inspect the result before replacing `cumulus.reviews.json`. The shell truncates a redirect destination before Cumulus reads it. Assessments can also be `contradicted` or `inconclusive`. A changed input or passage invalidates the review. A review expires after 30 UTC days by default.

## Measure review time

<!-- claim[cli.metrics] -->
With Cumulus 0.18 or later, compare active review minutes with the mistakes a report helped you correct. Collection is off by default. To try it, use a fresh copy of the example in a separate directory.

<!-- watch[cli.metrics] -->
```sh
cumulus metrics enable
cumulus check
```

<!-- watch[cli.metrics] -->
Cumulus keeps daily totals on this machine for the directory where you enabled them. It counts reported claims and times commands. You choose which reviews to time. Skip builds, CI, and interruptions.

<!-- watch[cli.metrics] -->
Suppose you spent three minutes confirming both guides were right. A second review took five minutes and caught the same wrong download in both guides. Count that mistake once.

<!-- watch[cli.metrics] -->
```sh
cumulus metrics sample --minutes 3 --corrections 0
cumulus metrics sample --minutes 5 --corrections 1 --claim cli.platforms
cumulus metrics
```

<!-- watch[cli.metrics] -->
Expect two samples and eight minutes per correction. The first review counts toward the time even though it found no mistakes. If both reviews found none, the report would show eight active minutes and zero corrections.

<!-- watch[cli.metrics] -->
If you later find an error the report missed, run `cumulus metrics miss`. Use `cumulus metrics --days 7 --json` for daily totals and claim counts. Run `cumulus metrics clear` in the example directory to stop collection and delete its sample. [See what stays on disk](FORMAT.md#measure-review-time).

## Review several claims together

Pass the IDs you plan to review, separated by spaces. Start with the download claim from the example. Run these commands from the project root with Cumulus 0.4 or later.

```sh
cumulus prepare cli.platforms > decisions.json
```

Without IDs, `cumulus prepare` lists every claim due under `check --require-reviews`, including claims that your project may leave optional.

Inspect the passages and their sources before recording a decision.

```sh
cumulus chunks cli.platforms
```

In `decisions.json`, keep only the IDs you can assess. For each one, fill in `assessment` and `evidence`. Use `inconclusive` if the release report is missing. Keep `base` and each `fingerprint` as Cumulus supplied them.

```sh
cumulus record-batch < decisions.json > review.next.json
```

Cumulus reads the project once for the batch. If a selected passage, its sources, or the saved reviews changed while you were reading, the command stops without printing a review map. Prepare a fresh file and recheck the affected decisions. A supported claim needs current support for its dependencies, including any you left out.

<!-- watch[cli.evidence] -->
On success, compare `review.next.json` with `cumulus.reviews.json`, check that the original file has stayed the same, and replace it. Run `cumulus check` and any stricter checks your project requires. [Read the batch contract](FORMAT.md#review-a-batch).

## Check a pull request

Start with the four committed files. In CI, group repeated findings by source and show passage counts. The reviewer can open the passages locally.

Save this workflow as `.github/workflows/content.yml`. It installs the [setup action](action.yml) pinned to a commit with the [release manifest](packaging/release-digests.txt) for Cumulus 0.18.1. The release tag identifies the source used to build the binaries.

```yaml
name: Review documentation
on: pull_request
permissions:
  contents: read
jobs:
  content:
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1
        with:
          fetch-depth: 2
          persist-credentials: false
      - uses: vaportown/cumulus@189e8a8c128d33f63801bbd6c1b2e3a53f220d80

      - name: Report the passages to review
        env:
          BASE: ${{ github.event.pull_request.base.sha }}
        run: cumulus affected --since "$BASE" --by-source
```

<!-- claim[cli.setup] -->
The action downloads one binary, checks its SHA-256 digest before execution, and puts `cumulus` on the path for later steps. Its outputs give the release `tag`, `version`, and source `commit`. The default pull request checkout contains a test merge. A depth of two includes its parents, including the base revision. If you check out the head branch directly, fetch the base commit too.

<!-- watch[cli.impact] -->
The report exits 0 when it counts the two passages. An unknown revision or invalid registry exits 2. To print the passages, run `cumulus affected --since origin/main` locally if that revision is your base.

### Choose when to stop a merge

<!-- watch[cli.evidence] -->
To keep the report and enforce deadlines and saved reviews, add a separate step that runs `cumulus check`. If every changed source should require evidence, replace the report’s `run` line with the following command. This check includes dependent claims and pending reviews outside the diff.

```yaml
run: cumulus check --since "$BASE" --summary
```

Once you commit `cumulus.tests.json`, add this step to replay the four edits in memory. A failed case means the example or the selection needs attention.

```yaml
- name: Test which claims each example edit reaches
  run: cumulus test
```

<!-- watch[cli.coverage] -->
Once the base branch contains `cumulus.json`, add this step after setup. The comparison can find an instruction that moved outside its marker even when nobody wrote a test for it.

<!-- watch[cli.coverage] -->
```yaml
- name: Find passages that lost coverage
  env:
    BASE: ${{ github.event.pull_request.base.sha }}
  run: cumulus coverage --since "$BASE"
```

<!-- watch[cli.coverage] -->
Read both locations for each match. If a file leaves the registry, check whether it moved or a pattern stopped matching it. Add `--fail-on-loss` to flag matching text that lost its last claim. A file that drops out of the registry can leave no matching passage.

<!-- watch[cli.exclusions] -->
With Cumulus 0.15 or later, combine `--fail-on-loss --fail-on-exclusion` to catch both paragraph splits and [files that leave the registry](#check-a-whole-file-move). Deleted files and moves to other registered paths stay in the report for inspection.

<!-- watch[cli.unclaimed] -->
Add `--candidates` to the coverage step to list [unmarked changes](#find-a-claim-in-a-heading). Read both versions of each line before deciding whether it needs a marker.

Use `--require-reviews` only when every claim needs current support, even if someone deletes the review file. Test that policy by changing a qualifier beside a quote while leaving the quote intact.

## Follow a source across repositories

A website can watch a separate CLI checkout. Add `"repository":"cli"` to the source for `platforms.json`. With Cumulus 0.9 or later, list the claims that use this repository before you download a release.

<!-- watch[cli.references] -->
```sh
cumulus references --in cli --registry-only
```

<!-- watch[cli.references] -->
```text
cli.platforms  passages=unscanned
  sources[0]  cli:platforms.json
  The CLI ships for Linux.
  Inspect the release assets and test the Linux download.
```

The repository lookup includes sources without a URL. Omit `--registry-only` to see the passages. To find which inputs changed, check out the release in `../cli`, pick a base revision there, and compare the selected values.

```sh
cumulus affected --repo cli=../cli --in cli --since origin/main --json
```

If the first review of a site is due, the report can include every claim. With Cumulus 0.5 or later, use `--changes-only` to isolate one release.

```sh
cumulus affected --repo cli=../cli --in cli --since origin/main --changes-only --summary
```

A removed flag shows up even if the watch fails. A review due on an unrelated page stays in `cumulus check`. Keep the full check in CI. If the JSON you compare is malformed at the base revision, the command can exit 2 even when the current pointer is missing. Inspect the base file before trusting the comparison.

<!-- watch[cli.bindings] -->
Bind each repository name once. With Cumulus 0.9 or later, `--repo` options on either side of the command belong to one list. A repeated name stops the command, even if both paths agree.

<!-- watch[cli.references] -->
The revision and working files come from `../cli`. Cumulus never fetches a revision or visits a URL. For a service or outside reference, save a permitted snapshot and document how to refresh it, or set a review interval.

### Start with a release notice

A vendor changes its downloads page. Both guides quote the list you saved last week. Searching for the vendor URL misses both passages because neither guide prints it.

With Cumulus 0.8 or later, put the URL on the source. In the four-file example, replace the entry in `sources` with this object.

```json
{"path":"platforms.json","pointer":"/os","url":"https://example.org/downloads#linux"}
```

```sh
cumulus references 'https://example.org/downloads' --summary
```

```text
cli.platforms  occurrences=2
  sources[0]  https://example.org/downloads#linux  platforms.json
```

Omit `--summary` to read the passages and review procedure. Add `--exact` when the notice applies only to a named fragment. A claim that relies on another claim lists that parent under `via`. A claim reached twice appears once.

The lookup works offline. Visit the primary source, compare the saved list, and update the evidence before recording a decision. A URL match alone says nothing about whether Linux support changed.

For many notices, run `cumulus references --graph --json` once. Process the rows in order. Keep a row if a URL in `direct` matches or an ID in `via` was kept. The [report format](FORMAT.md#trace-outside-references) describes matching, output fields, and exit codes.

### Trace a notice before the build

A release arrives before `install.md` has been generated. With Cumulus 0.9 or later, copy `cumulus.json` into an empty directory and repeat the lookup there.

```sh
cumulus references 'https://example.org/downloads' --registry-only
```

<!-- watch[cli.references] -->
```text
cli.platforms  passages=unscanned
  sources[0]  https://example.org/downloads#linux  platforms.json
  The CLI ships for Linux.
  Inspect the release assets and test the Linux download.
```

Use the result to plan the review. In JSON, `"occurrences": null` means Cumulus skipped the documents. An empty array means it scanned them and found no passage for that claim.

<!-- watch[cli.evidence] -->
After the build, repeat the lookup without `--registry-only` and run `cumulus check` plus any stricter checks your project requires.

### Find the selector that changed

A single file can supply several pieces of evidence. With Cumulus 0.7 or later, use `--selectors` to identify the entries to inspect. Try the Linux removal from the opening example before committing the change.

```sh
cumulus affected --since HEAD --changes-only --selectors
```

```text
review  cli.platforms  platforms.json changed  occurrences=2
  sources[0]  pointer  platforms.json  changed
```

Open `claims["cli.platforms"].sources[0]` in `cumulus.json`. The pointer is `/os`. For scripts, add `--json` and read `sourceFindings`. An entry can be both changed and broken. A dependent can have no entries of its own.

If two claims use the same release list, check that list once. With Cumulus 0.17 or later, choose `--by-source` in place of `--selectors`.

```sh
cumulus affected --since HEAD --changes-only --by-source
```

<!-- watch[cli.selectors] -->
```text
platforms.json  pointer  changed  cli.platforms[0]
review  cli.platforms  occurrences=2
```

<!-- watch[cli.selectors] -->
If a second claim named `downloads` uses the same selector at index 2, the first line also lists `downloads[2]`. Read both claims. Removing Linux can invalidate an installation step while a dated release note stays accurate. Each claim keeps its own decision.

## Separate neighboring facts

A change to a rotation bullet in the Vapor README reopened a review of the next bullet about supported Git forges. Cumulus includes the surrounding paragraph by default to catch qualifiers. For a self-contained bullet or table row, add this target to the claim's `targets` array with Cumulus 0.3 or later.

```json
{"path":"README.md","quote":"Shepherds pull requests across 10 Git forge families","context":"line"}
```

The quote locates the row. Cumulus tracks the whole line, so adding “on Linux only” reopens its review. Keep the paragraph default if a following line can change the meaning. [Read the selection rules](FORMAT.md#select-passages).

### Watch an ordered list

Suppose a file lists eight display slots. Watching `/0` through `/7` misses an appended ninth slot. Watching the file as text also flags indentation changes. With Cumulus 0.7 or later, use a [root JSON pointer](https://www.rfc-editor.org/rfc/rfc6901#section-5) for the complete value.

```json
{"path":"slots.json","pointer":""}
```

An extra entry or a different array order reopens review. Indentation and object key order leave it alone. To require a particular first slot, add a second source with `"pointer":"/0/id"` and `"equals"`.

## Cover scripts and retrieval

<!-- watch[cli.passages] -->
Caption and narration tracks can repeat the same sentence. Give each quote a JSON pointer to its own string. An edit to the surrounding timing data leaves the review intact.

<!-- watch[cli.passages] -->
```json
{"path":"episode.json","scene":"install","pointer":"/cues/0/speak","quote":"Download the Linux build."}
```

<!-- claim[cli.each] -->
A player can draw captions one word at a time. With Cumulus 0.11 or later, add this source to the claim to check what the viewer sees.

<!-- watch[cli.each] -->
```json
{"path":"episode.json","pointer":"/cues/0/words","each":"/text","equals":["Download","the","Linux","build."]}
```

<!-- watch[cli.each] -->
If someone adds “only” or a word loses its `text` field, the check fails. Adjusting `startSec` leaves the claim alone. Omit `equals` to follow changes to the ordered list without fixing the wording in advance.

<!-- watch[cli.passages] -->
To index reviewed passages with Cumulus 0.12 or later, use a fixed checkout and source revisions you trust. This command checks every claim and exports from the same analysis.

```sh
cumulus chunks --require-reviews --jsonl
```

<!-- watch[cli.passages] -->
Wait for exit 0 before updating the index. If any claim needs review, the command prints no passages and exits 1. This includes claims outside a requested ID. Use `cumulus check --require-reviews` to find the cause and `cumulus chunks ID` to inspect text during a repair.

<!-- watch[cli.passages] -->
Keep each citation location. Reuse an embedding when the passage key matches and refresh the review state before citing the passage. Require `status` to be `ok` and `assessment` to be `supported`. A review can expire without changing the key or fingerprint. [See the export format](FORMAT.md#export-passages).

<!-- watch[cli.coverage] -->
When an editor moves a cue, compare the project with its previous revision before refreshing the index. `cumulus coverage --since HEAD --json` reports the old and new field addresses if a caption loses its selector. A spoken copy can stay covered on the same line. In Rust, use `current.coverage_against(&previous)?` with two `Project::from_files` snapshots to check an unsaved edit.

## Link a glossary and specification

<!-- claim[cli.spec] -->
Use `cumulus spec` to ratchet retired words toward zero and link `spec[impl|verify|ref id(+N)]` markers to a pinned specification index. The subcommands operate directly on specification entry files or a `.spec/` directory and do not read `cumulus.json` or `cumulus.reviews.json`.

<!-- watch[cli.spec] -->
```sh
cumulus spec build --check
cumulus spec sync ../spec/index.json --commit 0123456789abcdef0123456789abcdef01234567
cumulus spec ledger --tighten
cumulus spec check --diff-base origin/main
```

<!-- watch[cli.spec] -->
See the [subcommand summary](FORMAT.md#link-terms-and-specification-statements) for `.spec/repo.json`, `.spec/ledger.json`, query commands, and exit codes.

<!-- watch[cli.spec] -->
With Cumulus 0.15 or later, run `cumulus spec check --summary` to see every error and fix without listing each advisory item. Add `--json` for counts by kind. Run `cumulus spec check --all` to inspect the individual entries.

### Find the test that needs another look

<!-- claim[cli.rollup] -->
A site can cite a test for version 1 of a rule after the specification moves to version 2. With Cumulus 0.13 or later, compare both repositories against the same revision. From a [vapor-spec](https://github.com/vaportown/vapor-spec) checkout with the website and Mac app beside it, run

<!-- watch[cli.rollup] -->
```sh
cumulus spec rollup --critical --require-verified ../vaportown ../vapor-mac
```

<!-- watch[cli.rollup] -->
Look for `missing` beside the component. Open the rule with `cumulus spec show ID` and compare its version with the test marker. Run the test and check the behavior before you change the marker. A component outside the supplied repositories shows as `unpinned` and cannot fail this gate.

<!-- watch[cli.spec] -->
From a product checkout, use `cumulus spec check --verify-pin ../vapor-spec` with Cumulus 0.13 or later. A local checksum can agree with a copy of the wrong index. This command compares the file with the Git commit named in the lock.

<!-- claim[cli.inventory] -->
To check a platform claim, run this in vapor-spec with Cumulus 0.13 or later. Follow the evidence link before calling a build a release. Cumulus reads the local inventory offline.

<!-- watch[cli.inventory] -->
```sh
cumulus spec platforms --feature mobile --json
```

## Replay a documentation bug

When Vapor added GitLab URLs, one revision of its manual listed GitLab in the command reference and said “GitHub only” under limits. Replay that change from a Cumulus checkout with a full Vapor clone beside it.

```sh
git clone https://github.com/vaportown/vapor.git ../vapor
cargo run --locked --example replay -- ../vapor
```

The [replay](examples/replay.rs) finds the outdated limit at line 179. A search term finds another reference in the agent guide at line 25. Both disappear after the correction. The replay also tests three edits to the same Rust file.

| Change | Watch the file | Watch the GitHub URL prefix check |
| --- | --- | --- |
| Copyright header | Review | Quiet |
| Enum order | Review | Quiet |
| Additional forge support | Review | Review |

The narrower selector skipped both unrelated edits. A refactor can remove the expression without changing behavior. A comment can preserve the expression after behavior changes. Test selectors against both kinds of mistakes.

## Install a pinned release

<!-- watch[cli.setup] -->
If Homebrew stops at a build tools check, you can use a signed binary. Start in an empty directory with a signed-in GitHub CLI that supports [asset verification](https://cli.github.com/manual/gh_release_verify-asset). This installs Cumulus 0.18.1 in `~/.local/bin`, replacing any copy there.

```sh
(
  case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) asset=cumulus-aarch64-apple-darwin ;;
    Linux-aarch64) asset=cumulus-aarch64-unknown-linux-musl ;;
    Linux-x86_64) asset=cumulus-x86_64-unknown-linux-musl ;;
    *) echo "No matching binary" >&2; exit 1 ;;
  esac
  gh release download v0.18.1 --repo vaportown/cumulus --pattern "$asset" &&
  gh release verify-asset v0.18.1 "$asset" --repo vaportown/cumulus &&
  mkdir -p "$HOME/.local/bin" &&
  install -m 755 "$asset" "$HOME/.local/bin/cumulus" &&
  "$HOME/.local/bin/cumulus" demo
)
```

<!-- watch[cli.setup] -->
After GitHub verifies the file, expect the same two passages as [the demo](#start). If the download or verification fails, try again in a fresh directory. To run `cumulus` by name, put `~/.local/bin` on your `PATH`.

### Build from source

<!-- watch[cli.setup] -->
With Git and Rust 1.90 or later installed, use Cargo to build the tagged version.

```sh
cargo install --locked --git https://github.com/vaportown/cumulus --tag v0.18.1
```

## Verification & architecture

<!-- watch[cli.probe] -->
The library exposes `Project::open`, `Project::from_files`, `Project::analyze`, `Project::probe_pointer`, `Project::test_cases`, and `Analysis::chunks`. The CLI uses the same code as the historical replay. See [the registry for this README](cumulus.json), [the tests and proof boundaries](VERIFICATION.md), and [the compatibility suite](parity/README.md).

Cumulus checks declared evidence, deadlines, and selected text. It can miss a paraphrase or a change in behavior that preserves a selector. A reviewer decides whether the assertion holds.

[MIT license](LICENSE)
