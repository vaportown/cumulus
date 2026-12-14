# What Cumulus verifies

Reproduce the checks from a source checkout. The released executable runs without Rust or Python. Building from source needs stable Rust. Compatibility tests use Python 3.11 or later and Git.

```sh
cargo build --locked
cargo test --locked
CUMULUS_BIN=target/debug/cumulus python3 tests/test_cli.py
CUMULUS_BIN=target/debug/cumulus python3 parity/check.py --seed 20261212 --cases 40 --stress
```

## Start with a counterexample

| Change to replay | A check that missed it or overreacted | Regression |
| --- | --- | --- |
| Append a word to a caption | Index checks missed the extra word. Watching the entire array flagged timing edits | [Select the text in every row](tests/each.rs). Check missing fields, order, duplicates, nulls, and the adjacent timing control |
| Change one of two identical lines in a script | A literal edit matched both the voice and caption | [Select each role by JSON pointer](tests/pointer_edits.rs) and compare the affected and broken IDs. Vary the date, fingerprint, and assessment in a second checkout |
| Edit the second command in a fenced example | A line selector on the first command missed the change | [Probe both file roles](tests/probe_cli.rs) and compare with [independent rescans](tests/probe.rs) |
| Edit a field under a long parent key | Counting a comparison and a selection together rejected suites that fit the work budget | [Pointer tests](src/exercise/change.rs) charge only the selection for related paths and fall back to a file pass for keys with many escapes. |
| Edit 128 fields in one caption file | Repeating the file cost for every list exhausted the work budget | [Caption cases](tests/field_scope.rs) check 192 word lists. Each edit visits the related pointers and retains the checks on the full JSON input and result. |
| Replay 64 edits to a 512 KiB file with 64 distinct selectors | Counting a file pass per selector exhausted the work budget | [Source cases](tests/source_cases.rs) compare the exact affected and broken sets for duplicate boundaries and changes inside a range. |
| Select most of a file with one range | Charging separately for finding the range and hashing it reduced the number of edits a suite could run | [Budget tests](src/source.rs) exercise both selector orders at the exact limit and one byte below. |
| Edit a guide between a check and an export | A separate check could approve different text | [Passage tests](tests/reviews.rs) require one strict analysis and no output on a pending review, including an unrelated dependency |
| Request `--json` on a review batch | The command listed the flag in its help and rejected it at runtime | [Review commands](tests/reviews.rs) produce the same bytes with and without the flag and discard malformed batches. |
| Compare two Vapor releases against a profile | Four changed selectors on one file printed the same reason four times | [Selector reports](tests/selector_report.rs) identify the exact indices and distinguish a changed value from a broken check. |
| Append a ninth project slot | Eight element pointers missed it and a text watch flagged three formatting edits | [A root pointer](tests/root_pointer.rs) catches array changes and permits object key reordering and whitespace edits. |
| Remove a marker from one of two guides | Both source tests passed because they exercised the release file | [The README test](tests/project.rs) checks whether the download sentence reaches the intended claim. |
| Edit every watched passage in a combined manual | Repeated scans of the entire manual exhausted the work budget | [Document cases](tests/document_cases.rs) compare 2,048 independent edits within the same limit. A retained blank line bounds each side of a local comparison. Markers and targeted quotes require a full scan. |
| Delete Linux from both sides of the demo | A filename watch survived, so the demo could lose its contrast | [The project suite][suite] tests the function body and leaves a change to the preceding comment alone. |
| Remove an equality test while keeping the array watch | A changed array reached the same claim after the guard disappeared | [Source cases](tests/source_cases.rs) check the direct failures separately, including the empty set on an append. |
| Remove provider forwarding while preserving the flag name | A matching help string hid a dispatch change | [Source cases](tests/source_cases.rs) compare affected IDs with explicit expectations, including controls and transitive dependents. |
| Run 16 edits on a 1 MiB source selected by 128 claims | Charging the same selector 128 times exhausted the work budget | [The shared selector regression](src/properties.rs) exercises all 2,048 expected hits. |
| Compare two Browser releases during a site's first review | All 105 claims came up for review, although two selections changed | [The change filter](tests/project.rs) follows those sources, including deletions, through dependent claims and keeps unrelated deadlines in the full check. |
| Index 1,171 links ending in `/reference.html#run` and put two other links on each line | Testing every link at each ending exhausted the work budget | [The lookup test](src/literal.rs) crosses the 32 KiB boundary and charges one lookup for the shared length. |
| Repeat a short suffix 1,024 times next to an 8,192-byte phrase | The index inherited every copy at each matching state | [The matcher](src/literal.rs) stores one pattern, retains distinct owners, and limits the number of inherited suffixes. |
| Add 26 phrases to a 427-phrase site | The budget counted a scan per phrase while the matcher read the page once | The [growth test](tests/project.rs) finds shared watches and folded candidates beyond two GiB of equivalent individual scans. |
| Quote one method in a playback example and search for the others | Unmarked lines in the same selected passage kept appearing as leads | [Search by covered lines](src/search.rs) checks interval membership against a linear union. The [CLI test](tests/project.rs) keeps a second example and a sibling JSON field visible. |
| Change a qualifier after an editor reads the page | A later single record can describe different text | [Guarded decisions](tests/reviews.rs) reject the whole batch on a stale passage, source, or review map. |
| Supply a verdict as a JSON object or write a review near 8 MiB | A decoder accepted an object as a verdict, and formatting could produce a file over the read limit | Tests require string verdicts and reject oversized output before writing any bytes. |
| Edit the rotation bullet next to a forge count in the Vapor README | Paragraph review reopened the unrelated count | [A line target](tests/project.rs) ignores adjacent rows and catches a qualifier on its own line. |
| Approve a changed source with two unreviewed dependents | Passing the parent erased the change signal downstream | [A chain of three claims](tests/project.rs) requires each review separately. |
| Edit a helper below the forge table | Watching the entire file flagged an unrelated change | Select the table by unique boundary lines and compare its contents. |
| Close the report pipe | A write error changed a pending check into a pass | Both buffered and streamed checks retain exit 1. |
| Delete a JSON field containing null | Missing values shared the hash of null | A missing file and a missing pointer invalidate the review and dependent evidence. |
| Remove a review file | A claim without a deadline could pass without evidence | [Strict mode](tests/test_cli.py) rejects missing, empty, and partially populated review files. |
| Preserve an old assignment in a line comment | A substring survived the edit | An exact `line` rejects the comment while ignoring indentation. A block comment can preserve a whole line. |
| Put identical words in speech and captions | An unscoped quote matched twice | Two JSON pointers select separate strings. A qualifier changes the affected key. Timing edits preserve both. |
| Change a JSON boolean to an integer | A presence check missed the type change | `equals` compares the typed values, including null versus missing. |
| Move a paragraph | A line-number hash would invalidate the evidence | Keys and review fingerprints omit line numbers. Repeated locations remain available. |
| Remove a platform from a release | A review of the README alone missed an install step | [The demo](src/lib.rs) reports both passages. |

