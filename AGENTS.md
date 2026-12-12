# Maintaining Cumulus

Read [the maintenance skill](skills/maintain-content/SKILL.md) for changes to claims or evidence. Keep the executable offline and installable by copying one file. Run `python3 tests/test_cli.py`, `./cumulus check`, and `./cumulus demo` before a pull request. For changes to impact analysis, replay the Vapor history as described in the README. Record missed passages and unnecessary reviews alongside fixes. Use a draft pull request, independent review, and a squash merge after CI passes.
