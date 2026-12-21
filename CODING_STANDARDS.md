# Independent review

Start with the requested user outcome and the diff against the intended base.
Trace the relevant callers and durable effects. Report a concrete scenario,
location, consequence and missing evidence for each blocker. Separate judgment
calls from violations. Leave formatting and tool diagnostics to the gates.

| When reviewing… | Ask… | Regression to challenge |
|---|---|---|
| Async completion | Does the result still own the session, run, request or revision it changes? | Submit A, edit or switch to B, then resolve or reject A. B must survive. |
| Multi-step actions | What committed at each failure point? Does retry finish the entire action exactly where needed? | Reusing an MCP ID avoids duplication but does not itself approve and connect the server. Check ordinary success too. |
| Shared persistence | What protects the full read–modify–publish interval, and across which writers? | Two successful atomic renames can still lose one append. Verify both records after joining the writers. |
| Linked artifacts | How does the consumer establish that metadata belongs to the displayed revision? | Restage a skill with different content. An old report must not supply its score. |
| Recovery | Can the implementation distinguish missing from unreadable state? | Corrupt a fixture. A failed read must not silently replace existing bytes with an empty history. |

Calibrate the verdict to evidence. Mocked delivery shows behavior under that
schedule, not native reachability. A single-process lock says nothing about
other processes. Stress trials measure observations, not guarantees. Check ADRs
before treating a deliberate best-effort policy as a durability guarantee.

Reviewers: at campaign close, compare escaped defects and findings with these
cases. Retire guidance when a deterministic check covers the decision.
