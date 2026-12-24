---
name: verify
description: Use when about to commit, or before reporting a change done, to run the checks the changed files need.
---

# Verify

Run `bash tool/check_changed.sh` (`make precommit`) before committing or reporting a change done. Without arguments it
checks the staged, unstaged and untracked changes; `bash tool/check_changed.sh -- <path>...` checks the given paths,
relative to the repository root. It exits non-zero when a check it ran failed, and prints each failure's name, command
and output last.

The script runs only the host checks that finish in minutes. The lines it prints instead are not passes:

- `needs cargo: <command>`: run it where cargo builds are allowed, as the test-scope skill says, or report it as
  skipped with the reason.
- `not run: <reason>`: the check needs another platform, a device or CI; report it as skipped with that reason.

Before sending a change for review, still run the test directories it touches as the test-scope skill says; the
script runs only the tests of the changed files.