[suite]: cumulus.tests.json

The [historical replay](examples/replay.rs) reads the Vapor revisions containing the GitLab change, the correction, a copyright edit, and an enum reorder. It compares a file watch with a literal selector, checks the matching lines, then replaces the invalidated anchors. It makes no checkout changes.

The [README integration test](tests/project.rs) copies the four sample files, checks the color change, then removes Linux and compares the two passages with the published output. It creates a local test merge and runs the CI command in a depth-two clone. CI also compiles all targets on the minimum Rust version in `Cargo.toml`.

A release notice names a page while two citations name different sections. Exact matching can miss one. Listing all paths can repeat a shared descendant. The [reference tests](tests/references.rs) compare one graph export and individual lookups with an independent walk over generated dependencies.

The [bounded graph test](src/reference/tests.rs) compares the Rust traversal with an independent transitive closure. With five vertices in topological order, ten edges are possible. The test checks all 1,024 edge sets and all 32 sets of matching citations per graph. It compares membership, immediate parents, and order, including nodes that cite the source and inherit it. The bound covers 32,768 inputs. Generated cases extend the comparison to sixteen vertices and both URL modes.

A renamed version constant in an unrelated document stopped a pricing lookup. The registry-only test renames a target, checks that the full lookup fails, and compares the plan with the report after repair.

The [CLI properties](src/cli_properties.rs) also vary argument order. Supplying `--repo` on both sides of a command once let a passing checkout hide a failed comparison. The tests require every distinct alias to survive and every duplicate to fail.

The [repository lookup tests](tests/references.rs) generate sources with and without URLs, local files, and similar aliases. An upstream release can affect a guide through a second claim. The tests compare each immediate parent, the original source indices, and the scanned and unscanned reports.

