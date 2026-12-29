---
name: retro
description: Review a development session and propose evidence-backed improvements to the agent environment.
disable-model-invocation: true
---

Run only on explicit request. Use the current conversation or the session
record the user supplies. If the record is incomplete, state the limits.
Keep this retrospective read-only, including issues, hooks and configuration.

1. Identify successes worth preserving, mistakes, review corrections, repeated
   work and missing evidence. Cite an observed incident for each. Redact private
   data. Distinguish agent mistakes from defects the agent was asked to fix.
2. Compare the relevant checkout with the intended revision. Inspect existing
   checks, docs and their actual wiring. Prefer reconnecting a missed safeguard
   or removing stale instructions over creating another rule.
3. Rank proposals by user impact and recurrence. For each give the incident,
   environmental cause, smallest intervention and location, cost or risk,
   and a concrete way to verify improvement. Use a failing check for mechanical
   errors, reviewer standards for judgment, and a conditional pointer for
   hard-to-find information. Do not fill categories without evidence.
4. Recommend a first change or explain why none is warranted. Stop at proposals;
   implementation requires a separate user decision.
