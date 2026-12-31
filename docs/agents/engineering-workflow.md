# Engineering workflow

## Start or switch worktrees

Refresh `origin/dev` with `git fetch origin dev` when current integration state
matters. Use `git status -sb` to identify user changes. For a new isolated
branch, start from the intended revision and run `bun install --frozen-lockfile`.
Run `bun run doctor` in the active checkout. In older checkouts without the
script, run `python3 /path/to/current/scripts/environment.py` from the older root.

The doctor reads local refs only. A stale `dev`, missing tools, missing local
binaries, or missing, non-executable or unverified custom hooks return nonzero.
Feature-branch divergence is informational. Inspect custom chaining manually;
preserve existing hooks. The doctor checks presence, not toolchain compatibility.

## Fix and verify

1. Reproduce the failure on the base. Record the user outcome, ordering and
   failure point. For frontend races, use `deferred` from `src/test/deferred.ts`
   and install `captureEvents()` from `src/test/events.ts` in `beforeEach` when
   exercising mocked listeners. Confirm the operation actually started before
   releasing it. Run `bun run test <test-file>` during iteration.
2. Run relevant invariants and focused regressions after changes. For consequential
   changes request independent behavior and [standards](../../CODING_STANDARDS.md)
   review. Resolve blockers and recheck changed behavior. Evaluate introduced
   warnings against the diff; an aggregate diagnostic score alone is advisory.
3. Let commit and push hooks perform the full local checks. Run a complete gate
   manually to investigate failures, changed gates or environment concerns.
   A successful push gate may be reused for up to 15 minutes only when the
   workspace files, relevant tool versions and tool environments are unchanged;
   the log explicitly says when this local shortcut is used, and CI remains
   authoritative. Follow [failure handling](../../AGENTS.md#running-tests). CI also builds the
   frontend. Check required CI and the reviewed head SHA before authorized merge.
   For slow runs, compare `Gate:` lines in commit and push logs across several runs and
   compare setup and build steps separately before changing the pipeline.

## Working within resource limits

- Bound non-mutating GitHub CLI reads with
  `python3 scripts/gh_read.py <gh read arguments>` (for example,
  `python3 scripts/gh_read.py run list --limit 10`). It supports common list,
  view, status, search and non-watch check reads, exits 124 after 15 seconds by
  default, and deliberately rejects mutations and watches. Retry explicitly after
  checking connectivity rather than letting one network stall occupy a tool call.
- During Rust iteration, target the affected library tests, e.g.
  `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib ipc_tests`.
  Check that the expected tests ran. `--lib` excludes integration tests;
  complete the required checks above before handoff.
- Coordinate one Cargo build at a time per target directory, including hooks.
  On a file-lock wait, check which command is running before starting another.
  Batch filters by module and let one agent run the full gate for a shared revision.
- Under memory pressure, prefix the command with `CARGO_BUILD_JOBS=1` to
  serialize compilation. Expect longer builds. Check free space with
  `bun run doctor` before starting another cold worktree build. Preserve
  other worktrees' artifacts.
- When several independent PRs are waiting for required checks, run
  `sh scripts/watch-pr-checks.sh <pr> [pr ...]` once instead of sequential
  `gh pr checks --watch` calls. It preserves each PR's output and turns total
  waiting time into the slowest watch rather than the sum. Do not batch PRs whose
  reviews or merges depend on one another.
- On provider quota or capacity errors, save the current revision, completed
  checks and next action. Respect the provider's retry or reset time. Resume
  from that point; avoid launching duplicate sessions while capacity is limited.

## Long campaigns only

Define a promotion threshold and intended outcomes up front. At handoff, update
the active plan or use the existing [handoff skill](../../.agents/skills/handoff/SKILL.md):
record **intent, active worktree, reviewed SHA, evidence links, unresolved
decisions and next authorized action**. Recheck branch, PR, merge and CI state
against Git and GitHub on resume.

Keep confirmed regressions in tests. For an expensive deferred investigation,
record the base, environment, preconditions, minimal replay steps or sanitized
probe, results, limits and reopen trigger in its decision record. Temporary
logs are not durable evidence.

Close after one residual review of the integrated revision: account for every
objective, verify promoted fixes and required gates, distinguish product
decisions from unconfirmed schedules, and resolve any reproduced defect above
the threshold. Reopen only on new evidence or an explicit scope change.

## Worktree retirement

Run `bun run worktrees:report` with the intended `CARGO_TARGET_DIR` environment.
“Integrated” means HEAD is reachable from local `origin/dev`; squash merges
may require manual confirmation. Counts use Git's normal untracked directory
grouping. Ignored entries except top-level `node_modules/` and `dist/` exclude
a worktree from candidacy. Before retiring a candidate, verify the PR and branch, check ignored
files with `git status --ignored --short`, and check cache consumers including
other shells and Cargo configuration. The report only detects the supplied
target and conventional `src-tauri/target` directories. Preserve user files
and obtain explicit approval before removal. Neither diagnostic changes refs,
installs hooks or removes files.