<!-- watch[cli.cases] -->
The [field edit tests](tests/pointer_edits.rs) put a file with 500,000 values in both roles. Counting the parsed input twice rejected a source at 250,001 values. Each role borrows the same decoded input and result. Adding one value fails. The [property test](src/exercise/change.rs) compares escaped keys, Unicode, and repeated tokens with a separate `pointer_mut` edit, then compares the prefix and suffix byte for byte.

<!-- watch[cli.each] -->
An edit to the generated word “increments” in a Vapor video escaped the phrase check. The player reads `words`, and the phrase has its own `text`. The [array tests](tests/each.rs) build the expected list separately. They compare fingerprints after changing the timings, replacing a word, or appending one. The [cost test](src/source.rs) sets the budget one byte below the charge for the repeated lookups.

## Reproduce a lost passage

<!-- watch[cli.coverage] -->
Run `cargo test --locked --test coverage`. The [fixtures](tests/coverage.rs) split off a qualifier, move an instruction to a new file, and change a video from line quotes to JSON pointers. Moving both selectors should give zero gaps. Dropping only the caption must report its field even when a spoken copy shares its line. The property tests vary reflow, Unicode separators, escaped keys, field positions, and the number of covered and uncovered copies.

<!-- watch[cli.coverage] -->
The directory test compares two builds without Git or review files. It rejects a missing directory or two baselines. Run `cargo test --lib repeated_words_pay` to compare equal-sized captions against the same budget. Repeated words share a spelling. Additional positions can exhaust the budget on their own.

<!-- watch[cli.coverage] -->
Kani checks `lost_passages_preserve_multiplicity` and `split_fragments_never_include_the_retained_side` for all machine-sized counts. A paired loss needs both a decrease in covered copies and an increase in uncovered copies. A short split range excludes the retained block and cannot overflow. These proofs concern the counting and range decisions. The tests exercise Git, parsing, and matching. Neither establishes that an editorial decision was correct.

<!-- watch[cli.exclusions] -->
Run `cargo test --locked --lib history::exclusions` to compare the Git classifier with an independent count of every deletion and addition. The tests vary record order, object ID length, and both registries. The [move proofs](src/policy/move_pair.rs) check that one deletion and one addition give the same pair in either order. A third path makes the pairing ambiguous, and further observations preserve that result. Git supplies the object IDs. The proofs cover the decision given those IDs.

<!-- watch[cli.unclaimed] -->
Run `cargo test --locked --test candidates`. The heading fixture removes the only term that could lead a reviewer to a changed promise. The video example keeps speech and caption on one JSON line. The property test generates selected and unselected copies and compares the report with a separate count of each spelling. A vocabulary change on its own must stay quiet.

<!-- watch[cli.unclaimed] -->
The wrapped command has a search term that starts with a space. Removing the flag must point back to the indented line. For a video cue, a second property test moves line selectors inside one string across three kinds of Unicode line breaks. It checks that the same cue creates no candidate and that a new cue lists only the matches outside selected lines.

<!-- watch[cli.unclaimed] -->
Kani checks `candidate_surplus_separates_rewrites_from_marker_changes` for every combination of four machine-sized counts. It accounts for newly unselected copies first as losses of coverage, then as candidates. Swapping snapshots counts removals. The proof covers the arithmetic. The fixtures exercise discovery and the CLI.

## Check the review rule

Run Kani 0.68.0 on the same [decision functions](src/policy.rs) that the CLI uses.

```sh
kani src/policy.rs --output-format terse
```

