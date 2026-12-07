import { describe, expect, it } from "vitest";
import { toolActivitiesToActionCards, toolActivitiesToTimelineSteps } from "./toolActivityCards";
import type { ActionCardSection, ToolCallActivity } from "./types";

type RowsSection = Extract<ActionCardSection, { type: "rows" }>;

const isRowsSection = (section: ActionCardSection): section is RowsSection =>
  section.type === "rows";

describe("toolActivitiesToActionCards review tools", () => {
  it("marks calling and completed tool activity cards collapsed by default", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "tool-calling",
        name: "read_file",
        arguments: { path: "src/lib.rs" },
        status: "calling",
      },
      {
        id: "tool-completed",
        name: "read_file",
        arguments: { path: "src/main.rs" },
        result: JSON.stringify({ path: "src/main.rs", content: "fn main() {}" }),
        status: "completed",
      },
    ]);

    expect(cards.map((card) => card.expanded)).toEqual([false, false]);
    expect(cards.map((card) => card.status)).toEqual(["calling", "completed"]);
  });

  it("formats source_edit as an edit card with redacted raw arguments", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "tool-edit",
        name: "source_edit",
        arguments: {
          path: "src/lib.rs",
          old_text: "raw old snippet",
          new_text: "raw new snippet",
        },
        result: JSON.stringify({
          success: true,
          message: "Edited src/lib.rs with one exact replacement.",
          reason: null,
          path: "src/lib.rs",
          changed: true,
          replacements: 1,
          start_line: 10,
          end_line: 11,
          size_bytes: 1234,
          diff_preview: "@@ src/lib.rs:10 @@\n-old\n+new",
          truncated: false,
        }),
        status: "completed",
      },
    ]);

    expect(cards[0]?.summary).toBe("Edit file");
    expect(cards[0]?.type).toBe("diff");
    expect(cards[0]?.rawPayload).toContain("[REDACTED]");
    expect(cards[0]?.rawPayload).not.toContain("raw old snippet");
    expect(cards[0]?.rawPayload).not.toContain("raw new snippet");
    const diff = cards[0]?.sections?.find(
      (section) => section.type === "text" && section.title === "Diff"
    );
    expect(diff).toMatchObject({
      content: "@@ src/lib.rs:10 @@\n-old\n+new",
    });
  });

  it("formats run_review with indexed findings, focus, and SNR fields", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "tool-1",
        name: "run_review",
        arguments: { mode: "local", focus: "Security" },
        result: JSON.stringify({
          success: true,
          message: "Found 2 potential issues.",
          review: {
            run_id: "run-1",
            focus: "Security",
            comments: [
              {
                comment_id: "rc_1",
                file: "src/main.rs",
                line_start: 10,
                line_end: 10,
                severity: "High",
                category: "injection",
                focus: "Security",
                focus_subcategory: null,
                cwe_id: "CWE-78",
                cwe_name: "OS Command Injection",
                title: "Unsanitized command",
                description: "User input reaches a command.",
                rationale: "Commands need structured arguments.",
                evidence: "Command::new(input)",
                suggestion: "Use fixed command args.",
                verification_plan: "Add a payload test.",
                signal_tier: "tier_1",
              },
            ],
            summary: "Found 2 potential issues.",
            validated: true,
            warnings: [],
            files_scanned: 1,
            mode: { type: "local" },
            suppressed_count: 1,
            snr_percent: 50,
            user_visible: true,
          },
          findings: [
            {
              index: 1,
              comment_id: "rc_1",
              file: "src/main.rs",
              line_start: 10,
              severity: "High",
              category: "injection",
              focus: "Security",
              focus_subcategory: null,
              title: "Unsanitized command",
              signal_tier: "tier_1",
            },
          ],
        }),
        status: "completed",
      },
    ]);

    expect(cards[0]?.summary).toBe("Code review");
    const reviewFields = cards[0]?.sections?.find(
      (section) => section.type === "fields" && section.title === "Review"
    );
    expect(reviewFields).toMatchObject({
      fields: expect.arrayContaining([
        { label: "Focus", value: "Security" },
        { label: "Run", value: "run-1" },
        { label: "Suppressed", value: "1" },
        { label: "SNR", value: "50%" },
      ]),
    });
    const findings = cards[0]?.sections?.find(
      (section) => section.type === "rows" && section.title === "Findings"
    );
    expect(findings).toMatchObject({
      rows: [
        expect.objectContaining({
          primary: "[1] Unsanitized command",
          meta: "rc_1",
        }),
      ],
    });
  });

  it("formats record_review_outcome arguments and result", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "tool-2",
        name: "record_review_outcome",
        arguments: { run_id: "run-1", comment_id: "rc_1", outcome: "rejected" },
        result: JSON.stringify({
          success: true,
          message: "Recorded outcome.",
          run_id: "run-1",
          comment_id: "rc_1",
          outcome: "rejected",
        }),
        status: "completed",
      },
    ]);

    expect(cards[0]?.summary).toBe("Record review outcome");
    expect(cards[0]?.detail).toBe("rejected, rc_1");
  });

  it("formats the deprecated run_security_review alias with the review renderer", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "tool-alias",
        name: "run_security_review",
        arguments: { mode: "local" },
        result: JSON.stringify({
          success: true,
          message: "No security findings detected.",
          review: {
            run_id: "run-alias",
            focus: "Security",
            comments: [],
            summary: "No security findings detected.",
            validated: true,
            warnings: [],
            files_scanned: 1,
            mode: { type: "local" },
            suppressed_count: 0,
            snr_percent: 100,
            user_visible: true,
          },
          findings: [],
        }),
        status: "completed",
      },
    ]);

    expect(cards[0]?.summary).toBe("Security review");
    expect(cards[0]?.detail).toBe("Security, local, run-alias");
  });

  it("keeps Security focus on pending run_security_review alias cards", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "tool-alias-pending",
        name: "run_security_review",
        arguments: { mode: "local" },
        status: "calling",
      },
    ]);

    expect(cards[0]?.summary).toBe("Security review");
    expect(cards[0]?.detail).toBe("Security, local");
    const reviewFields = cards[0]?.sections?.find(
      (section) => section.type === "fields" && section.title === "Review"
    );
    expect(reviewFields).toMatchObject({
      fields: expect.arrayContaining([{ label: "Focus", value: "Security" }]),
    });
  });

  it("groups consecutive identical tool + target calls into one timeline step", () => {
    const steps = toolActivitiesToTimelineSteps([
      {
        id: "read-1",
        name: "read_file",
        arguments: { path: "src/main.rs", start_line: 1, end_line: 40 },
        result: JSON.stringify({ path: "src/main.rs", content: "a" }),
        status: "completed",
      },
      {
        id: "read-2",
        name: "read_file",
        arguments: { path: "src/main.rs", start_line: 41, end_line: 80 },
        result: JSON.stringify({ path: "src/main.rs", content: "b" }),
        status: "completed",
      },
      {
        id: "read-3",
        name: "read_file",
        arguments: { path: "src/lib.rs" },
        result: JSON.stringify({ path: "src/lib.rs", content: "c" }),
        status: "completed",
      },
    ]);

    expect(steps).toHaveLength(2);
    expect(steps[0]?.groupCount).toBe(2);
    expect(steps[0]?.id).toBe("read-1");
    expect(steps[0]?.target).toBe("src/main.rs");
    expect(steps[0]?.detail).toBe("src/main.rs, from 1, to 40");
    expect(steps[0]?.passes?.map((pass) => pass.id)).toEqual(["read-1", "read-2"]);
    expect(steps[1]?.groupCount).toBeUndefined();
    expect(steps[1]?.target).toBe("src/lib.rs");
  });

  it("does not group identical tools split by a different target", () => {
    const steps = toolActivitiesToTimelineSteps([
      {
        id: "read-a",
        name: "read_file",
        arguments: { path: "src/a.rs" },
        result: JSON.stringify({ path: "src/a.rs", content: "a" }),
        status: "completed",
      },
      {
        id: "read-b",
        name: "read_file",
        arguments: { path: "src/b.rs" },
        result: JSON.stringify({ path: "src/b.rs", content: "b" }),
        status: "completed",
      },
    ]);

    expect(steps).toHaveLength(2);
    expect(steps.every((step) => step.groupCount === undefined)).toBe(true);
  });

  it("marks a grouped step as calling when any merged pass is still running", () => {
    const steps = toolActivitiesToTimelineSteps([
      {
        id: "read-1",
        name: "read_file",
        arguments: { path: "src/main.rs" },
        result: JSON.stringify({ path: "src/main.rs", content: "a" }),
        status: "completed",
      },
      {
        id: "read-2",
        name: "read_file",
        arguments: { path: "src/main.rs" },
        status: "calling",
      },
    ]);

    expect(steps).toHaveLength(1);
    expect(steps[0]?.status).toBe("calling");
  });

  it("keeps a grouped step's id stable as new passes are appended", () => {
    const activities: ToolCallActivity[] = [
      {
        id: "read-1",
        name: "read_file",
        arguments: { path: "src/main.rs" },
        result: JSON.stringify({ path: "src/main.rs", content: "a" }),
        status: "completed",
      },
      {
        id: "read-2",
        name: "read_file",
        arguments: { path: "src/main.rs" },
        status: "calling",
      },
    ];
    const initial = toolActivitiesToTimelineSteps(activities);
    const extended = toolActivitiesToTimelineSteps([
      ...activities,
      {
        id: "read-3",
        name: "read_file",
        arguments: { path: "src/main.rs" },
        status: "calling",
      },
    ]);

    expect(initial).toHaveLength(1);
    expect(extended).toHaveLength(1);
    expect(extended[0]?.id).toBe(initial[0]?.id);
    expect(extended[0]?.id).toBe("read-1");
    expect(extended[0]?.groupCount).toBe(3);
  });

  it("formats delegate_exploration with parsed structured sections", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "tool-3",
        name: "delegate_exploration",
        arguments: {
          task: "Investigate startup flow",
          context: "Focus on auth boundary.",
        },
        result: JSON.stringify({
          success: true,
          message: "Exploration complete.",
          reason: null,
          truncated: false,
          report: "Report body",
          summary: "Found one risky bootstrap path.",
          key_files: ["src/main.rs", "src/auth.rs"],
          findings: ["Potential unauthenticated route", "Cookie not rotated"],
          constraints: ["No blocking for now."],
          suggested_next_reads: ["Run security review", "Verify token claims"],
          tools_used: ["read_file", "search_code", "list_directory"],
        }),
        status: "completed",
      },
    ]);

    expect(cards[0]?.summary).toBe("Delegate exploration");
    expect(cards[0]?.detail).toBe("Found one risky bootstrap path., Investigate startup flow");

    const keyFilesSection = cards[0]?.sections?.find(
      (section): section is RowsSection => isRowsSection(section) && section.title === "Key files"
    );
    expect(keyFilesSection?.rows?.map((row) => row.primary)).toEqual([
      "src/main.rs",
      "src/auth.rs",
    ]);

    const findingsSection = cards[0]?.sections?.find(
      (section): section is RowsSection => isRowsSection(section) && section.title === "Findings"
    );
    expect(findingsSection?.rows?.map((row) => row.primary)).toEqual([
      "Potential unauthenticated route",
      "Cookie not rotated",
    ]);

    const nextReadsSection = cards[0]?.sections?.find(
      (section): section is RowsSection =>
        isRowsSection(section) && section.title === "Suggested next reads"
    );
    expect(nextReadsSection?.rows?.map((row) => row.primary)).toEqual([
      "Run security review",
      "Verify token claims",
    ]);

    const toolSection = cards[0]?.sections?.find(
      (section): section is RowsSection => isRowsSection(section) && section.title === "Tools used"
    );
    expect(toolSection?.rows?.map((row) => row.primary)).toEqual([
      "read_file",
      "search_code",
      "list_directory",
    ]);
  });

  it("formats run_shell_command with the command line and captured output", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "cmd-1",
        name: "run_shell_command",
        arguments: { program: "bun", args: ["run", "test"] },
        result: JSON.stringify({
          success: true,
          exit_code: 0,
          stdout: "42 tests passed",
          stderr: "",
          truncated: false,
          needs_approval: null,
          reason: null,
          message: "Command `bun run test` completed with exit code 0",
        }),
        status: "completed",
      },
    ]);

    expect(cards[0]?.summary).toBe("Run command");
    expect(cards[0]?.type).toBe("terminal");
    expect(cards[0]?.target).toBe("bun run test");
    expect(cards[0]?.detail).toBe("bun run test");
    const output = cards[0]?.sections?.find(
      (section) => section.type === "text" && section.title === "Output"
    );
    expect(output).toMatchObject({ content: "42 tests passed", monospace: true });
    const exitField = cards[0]?.sections?.find(
      (section) => section.type === "fields" && section.title === "Result"
    );
    expect(exitField).toMatchObject({
      fields: expect.arrayContaining([{ label: "Exit", value: "0" }]),
    });
  });

  it.each([
    ["run_shell_command", { program: "missing-program", args: [] }],
    ["run_git_command", { args: ["status"] }],
    ["run_github_cli_command", { args: ["auth", "status"] }],
    ["run_skill_script", { skill: "diagnose", script: "run.sh" }],
  ])("shows plain-text execution errors for %s", (name, args) => {
    const result = "Command execution failed: No such file or directory (os error 2)";
    const [card] = toolActivitiesToActionCards([
      { id: "spawn-error", name, arguments: args, result, status: "completed" },
    ]);

    expect(card.sections).toContainEqual({
      type: "text",
      title: "Result",
      content: result,
      monospace: true,
    });
  });

  it.each([
    ["run_shell_command", { program: "git" }, "git"],
    ["run_git_command", {}, "git"],
    ["run_github_cli_command", {}, "gh"],
  ])("preserves argument boundaries when grouping %s", (name, program, prefix) => {
    const steps = toolActivitiesToTimelineSteps(
      [
        ["log", "--format=%h %s"],
        ["log", "--format=%h", "%s"],
        ["log", "--format=%h", "%s"],
        ["log", "--format=%h", "%s", ""],
      ].map((args, index) => ({
        id: `command-${index}`,
        name,
        arguments: { ...program, args },
        status: "completed" as const,
      }))
    );

    expect(steps.map((step) => step.target)).toEqual([
      `${prefix} log '--format=%h %s'`,
      `${prefix} log --format=%h %s`,
      `${prefix} log --format=%h %s ''`,
    ]);
    expect(steps[1].groupCount).toBe(2);
  });

  it("preserves cancellation when identical tool calls are grouped", () => {
    const [step] = toolActivitiesToTimelineSteps([
      { id: "done", name: "read_file", arguments: { path: "file.txt" }, status: "completed" },
      { id: "cancelled", name: "read_file", arguments: { path: "file.txt" }, status: "cancelled" },
    ]);

    expect(step.groupCount).toBe(2);
    expect(step.status).toBe("cancelled");
  });

  it.each([
    {
      name: "run_shell_command",
      args: { program: "rm", args: ["-rf", "dist"] },
      expectedSummary: "Run command",
      expectedTarget: "rm -rf dist",
      result: {
        success: false,
        exit_code: -1,
        reason: "approval_denied",
        message: "Approval denied for `rm -rf dist`.",
      },
      message: "Approval denied for `rm -rf dist`.",
    },
    {
      name: "run_skill_script",
      args: { skill: "demo", script: "run.sh" },
      expectedSummary: "Skill script",
      expectedTarget: "demo/run.sh",
      result: { success: false, reason: "approval_denied", error: "Execution denied by user" },
      message: "Execution denied by user",
    },
    {
      name: "read_file",
      args: { path: "/etc/hosts" },
      expectedSummary: "Read file",
      expectedTarget: "/etc/hosts",
      result: {
        success: false,
        path: "/etc/hosts",
        reason: "approval_denied",
        message: "External file access was denied or timed out.",
      },
      message: "External file access was denied or timed out.",
    },
    {
      name: "mcp_github__create_issue_0123456789abcdef",
      args: { title: "Bug" },
      expectedSummary: "MCP tool",
      expectedTarget: "mcp://srv-github/create.issue",
      result: {
        success: false,
        reason: "approval_denied",
        rule: "mcp://srv-github/create.issue",
        message: "The MCP tool call was denied.",
      },
      message: "The MCP tool call was denied.",
    },
  ])("marks $name as denied and keeps the target and denial details", ({
    name,
    args,
    expectedSummary,
    expectedTarget,
    result,
    message,
  }) => {
    const [card] = toolActivitiesToActionCards([
      {
        id: "denied",
        name,
        arguments: args,
        result: JSON.stringify(result),
        status: "completed",
      },
    ]);

    expect(card.status).toBe("denied");
    expect(card.summary).toBe(expectedSummary);
    expect(card.target).toBe(expectedTarget);
    expect(JSON.stringify(card.sections)).toContain("approval_denied");
    expect(JSON.stringify(card.sections)).toContain(message);
  });

  it("does not label a guessed MCP target as an approval rule", () => {
    const [card] = toolActivitiesToActionCards([
      {
        id: "mcp-ok",
        name: "mcp_linear__update_issue_fedcba9876543210",
        result: JSON.stringify({ ok: true }),
        status: "completed",
      },
    ]);
    expect(card.sections).toContainEqual({
      type: "fields",
      title: "MCP tool",
      fields: [{ label: "Target", value: "linear/update_issue" }],
    });
    expect(JSON.stringify(card.sections)).not.toContain('"label":"Rule"');
  });

  it("derives a display target from hashed MCP tool names and preserves denial when grouped", () => {
    const [step] = toolActivitiesToTimelineSteps([
      {
        id: "mcp-ok",
        name: "mcp_linear__update_issue_fedcba9876543210",
        arguments: { id: "LIN-1" },
        result: JSON.stringify({ ok: true }),
        status: "completed",
      },
      {
        id: "mcp-denied",
        name: "mcp_linear__update_issue_fedcba9876543210",
        arguments: { id: "LIN-2" },
        result: JSON.stringify({
          success: false,
          reason: "approval_denied",
          rule: "mcp://server-uuid/update.issue",
          message: "The MCP tool call was denied.",
        }),
        status: "completed",
      },
    ]);

    expect(step.summary).toBe("MCP tool");
    expect(step.target).toBe("linear/update_issue");
    expect(step.groupCount).toBe(2);
    expect(step.status).toBe("denied");
  });

  it("quotes program paths and arguments containing quotes or backslashes", () => {
    const [card] = toolActivitiesToActionCards([
      {
        id: "quoted-command",
        name: "run_shell_command",
        arguments: {
          program: "/my tools/runner",
          args: ["it's", '"quoted"', "path\\name"],
        },
        status: "calling",
      },
    ]);

    expect(card.target).toBe("'/my tools/runner' 'it'\\''s' '\"quoted\"' 'path\\name'");
    expect(card.detail).toBe(card.target);
    expect(card.sections).toContainEqual({
      type: "text",
      title: "Command",
      content: card.target,
      monospace: true,
    });
  });

  it("formats run_git_command failures with stderr, exit code, and reason", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "cmd-2",
        name: "run_git_command",
        arguments: { args: ["push", "--force"] },
        result: JSON.stringify({
          success: false,
          exit_code: -1,
          stdout: "",
          stderr: "",
          truncated: false,
          needs_approval: false,
          reason: "destructive command blocked",
          message: "Blocked: destructive command blocked",
        }),
        status: "completed",
      },
    ]);

    expect(cards[0]?.summary).toBe("Git");
    expect(cards[0]?.target).toBe("git push --force");
    const failure = cards[0]?.sections?.find(
      (section) => section.type === "fields" && section.title === "Failure"
    );
    expect(failure).toMatchObject({
      fields: [{ label: "Reason", value: "destructive command blocked" }],
    });
  });

  it("shows run_git_command stderr when a command fails at runtime", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "cmd-3",
        name: "run_git_command",
        arguments: { args: ["rebase", "main"] },
        result: JSON.stringify({
          success: false,
          exit_code: 1,
          stdout: "",
          stderr: "error: could not apply abc123",
          truncated: false,
          needs_approval: null,
          reason: "non_zero_exit",
          message:
            "Command `git rebase main` failed with exit code 1: error: could not apply abc123",
        }),
        status: "completed",
      },
    ]);

    const stderrSection = cards[0]?.sections?.find(
      (section) => section.type === "text" && section.title === "Stderr"
    );
    expect(stderrSection).toMatchObject({ content: "error: could not apply abc123" });
  });

  it("shows (no output) when a command succeeds silently", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "cmd-4",
        name: "run_shell_command",
        arguments: { program: "touch", args: ["file.txt"] },
        result: JSON.stringify({
          success: true,
          exit_code: 0,
          stdout: "",
          stderr: "",
          truncated: false,
          needs_approval: null,
          reason: null,
          message: "Command `touch file.txt` completed with exit code 0",
        }),
        status: "completed",
      },
    ]);

    const output = cards[0]?.sections?.find(
      (section) => section.type === "text" && section.title === "Output"
    );
    expect(output).toMatchObject({ content: "(no output)" });
  });

  it("formats run_skill_script with skill/script target and error output", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "cmd-5",
        name: "run_skill_script",
        arguments: { skill: "diagnose", script: "run.sh" },
        result: JSON.stringify({
          success: false,
          stdout: "",
          stderr: "",
          exit_code: -1,
          truncated: false,
          error: "Unknown skill 'diagnose'",
        }),
        status: "completed",
      },
    ]);

    expect(cards[0]?.summary).toBe("Skill script");
    expect(cards[0]?.type).toBe("terminal");
    expect(cards[0]?.target).toBe("diagnose/run.sh");
    const errorSection = cards[0]?.sections?.find(
      (section) => section.type === "text" && section.title === "Error"
    );
    expect(errorSection).toMatchObject({ content: "Unknown skill 'diagnose'" });
  });

  it("formats orchestrated code-review phase and specialist cards", () => {
    const cards = toolActivitiesToActionCards([
      {
        id: "del-1",
        name: "delegate_agent",
        arguments: { agent: "code-review", task: "review PR #342" },
        result: "# Orchestrated Code Review Report\n\nVerdict: Request changes",
        status: "completed",
      },
      {
        id: "scope-1",
        name: "code_review_scope",
        arguments: { task: "review PR #342" },
        result: JSON.stringify({
          target: "Pull Request #342",
          files: 2,
          lines: 48,
          file_list: ["src-tauri/src/auth.rs", "src/components/Login.tsx"],
          warnings: [],
        }),
        status: "completed",
      },
      {
        id: "plan-1",
        name: "code_review_plan",
        arguments: { target: "Pull Request #342", files: 2, lead_model: "openai/gpt-5" },
        result: JSON.stringify({
          summary: "Check auth token handling and login UI",
          fallback: false,
          specialists: [
            {
              specialist: "security",
              label: "Security",
              files: 1,
              rationale: "Token parsing changed",
            },
            {
              specialist: "correctness",
              label: "Correctness & Bugs",
              files: 2,
              rationale: "Verify state transitions",
            },
          ],
        }),
        status: "completed",
      },
      {
        id: "spec-1",
        name: "code_review_specialist",
        arguments: {
          specialist: "security",
          label: "Security",
          model: "openai/gpt-4o-mini",
          files: ["src-tauri/src/auth.rs"],
          rationale: "Token parsing changed",
        },
        result: JSON.stringify({
          specialist: "security",
          label: "Security",
          findings: 1,
          dropped_rejected: 0,
          summary: "Found missing signature verification",
          error: null,
        }),
        status: "completed",
      },
      {
        id: "synth-1",
        name: "code_review_synthesize",
        arguments: { specialists: 2, raw_findings: 2, lead_model: "openai/gpt-5" },
        result: JSON.stringify({
          verdict: "request_changes",
          verdict_label: "Request changes",
          findings: 1,
          raw_findings: 2,
          dropped: 1,
          specialists_run: 2,
          specialists_failed: 0,
          summary: "One confirmed high-severity auth issue.",
          report_path: ".gospel/reviews/run-1/report.md",
        }),
        status: "completed",
      },
    ]);

    expect(cards[0]?.summary).toBe("Delegate agent");
    expect(cards[0]?.target).toBe("@code-review");

    expect(cards[1]?.summary).toBe("Review scope");
    expect(cards[1]?.target).toBe("Pull Request #342");
    expect(cards[1]?.detail).toBe("Pull Request #342, 2 files");

    expect(cards[2]?.summary).toBe("Review plan");
    expect(cards[2]?.detail).toContain("2 specialists");

    expect(cards[3]?.summary).toBe("Specialist review");
    expect(cards[3]?.target).toBe("Security");
    expect(cards[3]?.detail).toBe("Security, 1 findings");

    expect(cards[4]?.summary).toBe("Review synthesis");
    expect(cards[4]?.target).toBe("Request changes");
    expect(cards[4]?.detail).toBe("Request changes, 1 findings");
  });
});
