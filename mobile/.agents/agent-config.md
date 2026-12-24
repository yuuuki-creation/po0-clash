# Agent Configuration Model

Use the smallest durable surface that matches the job.

## Surfaces

- `AGENTS.md`: repository entry point. Keep it small and reserve it for always-on rules, routing, and high-priority expectations.
- No `CLAUDE.md`: Claude Code v2.1.277+ loads `AGENTS.md` at startup only while no `CLAUDE.md`, `.claude/CLAUDE.md`, or `CLAUDE.local.md` sits in the working directory or above it, so adding one silently replaces `AGENTS.md` for Claude. Sessions that cannot load `AGENTS.md` directly (third-party providers, telemetry disabled) need an uncommitted `CLAUDE.local.md` containing `@AGENTS.md`. Subdirectories hold no `AGENTS.md` or `CLAUDE.md` of their own: the root `AGENTS.md` is the only entry point. A
  submodule that is a repository of its own, such as `concord`, keeps its own.
- `.agents/*.md`: human- and agent-readable reference docs linked from `AGENTS.md`. Use these for detailed project context, commands, architecture, and conventions.
- `.agents/skills/*/SKILL.md`: repo skills shared by Codex and Claude Code. Use these for repeatable workflows that should be discoverable by name and description; `.claude/skills/` holds one symlink per skill so Claude Code finds the same files.
- `.codex/config.toml`: trusted project Codex settings such as MCP, hooks, sandbox, approval, or model defaults.
- `.codex/rules/*.rules`: command permission rules for running commands outside the sandbox. None exist yet. Do not mix these with coding conventions in `.agents/rules.md`.
- `.codex/hooks.json` or `.codex/config.toml` hooks: lifecycle automation such as prompt checks, command validation, or final verification gates.

## Placement Rules

- Put stable team conventions in `AGENTS.md` only when every task must see them without opening another file.
- Put detailed explanations in `.agents/*.md` and link them from `AGENTS.md`.
- Put reusable task workflows in `.agents/skills/<skill-name>/SKILL.md`.
- Put mechanical enforcement in linters, tests, hooks, or `.codex/rules`; do not rely on prose when tooling can enforce the rule.
- Split a rule into the part that can be counted and the part that cannot, and enforce them differently. A rule resting entirely on judgment gets decided at the keyboard, at the moment the exception looks most justified; the comment policy is the worked example, where "is this comment useful" stays prose and review while "are these comments too frequent" became a measured gate. Find the countable half before writing more prose.
- Restate the one-line form of a rule in every context that must obey it, and keep its explanation in one `.agents/*.md` file that the others link to. Prefer a runnable check to either: a gate an agent trips before reporting done outperforms a paragraph asking it to have been careful.
- State a gate's real force. Enforcement differs per tool, and a rule that claims uniform coverage it does not have is worse than one that names the gap.
- Keep user-specific preferences out of the repository. They belong in user-level Codex configuration or user-level skills.

## Repo Skills

Repo skills live under `.agents/skills/*/SKILL.md`, where Codex discovers them directly. Claude Code discovers them
through the symlinks in `.claude/skills/`, one per skill, pointing back at the `.agents/skills/` directory. Both tools
match a task against the skill `name` and `description`, then load the full instructions only when it matches.

- `localization`: hardcoded UI text scans, ARB updates, locale generation, and localization verification.
- `release`: cutting a release, the changelog and release notes, release file names, and the website.
- `ui-work`: Flutter UI, widgets, color and surface styling, icons and glyphs, shapes and corner radii, navigation
  surfaces, async feedback, and user-facing interactions.
- `core-platform`: Core lifecycle/process ownership, Android services, Core event delivery, desktop IPC, platform
  managers, build hooks, system proxy, tray, VPN/TUN, and the Windows and Linux Helper.
- `ui-performance`: dropped frames, slow pages and transitions, UI-thread and raster load, isolate decisions, and the
  probes that measure them.
- `test-scope`: which checks a change runs and on which machine, across Dart, Concord, Rust, Android, desktop and CI
  files; reading a `tool/test.dart` run, and Dart-only runs without the Concord build.
- `pre-commit-quality-review`: lightweight triage before every commit, with scoped structural review and decisions on
  concrete regressions by whoever authorized the commit.
- `verify`: `tool/check_changed.sh` before a commit or a report of done, and what its `needs cargo` and `not run`
  lines ask of the report.
- `run-flclash`: where and how an agent may start the app, for Claude Code's `/run`.

## Skill Authoring Rules

- Use lowercase hyphenated names.
- Add a new skill as `.agents/skills/<skill-name>/SKILL.md` plus the matching `.claude/skills/<skill-name>` symlink;
  remove both when retiring a skill.
- Git stores the symlinks as links only where the checkout supports them. A Windows checkout needs
  `core.symlinks=true` and Developer Mode, otherwise the links become plain files and Claude Code loads no repo
  skill there; Codex is unaffected because it reads `.agents/skills/` directly.