- `line_hits_preserve_presence_and_unique_order` checks every six-row sequence of starts, ends, and other lines. At each prefix, the state must agree with independent counts and return the first and last byte offsets of a unique ordered pair.
- `extra_range_work_charges_all_but_one_maximum` checks four arbitrary machine-sized lengths. After each step, the charges plus the longest span must equal the total length.
- `pointer_overlap_observes_whole_tokens` compares every pair of byte strings up to eight bytes each with a bytewise model. A shorter path must end at a token boundary. Property tests compare longer paths and escaped keys with full scans.
- `token_offsets_bound_the_prefix_and_suffix` compares the offset calculation with a wider integer model for every machine address, token size, input length, replacement length, and limit. It checks containment and the resulting length. Parsing the token and matching its bytes are outside the proof.
- `accepted_edits_have_one_bounded_span` checks all machine-sized source and edit lengths, both optional search results, and the byte limit. It proves that accepted offsets agree, empty selections fail, the span fits, and the edited length stays within the limit. The search algorithm and Unicode slicing are outside this proof.
- `identical_watches_cross_exactly_the_intervening_files` compares the position of an explicit watch and a literal match among other documents. It varies the edited file and the counts of both kinds of entry from zero to 255 in each of four files. Quotes have their own position between the two groups. The [integration test](tests/document_cases.rs) includes a quote from a second file.
- `passage_edits_cover_added_removed_and_replaced_contexts` checks complete and truncated projections up to four claims with arbitrary optional eight-bit digests. It checks presence, disappearance, and changed values, including that a rejected projection leaves the result untouched.
- `edits_follow_exactly_the_reachable_paths` compares the edit runner's propagation function with every explicit path in four ordered claims. It varies all six possible edges and two selectors per claim, each with independent change and failure bits. It checks that every direct failure reaches dependents and that only a claim with a direct failure enters the broken set.
- `separate_roles_reach_the_same_claims_as_a_joint_edit` checks all graphs on four ordered claims. Each claim can have a quiet, changed, or broken source and an independent passage edit. Following the two roles separately reaches the same claims as following the combined changes. Passage edits leave the set of broken source selectors intact. This checks propagation. File matching and JSON output have separate tests.
- `longest_fitting_suffix_keeps_the_key_cap` checks all 16 possible thresholds for the suffix search. It returns the longest usable width in at most five checks.
- `shorter_suffixes_cannot_split_a_key` checks byte strings up to length eight. If two strings have the same search key, shortening the key keeps them together.
- `leading_bytes_keep_exactly_the_inserted_values` checks every 256-bit set of first bytes. Adding any byte preserves membership for every other byte and sets the requested bit. The initial set is empty.
- `split_keys_match_exactly_the_full_phrase` checks all phrases of one to six bytes against all prefixes of an eight-byte line. It varies the key limit from one to seven bytes. It checks that looking up a complete byte slice at a matching ending agrees with a direct comparison of the phrase.
- `finishing_a_search_preserves_every_group` checks four pending terms across three groups, all initial group hits, all owner assignments and match results, and all eight-bit probe budgets. A successful fallback returns the union of the hits. Too few probes return an error.
- `a_batch_cannot_hide_a_pending_ancestor` checks the parent and leaf submissions in a chain of three claims with a retained middle record. It varies verdicts, fingerprint matches, hard failures, and the middle record's presence, age, and interval.
- `every_review_decision` checks all combinations of review presence, fingerprint match, verdict, 64-bit ages and intervals, hard failures, dependency state, changed sources, and comparison mode against a separate pass condition. For fixed upstream decisions, requiring a review admits exactly the passing cases with a record. The proof covers both explicit intervals and the 30-day default.
- `change_reachability_is_independent_of_review_debt` checks four claims in a diamond. It varies every direct change, failure, and expiry independently in both comparison modes. The historical report follows each changed input through both branches. A pending review or failed check on either branch always reaches the final claim.
- `a_review_cannot_hide_an_affected_descendant` checks two reviewed parents, a reviewed intermediate claim, and an unreviewed descendant. Each incoming change can originate independently.
- `passage_bounds_preserve_the_quote_and_only_its_context` compares the production binary search with a linear scan over every nonempty span and every pattern of paragraph breaks in up to six lines. It also checks that selection without expansion preserves the exact span and that recomputing context between unchanged blank lines gives the same bounds.
- `references_drop_only_a_named_resources_fragment` checks all byte strings up to length 12 in both modes. The key remains a prefix. Empty and fragment-only inputs retain their spelling. In resource mode a named reference ends at the first literal `#` or the end of the input.
- `selectors_up_to_twelve_bytes` verifies ID and pointer grammar equivalence and bounds for every byte sequence of length 0 through 12. The length bound applies to this proof only.

<!-- watch[cli.rollup] -->
The [coverage proofs](src/policy/coverage.rs) vary both 64-bit versions, the marker kind, and pointer validity. A verification needs matching versions and valid pointers. Merging repositories cannot create verification from weaker evidence. Folding component states preserves a declared gap regardless of order or repetition. [Generated matrices](src/spec/rollup.rs) compare that fold with separate set queries.

These checks cover the named functions. They do not prove Git, the JSON decoder, SHA-256, the filesystem, or the accuracy of a claim.

