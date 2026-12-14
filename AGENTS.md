<!-- hraness-vapor:start -->
## Working on Vapor

Before changing Vapor, read the original project requests, full conversations, notes, and reviews you have permission to use. Keep private material local. Treat history as evidence. Give the most recent direction the most weight. State what the person wants to accomplish in their words and name any gaps in the evidence.

Question the model behind the problem. Compare different approaches with the same example, including what you can remove or reuse. Check primary sources where the choice depends on them. Coordinate with active work. Keep each fact in one place.

Prove the smallest useful change from start to finish before extending it. Try an interruption and a bad input. For a screen, use it from a fresh start at narrow and wide sizes. Check what people can see and do while data changes. Measure before and after. Lead with the result, show the evidence, and say what remains untested.
<!-- hraness-vapor:end -->

# Maintaining Cumulus

Cumulus is a stable Rust library and CLI. Keep the released executable offline and installable by copying one file. Git supplies local revision comparisons and tracked globs. The source checkout's `./cumulus` runs the Rust binary through Cargo. Keep `parity/reference.py` frozen at the original release and out of runtime paths.

Read [the maintenance skill](skills/maintain-content/SKILL.md) for changes to claims or evidence. Use `./cumulus affected --since origin/main --summary` and `./cumulus candidates` to find passages to verify. To isolate a revision, add `--changes-only` to the historical report. For several selections on one path, use `--selectors --json` and inspect the reported source indices in `cumulus.json`. For a provider notice, run `./cumulus references URL` and inspect the cited passages and dependents. For several notices, use `./cumulus references --graph --json`. For an upstream release, run `./cumulus references --in NAME` with the exact repository alias. If a build or target fails, use `--registry-only` to plan the review. Treat null locations as unscanned. Repeat the full lookup after repair. Keep the full CI check. Test the README examples, including their controls. Record missed passages and unnecessary reviews alongside fixes.

When changing a selector, keep an example of the edit it should catch and a nearby control in `cumulus.tests.json`. Run `./cumulus test` before and after the change. Use `expectBroken` to test failures separately from changed values. Add a `"kind":"document"` case for the wording and a nearby control. Keep new case fields in the Rust integration tests until the pinned setup action can read them.

<!-- watch[cli.coverage] -->
Run `./cumulus coverage --since origin/main` when the base has a registry. Inspect both locations, especially split paragraphs, short commands, and moved captions. Probe a material edit in the surviving text. Keep an intentional narrowing narrow and protect a separate fact with its own claim. Run `cargo test --locked --test coverage` after a comparison change.

<!-- watch[cli.unclaimed] -->
Run `./cumulus coverage --since origin/main --candidates --json`. Read both revisions for a changed heading, command, or caption that loses its only search term. Check the published form. Save the edit that would contradict the claim and the one that should leave it alone.

<!-- watch[cli.exclusions] -->
Before renewing a review, run `./cumulus coverage --since origin/main --fail-on-exclusion` on the staged paths. Check the diff for moves that also changed the text. Test the destination with `probe` once the registry includes it.

<!-- watch[cli.probe] -->
Use `./cumulus probe PATH --before TEXT --after TEXT --json` to try an edit in memory. Check the expected ID for each command in a guide, including inline commands, redirects, and the middle of a fenced example. For a mixed file, check each role separately. When values repeat, select one with `./cumulus probe PATH --pointer POINTER --value JSON --json` and try its neighbor as a control.

<!-- watch[cli.each] -->
When a claim covers one field across a whole list, try `each`. Check both a new entry and a change to an unrelated field. Keep one index when only that position matters.

<!-- watch[cli.passages] -->
Test retrieval with `./cumulus chunks --require-reviews --jsonl`. Remove one review in a copy and request a different ID. Expect exit 1 and empty output. Use `./cumulus chunks ID` to inspect pending text.

<!-- watch[cli.rollup] -->
For a change to spec coverage, set `VAPOR_SPEC_DIR` to a local vapor-spec checkout. Run `cargo test --locked --test spec_linker --test spec_rollup` and compare two product pins with `./cumulus spec rollup --spec-root "$VAPOR_SPEC_DIR" --critical --json REPO_A REPO_B`. Change the target version and check the component that loses verification.

<!-- watch[cli.inventory] -->
Run `cargo test --locked --test spec_platforms` for platform changes. Check a filtered report against the full inventory. Break one receipt outside the selection and expect the filtered command to fail.

Run before a pull request with a current build of the native binary.

<!-- watch[project.checks] -->
```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked
cargo test --locked
CUMULUS_BIN=target/debug/cumulus python3 tests/test_cli.py
CUMULUS_BIN=target/debug/cumulus python3 parity/check.py --seed 20261212 --cases 40 --stress
./cumulus check --require-reviews
./cumulus test
./cumulus demo
```

For impact analysis, replay the [Vapor history](examples/replay.rs) with `cargo run --locked --example replay -- ../vapor`. Add property tests for parsers and graph changes. For changes to review policy or selector grammar, run `kani src/policy.rs --output-format terse` with Kani 0.68.0. Run `bash packaging/test-release.sh` and ShellCheck for release changes.

Use a draft pull request, independent review of its pushed commit, and a squash merge after CI passes. Publish from a version tag on main. Confirm the signed release and verify the downloaded binaries before updating integrations.

After publication, run `bash packaging/pin-release.sh vX.Y.Z` with the GitHub CLI and jq. Review the tag, commit, and asset digests in `packaging/release-digests.txt` against the signed release. Run `bash packaging/test-setup.sh`. Land the manifest through a reviewed pull request. Use the resulting action commit in consumer workflows. Update the README workflow and installation examples together. Replay all four cases with the pinned binary, then remove the download marker and check that the wording test catches the omission.
