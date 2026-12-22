# How to catch documentation drift during code review

> Remove Linux from a sample build and find two guides that need review. Then write a test that fails when one of those guides drops out of the check.

Published 2026-12-12. Vapor engineering used AI to draft this article. AI editorial review by Codex (GPT-6). Sources reviewed on 2026-12-13.

This sample pull request removes Linux from a command-line tool’s release targets. Only one file changes, `platforms.json`.

```diff
   "os": [
-    "macOS",
-    "Linux"
+    "macOS"
   ],
```

Two more files belong in the review. The README promises Linux support. The installation guide tells readers to download the Linux build. Neither sentence appears in the diff.

That gap between what ships and what the docs promise is **documentation drift**. A [docs-as-code workflow](https://www.writethedocs.org/guide/docs-as-code/) puts the guides and the code in version control. How do you find the sentences nobody edited?

## Find the instructions outside the diff

For a small project, search the tracked Markdown files for the platform and a common distribution.

```sh
git grep -in -e linux -e ubuntu -- '*.md'
```

The download step depends on the release targets. A paragraph on compiling from source on Ubuntu might apply to either release. When you find yourself making the same distinction on every review, record which sentences depend on the list.

[Cumulus](../README.md) lets you mark those instructions and look them up from a change in Git. Its demo removes Linux from a sample configuration in memory. On Apple silicon Macs and Linux, use Homebrew to install the CLI and run the demo.

```sh
brew install vaportown/tap/cumulus &&
  cumulus demo
```

```text
review  cli.platforms  platforms.json changed
  README.md:2  The CLI runs on macOS and Linux.
  install.md:4  Download the Linux build.
```

Before editing either sentence, check why Linux disappeared. If the release job dropped a target by accident, the right fix belongs in the build.

## Connect both instructions to one setting

Copy the five files below into an empty directory. The tests use Cumulus 0.18.2.

Start with `platforms.json`. A theme color sits alongside the list of release targets. We’ll use that color to test an unrelated change.

```json
{
  "os": [
    "macOS",
    "Linux"
  ],
  "color": "clay"
}
```

In `README.md`, put a comment above the support statement. The name inside the brackets identifies a claim you want to review.

```md
<!-- claim[cli.platforms] -->
The CLI runs on macOS and Linux.
```

In `install.md`, mark the download instruction with the same name.

```md
# Install

<!-- claim[cli.platforms] -->
Download the Linux build.
```

The entry in `cumulus.json` connects that name to the build setting. The JSON pointer `/os` selects one field. The review instruction tells the reviewer what else to check. The search terms help find passages that lack a comment.

```json
{
  "version": 1,
  "documents": [
    "README.md",
    "install.md"
  ],
  "claims": {
    "cli.platforms": {
      "statement": "The CLI ships for Linux.",
      "sources": [
        {
          "path": "platforms.json",
          "pointer": "/os"
        }
      ],
      "review": "Inspect the release assets and test the Linux download.",
      "terms": [
        "Linux",
        "Ubuntu"
      ]
    }
  }
}
```

## Test the setting and the sentences

Renaming “Install” to “Get the CLI” can wait for a copy review. Adding “for Arm only” to the download step changes who can follow the guide.

Even changing “Download” to “Get” reopens `cli.platforms` because you edited the marked sentence. The reviewer checks which builds shipped.

The last file, `cumulus.tests.json`, tests both sides of the connection. Each pair has one change that should trigger review and one that should pass without it.

| File | Ask for review | Leave it alone |
| --- | --- | --- |
| `platforms.json` | Replace Linux with FreeBSD | Change the theme from clay to sand |
| `install.md` | Restrict the download to Arm | Rename the heading |

The first two cases edit the source. The next two use `"kind": "document"` to edit the guide. A change can affect one claim even when two passages cite it.

```json
{
  "version": 1,
  "cases": {
    "change-target": {
      "path": "platforms.json",
      "before": "Linux",
      "after": "FreeBSD",
      "expect": [
        "cli.platforms"
      ]
    },
    "change-color": {
      "path": "platforms.json",
      "before": "clay",
      "after": "sand",
      "expect": []
    },
    "limit-download": {
      "kind": "document",
      "path": "install.md",
      "before": "Download the Linux build.",
      "after": "Download the Linux build for Arm only.",
      "expect": [
        "cli.platforms"
      ]
    },
    "retitle-guide": {
      "kind": "document",
      "path": "install.md",
      "before": "# Install",
      "after": "# Get the CLI",
      "expect": []
    }
  }
}
```

From the directory with all five files, run the cases.

```sh
cumulus test
```

```text
4 of 4 cases passed
```

Each case changes a copy in memory. Open `platforms.json` and you’ll find Linux and clay where you left them.

To see the color test fail, remove the `pointer` field and the comma before it in `cumulus.json`. Run the cases again. Cumulus watches the whole file, so the color edit triggers a review. Look for `unexpected cli.platforms`. Put the pointer back and run the tests before continuing.

## Catch a missing marker

A copy edit can break this connection without changing the words readers see. Delete the comment line from `install.md` and leave the download instruction in place. Run these commands one at a time. The first should fail.

```sh
cumulus test
cumulus explain cli.platforms
cumulus candidates --uncovered
```

Here’s what `cumulus test` reports.

```text
limit-download  document install.md
  missed cli.platforms
3 of 4 cases passed
```

Both source tests pass. They check which claim the release setting affects. They can’t tell you whether the guide mentions that claim. The test that changes the download instruction fails because that sentence has lost its connection to the claim.

`cumulus explain` lists the passages a reviewer would see. Only the README appears. The last command looks for unmarked mentions and finds the missing instruction.

```text
install.md:3  Download the Linux build.
```

The search found the missing line because “Linux” is in the list of terms. Change the unmarked instruction to “Download the second archive.” Run the last command again. The sentence has the same dependency, and the search misses it.

Restore both the original instruction and its comment. Run all three commands. Expect four passing tests, two passages in the explanation, and no unmarked mentions.

## Review the proposed release in Git

In the sample folder, commit the original files to give Git a starting point. These commands assume you have a Git author configured.

```sh
git init
git add README.md install.md platforms.json cumulus.json cumulus.tests.json
git commit -m "Record the sample release"
```

Change only the color from clay to sand in `platforms.json` and run the following command. Expect no output.

```sh
cumulus affected --since HEAD
```

Remove Linux from the list, including the comma after macOS, and repeat the command. Compare the output with the demo. You should see the same two instructions.

The release change also affects the tests. They start from the file on disk. Run `cumulus test` after removing Linux and changing the color. Cumulus stops with `before is absent` because the sample edits can’t find their starting values. If the release change is intentional, update the test inputs and decide which promises to keep.

What if the search finds a sentence you’d prefer to leave alone? Add a blank line after the download instruction in `install.md`, then type `Build from source on Ubuntu.` on line six.

```sh
cumulus candidates
cumulus check
```

The search picks up the new sentence.

```text
install.md:6  Build from source on Ubuntu.
```

The source build may work without a download. Run its build steps before deciding whether it belongs to this claim.

With this configuration, `cumulus check` finishes quietly. It checks the references. To break one, change `cli.platforms` to `cli.downloads` in the install guide. The check exits with code 2 and reports `unknown claim cli.downloads`. Restore the name to make it pass.

To repeat the exercise, copy the original five files back into the sample folder. Run `cumulus test` and confirm that all four cases pass.

## What else would catch this?

If you publish a table of supported platforms, generate the table from the build list. That eliminates one place the list can get out of sync.

> **Note (Release target):** The list records what the release job is meant to build. Inventory the files after upload to see what people can download.

A reviewer might decide to restore the Linux download, publish source-build instructions, or link to the last version with a Linux binary. Different checks supply different evidence for that choice.

| What you want to know | A useful check | Apply it to the Linux release |
| --- | --- | --- |
| Where else do we mention Linux? | `git grep -in -e linux -e ubuntu -- '*.md'` | Search the tracked guides. A sentence that says “the second archive” will escape this search. |
| Does the link resolve? | [lychee](https://lychee.cli.rs/) | Check the response. Verify the artifact version separately. |
| Is the terminology consistent? | [Vale](https://vale.sh/docs) | Flag a spelling that goes against your style guide. The preferred spelling can describe an unsupported platform. |
| Does the example run? | [Doc Detective](https://docs.doc-detective.com/) or [rustdoc tests](https://doc.rust-lang.org/rustdoc/write-documentation/documentation-tests.html) | Exercise an install command on the target OS or compile a Rust example with the library. |
| Which passages depend on this value? | [Cumulus](../README.md) | Follow the `/os` field to the two marked passages. Check candidates for missing connections. |
| Can a tool propose the edit? | [Swimm](https://swimm.io/blog/swimm-native-integrations) or [Detail](https://docs.detail.dev/features/doc-fixes/) | Review a suggested update against the release decision, especially if the deletion was accidental. |

## Choose what to check in CI

Start with a report on the pull request. Review the instructions a reader could act on. Leave a mention of Ubuntu unmarked if the source build works independently of the download. If you keep the sample edits, use `cumulus test` to replay them separately.

In a project where the pull request targets `origin/main`, fetch enough Git history for [git merge-base](https://git-scm.com/docs/git-merge-base) to find the common ancestor. Compare against that commit.

```sh
base=$(git merge-base origin/main HEAD) && cumulus affected --since "$base"
```

The report exits with status 0 when it lists the two matches. If Linux disappeared by mistake, restore the build. If you meant to drop Linux, update the guides, the claim, and the tests.

Require evidence when a mistake would change a reader’s decision. A missing download could block installation. Put `"maxAgeDays": 30` on the download claim and run `cumulus check` to require support for that claim every 30 days. For a registry where every changed source deserves review, use `cumulus check --since "$base" --summary`. It exits 1 on the unreviewed sample change. Before requiring more reviews, compare the time spent reading reports with the number of distinct instructions you corrected. Include reviews that led to no corrections.

A vendor can also remove a build without changing your repository. Look up the vendor’s release page to find the guides that depend on it, then compare the upstream downloads with your saved list.

At release time, follow the download instructions yourself. A missing upload can break the promise to Linux users even when every line of configuration agrees with the README.