<!-- watch[cli.rollup] -->
The [cross-repository tests](tests/spec_rollup.rs) put the proof file outside the marker globs. The verification fails with an untracked file and passes after staging that file. Substituting a link or a duplicate JSON key removes verification. The archive control works without Git metadata.

## Generate inputs

[Property tests](src/properties.rs) compare cycle detection with a transitive closure algorithm and changed-claim propagation with an independent reachability calculation. The batch property compares submitted decisions with a separate reachability calculation on graphs of up to eight claims, reverses submission order, and reopens the emitted reviews. Random lists and Unicode separators test that moving a line target preserves its key and review fingerprint while changing text on either side of the quote changes both. Generated strings exercise selector syntax, escaped JSON fields, duplicates, arbitrary UTF-8, paths, globs, markers, and passage export.

The [source case properties](src/properties.rs) compare the runner with separate `affected_by_files` comparisons on up to twelve claims. Cases mix ranges, pointers, file watches, lines, and substrings. The property compares affected IDs and the set of failed claims with a separate scan of the edited files. A second property counts Unicode matches at every character boundary, including overlaps. The [integration tests](tests/source_cases.rs) exercise alias isolation, ambiguity, malformed input, and CLI exit status.

[Document case properties](tests/document_cases.rs) compare reported IDs with two independent scans of each example. They change line endings, code comments, Markdown qualifiers, JSON caption and speech fields, and the order of up to twelve interdependent claims. A second property edits text across paragraph breaks and Unicode separators. [Root pointer tests](tests/root_pointer.rs) cover escaped string values, array contents, and order.

[CLI tests](tests/test_cli.py) run Git comparisons in disposable repositories and check exit codes, record expiry, source binding, and terminal escaping. The [differential suite](parity/README.md) compares reports and review fingerprints with a frozen copy of the original Python release. Its stress cases cover Unicode case folding and finite binary64 values. The suite documents the stricter input handling.

Version 1 hashes the claim definition, source and dependency hashes, and ordered passage contexts. The byte contract uses sorted JSON keys, ASCII escapes, and spaces after commas and colons. See [the encoder](src/json.rs). The hash commits to selected inputs. A reviewer can supply false evidence or change the registry. Inspect those changes during code review.

<!-- watch[cli.spec] -->
Set `VAPOR_SPEC_DIR` to test a local specification in a temporary copy. The [linker test](tests/spec_linker.rs) rebuilds the index and compares every byte. The [pin test](tests/spec_rollup.rs) advances the specification, changes the clone's working copy, points a matching index and digest at the wrong commit, and installs a Git replace ref in a disposable repository. Only the commit named in the lock can supply the index.

<!-- watch[cli.inventory] -->
The [inventory tests](tests/spec_platforms.rs) vary the order of evidence and the placement of hosted builds. A Linux job cannot qualify another architecture. URL tests cover punctuation in vendor links, escaped labels, and a file name with a hash sign. Filtering the table cannot hide an invalid receipt in a different row.

## Compare performance locally

Build with `cargo build --release --locked`. Run `python3 parity/reference.py` and `target/release/cumulus` against identical working files, repository bindings, and a fixed local revision. Check the JSON results before comparing timings. A run of `affected` resolves the revision, lists selected blobs, and streams their contents through one Git process. Large path lists require additional tree queries. Tracked document globs use an additional file listing.

On an Apple silicon Mac, a site build with 652 documents, 50 claims, and 3,118 matches produced byte-identical `scan --json` reports with the signed 0.3.0 binary and the 0.4.0 release build. Across three pairs of runs, median CPU time fell from 986 ms to 166 ms. One `record-batch` call for 50 inconclusive decisions took 164 ms of CPU at the median. All 50 remained due. Editing one selected passage or changing the prior map rejected the batch without printing a new map. These figures describe that build and machine.

The [literal matcher](src/literal.rs) shares an index across claims. Watches use the original text. Candidate searches use folded text. The index holds 8 to 16,384 distinct phrases. Extra phrases and phrases longer than 32 KiB use direct searches. The automaton has a separate limit of 2,048 keys totaling at most 32 KiB across 64 or fewer byte lengths.

