## Package manager

This project uses [Bun](https://bun.sh/) as its package manager (`bun.lock` is present at the repo root). Prefer `bun` over `npm` for installing dependencies, running scripts, and executing project commands.

## Working in this checkout

At checkout or worktree changes, read the active tree's `AGENTS.md` and run `bun run doctor` (compares with local `origin/dev`). For gate selection, investigations, campaign handoffs, closure and `bun run worktrees:report`, see [engineering workflow](docs/agents/engineering-workflow.md).

For independent review, apply [CODING_STANDARDS.md](CODING_STANDARDS.md). Before revisiting concurrency, persistence or recovery risks, check the [hotspot inventory](plans/harden-architecture/hotspot-inventory.md) and its linked decisions.

## Running tests

Run `bun install` to activate the repository hooks. On any commit or push
failure, diagnose and fix the cause, rerun the failed gate (`bun run check:commit`
or `bun run check:push`) and retry only when green. Never bypass hooks with
`--no-verify`, override the hook path, or weaken checks. If blocked, report the
failure instead of pushing. For architectural hardening waves, require a regression
check, relevant invariant verification and independent review before closing a wave.

The frontend test suite uses [Vitest](https://vitest.dev). Always run it with:

```bash
bun run test
```

This executes `vitest run` (defined in `package.json`'s `test` script), which honors the Vitest-specific setup in `src/test/setup.ts` (`vi.mock`, `vi.mocked`, etc.).

Do **not** use `bun test` to run the frontend suite. `bun test` invokes Bun's native test runner, which does not understand Vitest APIs like `vi.mock`/`vi.mocked` and will fail the Vitest-based tests. (`bun test` is only appropriate for Bun-native test files if any are added in the future.)

## Verification specs (spock)

Stateful protocols and harness state machines are modeled in `spec/*.spock` and checked with [spock](https://spock.leostera.dev):

```bash
spock spec/
```

This runs concrete models through the model checker and abstract models through the prover (install `z3` for proofs beyond the built-in prover: `brew install z3`). Run it whenever a modeled protocol, state machine, or implementation changes. If a run diverges from the spec, fix the code or update and re-prove the spec first — never weaken an invariant to hide a bug. When a modeled action or field changes, update its spec and replay test in the same change.

## Agent skills

### Issue tracker

Issues live in GitHub Issues at `github.com/ChristianPerez34/gospel`. See `docs/agents/issue-tracker.md`.

### Triage labels

Five canonical triage roles mapped to GitHub labels (default names). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context layout — one `CONTEXT.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.

### Skill system

Gospel discovers user-authored skills from the workspace and global data directory. See `docs/agents/skills.md` for the system overview, matcher spec, slash command semantics, and skill optimization. See `docs/agents/skills-frontmatter.md` for the SKILL.md schema and parser rules. See `docs/agents/skills-scripts.md` for script execution rules. See ADR-0011 for staged optimization.

### Command execution

For shell, Git, GitHub CLI, skill-script approvals, Ask/Auto policy, deny rules and workspace scope, read [command execution](docs/agents/command-execution.md) before changing behavior.
