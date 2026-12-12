# Cumulus

Find documentation that needs review when code changes. Cumulus follows a Git diff from a source file or JSON field to the passages that depend on it.

<!-- claim[cli.demo] -->
Try removing Linux from a sample release. Two instructions need a second look.

```sh
git clone https://github.com/vaportown/cumulus.git
cd cumulus
./cumulus demo
```

```text
review  cli.platforms  platforms.json changed
  README.md:2  The CLI runs on macOS and Linux.
  install.md:4  Download the Linux build.
```

The demo uses temporary files. You need Python 3.11 or later and Git. Copy the single `cumulus` executable to a directory on your PATH to use it in another project. It runs offline with the Python standard library.

## Connect a sentence to a release

Suppose your repository contains `platforms.json` with `{"os":["macOS","Linux"],"color":"blue"}`. Put a comment above the sentence in `README.md`.

```md
<!-- claim[cli.platforms] -->
The CLI runs on macOS and Linux.
```

Put the same comment above the Linux download step in `install.md`. Give both passages one review procedure in `cumulus.json`.

```json
{
  "version": 1,
  "documents": ["README.md", "install.md"],
  "claims": {
    "cli.platforms": {
      "statement": "The CLI ships for Linux.",
      "sources": [{"path": "platforms.json", "pointer": "/os"}],
      "review": "Check the release targets.",
      "terms": ["Linux", "Ubuntu"]
    }
  }
}
```

Commit the example. Edit the color and run the first command. Expect no output. Remove Linux from the list and run it again.

```sh
cumulus affected --since HEAD
cumulus explain cli.platforms
cumulus candidates
```

The pointer limits the comparison to the operating systems. The search terms find unmarked lines to inspect. You decide whether the release changed, the documentation needs an edit, or both.

## Find what the diff missed

A Vapor change added GitLab URLs to a command. The same revision of the manual listed GitLab in the command reference and said “GitHub only” under limits.

Replay the change from the Cumulus checkout with a full Vapor clone beside it.

```sh
git clone https://github.com/vaportown/vapor.git ../vapor
python3 tests/replay.py ../vapor
```

The [replay](tests/replay.py) checks a known case. An exact quote locates the outdated limit at line 179. A search term finds a narrower description in the agent guide at line 25. When the correction removes the quote, Cumulus asks for a new target.

## Measure unnecessary reviews

Run `python3 tests/controls.py ../vapor` to compare two selectors on three historical edits to the same Rust file.

| Change | Watch the file | Watch the GitHub URL prefix check |
| --- | --- | --- |
| Copyright header | Review | Quiet |
| Enum order | Review | Quiet |
| Additional forge support | Review | Review |

The narrower selector skipped both unrelated edits in this sample. It looks for one literal expression. A refactor can remove the expression without changing behavior, and a comment can preserve it after the behavior changes. Test your selector against both kinds of mistakes.

## Review a change across repositories

A website can track a separate CLI checkout. Add `"repository": "cli"` to the source object and supply its directory when you run Cumulus from the website.

```sh
cumulus affected --repo cli=../cli --in cli --since origin/main --json
```

The comparison uses the CLI checkout’s local `origin/main` and working files. Choose a revision that exists there. Cumulus never fetches it.

## Decide when to check again

Use `cumulus check` in CI for missing sources, broken anchors, invalid dependencies, and due reviews. Use `affected` to list changes against a revision. A source can change while the claim stays true.

For outside sources, save a permitted local snapshot or set a review interval. A reviewer can record supporting, contradictory, or inconclusive evidence. A changed passage, changed input, or expired review brings the claim back for inspection.

- [Format and command reference](FORMAT.md) covers review records, video scenes, and exit codes.
- [Agent skill](skills/maintain-content/SKILL.md) gives a repeatable review procedure.
- [This repository’s registry](cumulus.json) tracks the examples above.

## Verification & architecture

Cumulus reads declared UTF-8 files, orders claims by dependency, and hashes selected inputs and passages. Run `python3 tests/test_cli.py` for selector, graph, Git, and review tests.

The scanner recognizes standalone comment lines. It cannot infer every paraphrase, check a live service, or establish that a sentence is true. A passing check covers the configured selectors and recorded deadlines.

[MIT license](LICENSE)