When the phrases exceed any automaton limit, each key keeps up to the last 16 bytes of a phrase. Cumulus shortens the endings until they fit. If a key keeps fewer than five bytes, a second lookup groups phrases of five or more bytes by their last five bytes. Shorter phrases stay in the same search. For each candidate length Cumulus compares the first byte with the set of possible starting bytes before looking up the complete phrase. Two links that share an ending can have different owners. A key can start inside a Unicode character. Claims that share a phrase keep separate hits. The work budget charges the line scan, candidate visits, full phrase lookups, flag changes, and each claim reached. The index switches to direct searches of unresolved groups after repeated matches. It also switches before the bytes in candidate lookups, including misses, would exceed the cost of scanning the line once per distinct phrase. Both paths charge the same work budget.

A guide update brought the site to 2,099 distinct phrases. Cumulus 0.10.0 searched the final 51 separately on every line and ran out of work during edit replay. The same phrases share 2,024 keys. One replay took 954.1 MiB of the 2 GiB work allowance. All 1,431 results matched eight smaller runs of 0.10.0 by case ID. Both caught an unrelated Forum shortcut reopening the Mac guide. Restricting the watch to the mapped Mac shortcuts removed that alert.

Adding 12,000 synthetic references to the same registry forced shorter endings. With hexadecimal identifiers the automaton kept two bytes. With mixed-case Base64 identifiers it kept one. Both runs returned the original 1,431 results. The larger charge was 1,157.3 MiB. These figures measure the scanner's work counter. Input size, memory use, and elapsed time are separate measures.

Two smaller guides exposed problems with the short keys. An ordinary line of text triggered thousands of direct searches for three-byte tags. Unrelated links ending in `.html` triggered full lookups of dozens of two-kilobyte URLs. The [regressions](src/literal.rs) bound the work on both guides, then add a matching phrase after the noise. A separate test repeats the same starting and ending bytes with different text in between. It covers a 32 KiB phrase and a group of 64 lengths.

A site suite with 1,505 phrases totaling 37,392 bytes exhausted the 2 GiB limit. The same 405 cases used 655.8 MiB of the work budget after indexing the endings and clearing only the flags set by a hit. We compared the reports with seven smaller runs of the published 0.7.0 binary. The three unexpected matches agreed across both versions. Two source links shared lines with other claims, and one change to provider selection also affected the routing guide.

A build of vapor.town had 664 documents and 427 watch phrases. Adding 26 phrases or copying 67 pages exceeded the old limit. On the original build, ten CLI invocations produced identical output and exit codes with 0.4.0 and the 0.4.1 release build. With 731 documents and 640 phrases drawn from the site, an independent search found the same 4,066 claim, file, and line combinations. Inputs that exceeded either the work or occurrence limit produced exit 2 with no report.

## Compare path names across filesystems

Run `cargo test --locked source_names` and `cargo test --locked --lib storage::tests` on macOS and Linux. The fixtures change the case of a recorded file, substitute a directory with another spelling, and compare composed and decomposed accents with Git’s Unicode conversion enabled. The property test compares disk and in-memory lookups. A fallback test checks the work limit for directory entries.

Path resolution keeps an open descriptor for each step. Cumulus compares the final name on the descriptor with the requested bytes. When the platform cannot report the name, it looks for the exact directory entry under the parent descriptor. The fallback spends up to 32 MiB per path, charging each entry its name length plus 64 bytes. It reads file contents through the original descriptor. Use a stable checkout for a review.

## Admit a release

Each [package build](packaging/build.sh) checks the version, demo, project, and source cases using a binary with an empty executable search path. Linux musl builds also check for a dynamic loader or linked libraries. [Publisher tests](packaging/test-release.sh) exercise upload interruption, retry, tag movement, and digest disagreement. A release tag must resolve to a commit on main. Publication checks the signed GitHub release attestation, the tag object ID, and every asset digest. Never replace published bytes.

## Install the release in a workflow

The [pin generator](packaging/pin-release.sh) compares the GitHub release statement with the repository, tag object, source commit on main, full asset list, and SHA-256 digests. A maintainer reviews that manifest with the action. The [installer](packaging/setup.sh) uses the digest from the pinned action commit. It needs HTTPS access to the public release and takes no token, download URL, or version input.

Run `bash packaging/test-setup.sh` for the offline cases. They include moved tags, unsigned bytes, a malformed manifest, a changed download, an unsupported runner, and an executable that reports the wrong version. CI also installs the published binary and runs the demo and project checks. Pinning a consumer workflow to the reviewed action commit keeps its installer and manifest together.
