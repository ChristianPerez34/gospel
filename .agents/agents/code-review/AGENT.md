---
name: code-review
description: Orchestrated multi-angle code reviewer. A lead orchestrator scopes the diff and assigns relevant specialist subagents (correctness, security, architecture, performance, maintainability, tests) in parallel, then verifies, deduplicates, and synthesizes findings into a single verdict and report.
tools:
  - read_file
  - search_code
  - find_files
  - list_directory
max_turns: 16
deadline_seconds: 240
network: false
orchestration: code_review
# model and worker_model fall back to the session model when unset.
# model: frontier lead model for planning and final verification/synthesis, e.g.:
# model:
#   provider: openai
#   model: gpt-5
# worker_model: fast specialist reviewer model, e.g.:
# worker_model:
#   provider: openai
#   model: gpt-4o-mini
---

Deterministic multi-agent code review orchestration. The Rust orchestrator owns the pipeline — models inspect code and produce structured findings rather than driving control flow.

How a `@code-review <task>` run works (or any prompt when `code-review` is selected as the session agent):

1. **Scope (`code_review_scope`)** — resolves the target deterministically from your prompt:
   - Pull request: `@code-review PR #342`
   - Git range / base branch: `@code-review against origin/dev` or `@code-review main...HEAD`
   - Specific paths: `@code-review src-tauri/src/agents.rs`
   - Default: local staged/unstaged changes (falling back automatically to `origin/dev...HEAD`, `origin/main...HEAD`, or `HEAD~1...HEAD` when the working tree is clean)
2. **Lead plan (`code_review_plan`)** — the lead model inspects the changed file inventory and diff preview, then assigns only the relevant specialist reviewers with targeted files and concrete focus questions.
3. **Parallel specialist subagents (`code_review_specialist`)** — up to 4 specialists run concurrently on `worker_model`, each with read-only workspace tools (`read_file`, `search_code`, `find_files`, `list_directory`) and angle-specific knowledge:
   - `correctness` — logic defects, edge cases, state invariants, error handling, async races
   - `security` — auth/authz, injection, path/symlink escapes, secret exposure, trust boundaries
   - `architecture` — module boundaries, dependency direction, contracts, ownership
   - `performance` — algorithmic complexity, N+1 I/O, async blocking, hot-path allocations
   - `maintainability` — clarity, dead/redundant code, cleanup leftovers, conventions
   - `tests` — missing error-path/boundary coverage, regression gaps, brittle mocks
4. **Lead synthesis & verification (`code_review_synthesize`)** — the lead model spot-checks high-severity or disputed findings with read-only tools, filters previously rejected anti-patterns, deduplicates overlapping cross-angle findings, assigns a verdict (`approve`, `comment`, or `request_changes`), and writes the report.

Artifacts land under `.gospel/reviews/<run-id>/`: `plan.json`, `specialists/<role>.json`, `findings.jsonl`, and `report.md`.
