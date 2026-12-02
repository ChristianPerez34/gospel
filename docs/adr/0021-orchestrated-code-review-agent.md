# ADR 0021: Orchestrated Multi-Agent Code Review

## Status

Accepted

## Context

Gospel's existing `ReviewEngine` (`run_review` / `run_multi_review`) runs fixed Rust prompts across five focuses on a single session model and concatenates their outputs. It has no lead orchestrator to scope the diff and select relevant specialist angles, no cross-angle deduplication or lead verification pass, no `model` / `worker_model` split, and no `@code-review` custom agent entry point.

ADR-0016 introduced custom agents (`AGENT.md`) and deterministic Rust-owned orchestration (`AgentOrchestration::Sweep`) for `bug-bounty-sweep`. The same seam fits a multi-agent code review workflow cleanly without breaking existing `run_review` / `run_multi_review` callers.

## Decision

Add `AgentOrchestration::CodeReview` (`orchestration: code_review`) and ship a built-in `.agents/agents/code-review/AGENT.md` workspace agent backed by a deterministic four-phase Rust orchestrator (`src-tauri/src/review/orchestrator.rs`):

1. **Scope (`code_review_scope`)**: Deterministically resolves the target from the user's prompt — PR (`PR #N`), git range (`against <ref>` / `a...b`), explicit workspace paths, or local diff with clean-tree branch fallback (`origin/dev...HEAD`, `origin/main...HEAD`, `HEAD~1...HEAD`). Filters binary and secret-like files and fences all untrusted diff content with `wrap_untrusted`.
2. **Lead Plan (`code_review_plan`)**: Runs on `model` (lead) to choose relevant specialists from six roles (`correctness`, `security`, `architecture`, `performance`, `maintainability`, `tests`), map files to each role, and pose change-specific focus questions. Falls back deterministically to a default panel if planner JSON fails.
3. **Parallel Specialist Subagents (`code_review_specialist`)**: Runs up to four assigned specialists concurrently on `worker_model` (falling back to the lead/session model), each constrained to read-only workspace tools (`read_file`, `search_code`, `find_files`, `list_directory`), bounded turn/deadline guards, and angle-specific knowledge. Filters findings against the workspace `AntiPatternStore`.
4. **Lead Synthesis (`code_review_synthesize`)**: Runs on `model` with bounded read-only tools to spot-check high-severity or disputed claims, deduplicate overlapping cross-angle findings, assign a verdict (`approve`, `comment`, `request_changes`), and produce a single Markdown report. Falls back to deterministic cross-specialist deduplication if synthesis JSON fails.

Per-run artifacts (`plan.json`, `specialists/<role>.json`, `findings.jsonl`, `report.md`) persist under `.gospel/reviews/<sanitized-run-id>/` (gitignored).

## Consequences

- Developers can invoke `@code-review <target>` from any workspace chat or bind `code-review` as the session agent, with live phase and per-specialist activity cards in the UI.
- Lead planning/synthesis and parallel specialist subagents can route to different models via `model` and `worker_model`.
- Existing `run_review`, `run_multi_review`, `run_security_review`, and `AntiPatternStore` remain intact and compatible.
- Automated orchestrated review requires a non-ACP provider for lead and specialist roles, matching `run_review` and `run_sweep`.