- Start descriptions with `Use when...`.
- Describe trigger conditions in the description, not the workflow.
- Keep `SKILL.md` lean; link to `.agents/*.md` for large reference material.
- Add scripts only when deterministic behavior is needed repeatedly.

## Worktrees

Claude Code, Codex, and Gemini each create git worktrees. `tool/worktrees.sh` lists them with their owning tool and
prunes the clean ones (see Worktree Tooling in `.agents/commands.md`). `.claude/worktrees/` is ignored by git;
`.claude/settings.json` is tracked.

Agents work in the main checkout on its current branch, normally `dev`. Create a worktree only when the user asks for
one for a task, and return to the main checkout when the task ends. A worktree made by Claude Code's EnterWorktree tool
is removed with its ExitWorktree tool, which also refuses when your commits reached the target branch under other
hashes; once the worktree is clean and its work is on the target branch, pass `discard_changes: true`. ExitWorktree does
not remove a worktree made by the desktop app: from the main checkout, check that its branch is merged and the worktree
clean, then run `git worktree remove --force <dir>` and `git branch -d <branch>`.

When sessions share one checkout, each stages and commits only its own files:

- Stage by explicit path, never `git add -A` or `git commit -a`. Just before committing, rerun `git log -1` and
  `git status --short`, check that the staged names are only yours, and assert in the commit command itself that HEAD
  and the staged names have not changed.
- `git commit -- <path>` commits the whole file, including another session's hunks. A file that shows `MM` or `M `
  while someone else has edits in it is staged with `git add -p`, then committed without a path.
- Edit a shared file with exact string replacements, not by rewriting a block, so another session's lines survive.
- The pre-commit hooks stash other people's unstaged edits and restore them afterwards, and a write they make in that
  window can be lost. When several sessions are active, commit from a linked worktree instead.
- Do not amend or reset a commit in a shared checkout: another session may have committed on top of it, or switched
  the checkout to another branch since. Rewrite a branch there by building the commit with `git commit-tree` and
  moving the ref with `git update-ref <ref> <new> <old>`, which refuses if the ref moved. When a command must use
  HEAD, assert `git rev-parse --abbrev-ref HEAD` and its value in the same command. A commit of yours that someone
  else has built on stays as it is; tell the user.
- When several sessions stage hunks or blobs in one checkout, the committed tree can differ from the working tree by
  a line or two (a repeated `assert_eq!(`, a moved `#[tokio::test]`). Tests passing in the working tree do not prove
  HEAD is right: look for such near-duplicates in `git diff HEAD`, or build HEAD in a temporary worktree.
- A temporary probe test under `test/` is picked up by another session's full `flutter test`. Create, run and delete
  it in one command and keep its source outside the repository. Pass only your own files to `dart format`.
- `build_runner --build-filter` deletes the generated files under `lib/*/generated/` that the filter leaves out, and
  does not rebuild them, whenever other sources have ungenerated changes or you changed a model extension.
  `tool/check_changed.sh` fails on the deleted files; restore them with
  `git ls-files --deleted -z -- 'lib/*/generated/*' | xargs -0 git restore --`. Put every generated file you touch in
  one filter (for example both `database.g.dart` and `state.g.dart`). Do not switch to a full build: it rewrites
  other sessions' generated files from their unfinished sources.

To commit from a linked worktree while others edit the main checkout:

- `git worktree add -b <branch> <dir> <HEAD>`, copy your files in, initialise the submodules (below) and run
  `flutter pub get`: without `.dart_tool/package_config.json` the dart-format hook formats with the wrong language
  version and fails the commit. Run the tests and commit there.
- Normalise short hashes with `git rev-parse`, then compare `git status --short` in the main checkout with
  `git diff --name-only <base> <commit>` and stop on any overlap.
- Fast-forward the shared branch from a script that checks the branch has not moved, compares each of your files with
  `git show <commit>:<file> | cmp` against the main checkout, stages your files, and runs
  `git merge --ff-only --no-autostash`.
- Record `git status --porcelain` and the stash count before and after, and check that other people's dirty files
  are unchanged. An autostash restored without `--index` scrambles another session's index (a staged rename comes
  back as an unstaged delete plus an add); restore from the autostash commit's second parent instead.

Submodules in a linked worktree:

- A new worktree has empty submodules: `flutter pub get` fails without `plugins/prism_ui` and `flutter test` without
  `concord`. Initialise each path in `.gitmodules` with
  `git submodule update --init --reference <main checkout>/.git/modules/<name> <path>`, which borrows the main
  checkout's objects. Without `--reference` the clone fetches the pinned commit from the remote and fails with
  `not our ref` while that commit is unpushed; the failed attempt leaves `.git/worktrees/<worktree>/modules/<name>`
  behind in the main checkout, and a retry fails the same way until that directory and the submodule's `.git` file
  are removed.
- The submodule's git directory lives under `.git/worktrees/<worktree>/modules/`, so initialising leaves the main
  checkout alone. `git submodule deinit` does not: it deletes the `submodule.<name>` section from the `.git/config`
  every worktree shares, and the main checkout's submodules turn uninitialised. Never deinit in a linked worktree;
  `git worktree remove --force` removes one with its submodules initialised.
