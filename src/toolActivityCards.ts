import { formatCount, pluralizeCount } from "./lib/format";
import type {
  ActionCard,
  ActionCardField,
  ActionCardRow,
  ActionCardSection,
  ActionCardType,
  ReviewComment,
  ReviewResult,
  SubagentActivity,
  SubagentCardView,
  ToolCallActivity,
} from "./types";

const TOOL_LABELS: Record<string, string> = {
  read_file: "Read file",
  search_code: "Search code",
  find_files: "Find files",
  list_directory: "List directory",
  delegate_agent: "Delegate agent",
  delegate_exploration: "Delegate exploration",
  write_harness_file: "Update plan",
  run_review: "Code review",
  run_multi_review: "Multi-focus review",
  run_security_review: "Security review",
  record_review_outcome: "Record review outcome",
  code_review_scope: "Review scope",
  code_review_plan: "Review plan",
  code_review_specialist: "Specialist review",
  code_review_synthesize: "Review synthesis",
  source_edit: "Edit file",
  bash: "Run command",
  terminal: "Run command",
  run_shell_command: "Run command",
  run_git_command: "Git",
  run_github_cli_command: "GitHub CLI",
  run_skill_script: "Skill script",
  apply_patch: "Edit files",
  write_file: "Write file",
  edit_file: "Edit file",
  replace_in_file: "Edit file",
};

const MAX_PREVIEW_ROWS = 6;
const MAX_TEXT_PREVIEW_CHARS = 2400;

function startCase(value: string) {
  return value.replace(/_/g, " ").replace(/\b\w/g, (char) => char.toUpperCase());
}

function formatValue(value: unknown) {
  if (value == null) return undefined;
  if (typeof value === "string") return value;

  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
}

function parseJsonValue(value: unknown) {
  if (typeof value !== "string") return value;

  const trimmed = value.trim();
  if (!trimmed.startsWith("{") && !trimmed.startsWith("[")) return value;

  try {
    return JSON.parse(trimmed) as unknown;
  } catch {
    return value;
  }
}

function asRecord(value: unknown): Record<string, unknown> | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  return value as Record<string, unknown>;
}

function asArray(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

function displayValue(value: unknown) {
  if (value == null || value === "") return undefined;
  if (typeof value === "boolean") return value ? "Yes" : "No";
  if (typeof value === "number") return value.toLocaleString();
  if (typeof value === "string") return value;
  return formatValue(value);
}

function field(label: string, value: unknown): ActionCardField | undefined {
  const display = displayValue(value);
  return display ? { label, value: display } : undefined;
}

function compactList(values: Array<unknown | undefined>) {
  return values
    .map(displayValue)
    .filter((value): value is string => Boolean(value))
    .join(", ");
}

function truncateText(value: string, limit = MAX_TEXT_PREVIEW_CHARS) {
  if (value.length <= limit) return value;
  return `${value.slice(0, limit).trimEnd()}\n[truncated for display]`;
}

function byteSize(value: unknown) {
  if (typeof value !== "number") return undefined;
  if (value < 1024) return `${value.toLocaleString()} B`;
  if (value < 1024 * 1024) return `${(value / 1024).toFixed(1)} KiB`;
  return `${(value / (1024 * 1024)).toFixed(1)} MiB`;
}

function rowsSection(title: string, rows: ActionCardRow[], emptyText?: string): ActionCardSection {
  return { type: "rows", title, rows: rows.slice(0, MAX_PREVIEW_ROWS), emptyText };
}

function fieldsSection(title: string, fields: Array<ActionCardField | undefined>) {
  return {
    type: "fields" as const,
    title,
    fields: fields.filter((item): item is ActionCardField => Boolean(item)),
  };
}

function isRenderableSection(section: ActionCardSection | undefined): section is ActionCardSection {
  if (!section) return false;
  return section.type !== "fields" || section.fields.length > 0;
}

function textSection(
  title: string,
  content: unknown,
  monospace = false
): ActionCardSection | undefined {
  const display = displayValue(content);
  return display ? { type: "text", title, content: truncateText(display), monospace } : undefined;
}

function rawPayload(activity: ToolCallActivity) {
  const sections: string[] = [];
  const argumentsText = formatValue(redactedArgumentsForDisplay(activity));
  const resultText = formatValue(activity.result);

  if (argumentsText) sections.push(`Arguments\n${argumentsText}`);
  if (resultText) sections.push(`Result\n${resultText}`);

  return sections.length > 0 ? sections.join("\n\n") : undefined;
}

function redactedArgumentsForDisplay(activity: ToolCallActivity) {
  if (activity.name !== "source_edit") return activity.arguments;
  const args = asRecord(parseJsonValue(activity.arguments));
  if (!args) return activity.arguments;
  return {
    ...args,
    old_text: args.old_text == null ? args.old_text : "[REDACTED]",
    new_text: args.new_text == null ? args.new_text : "[REDACTED]",
  };
}

function parsedArguments(activity: ToolCallActivity) {
  return asRecord(parseJsonValue(activity.arguments));
}

function parsedResult(activity: ToolCallActivity) {
  return parseJsonValue(activity.result);
}

function parseMcpToolName(name: string): { server: string; tool: string } | null {
  const match = /^mcp_([a-z0-9_-]+)__(.+)$/i.exec(name);
  if (!match) return null;
  const [, server, rawTool] = match;
  const tool = rawTool.replace(/_[0-9a-f]{16}$/i, "");
  return tool ? { server, tool } : null;
}

function mcpToolTarget(
  activity: ToolCallActivity,
  result = resultRecord(activity)
): string | undefined {
  const explicitRule = displayValue(result?.rule);
  if (explicitRule) return explicitRule;
  const parsed = parseMcpToolName(activity.name);
  return parsed ? `${parsed.server}/${parsed.tool}` : undefined;
}

function toolTarget(activity: ToolCallActivity): string | undefined {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const candidate =
    args?.path ??
    args?.pattern ??
    args?.glob ??
    args?.identifier ??
    result?.path ??
    mcpToolTarget(activity, result);
  return displayValue(candidate);
}

function resultRecord(activity: ToolCallActivity) {
  return asRecord(parsedResult(activity));
}

function isApprovalDenied(activity: ToolCallActivity): boolean {
  return resultRecord(activity)?.reason === "approval_denied";
}

function waitingSection(activity: ToolCallActivity): ActionCardSection[] {
  if (activity.status !== "calling") return [];
  return [{ type: "text", title: "Result", content: "Waiting for tool result..." }];
}

function failureSection(result: Record<string, unknown> | undefined) {
  if (result?.success !== false) return [];

  return [
    fieldsSection("Failure", [field("Reason", result.reason)]),
    textSection("Message", result.message ?? result.error) ?? {
      type: "text" as const,
      title: "Message",
      content: "Tool returned an unsuccessful result.",
    },
  ];
}

function readFileCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const path = result?.path ?? args?.path;
  const startLine = result?.start_line ?? args?.start_line;
  const endLine = result?.end_line ?? args?.end_line;
  const range = compactList([
    startLine ? `from ${startLine}` : undefined,
    endLine ? `to ${endLine}` : undefined,
  ]);
  const sections = [
    fieldsSection("Read", [
      field("Path", path),
      field("Lines", range || undefined),
      field("Total", result?.total_lines),
    ]),
    ...failureSection(result),
    textSection("Content", result?.content, true),
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    detail: compactList([path, range]),
    sections,
  };
}

function searchCodeCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const matches = asArray(result?.matches);
  const rows = matches.map((match) => {
    const item = asRecord(match) ?? {};
    return {
      primary: displayValue(item.path) ?? "Unknown path",
      secondary: displayValue(item.text),
      meta: item.line ? `line ${item.line}` : undefined,
    };
  });
  const sections = [
    fieldsSection("Search", [
      field("Pattern", args?.pattern),
      field("Path", args?.path ?? "workspace"),
      field("Include", args?.include_glob),
      result ? field("Matches", matches.length) : undefined,
    ]),
    ...failureSection(result),
    result ? rowsSection("Matches", rows, "No matches returned.") : undefined,
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    detail: compactList([args?.pattern, args?.path, args?.include_glob]),
    sections,
  };
}

function findFilesCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const files = asArray(result?.files).map(displayValue).filter(Boolean) as string[];
  const sections = [
    fieldsSection("Find", [
      field("Glob", args?.glob),
      field("Path", args?.path ?? "workspace"),
      result ? field("Files", files.length) : undefined,
    ]),
    ...failureSection(result),
    result
      ? rowsSection(
          "Files",
          files.map((filePath) => ({ primary: filePath })),
          "No files returned."
        )
      : undefined,
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    detail: compactList([args?.glob, args?.path]),
    sections,
  };
}

function listDirectoryCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const entries = asArray(result?.entries);
  const rows = entries.map((entry) => {
    const item = asRecord(entry) ?? {};
    return {
      primary: displayValue(item.path) ?? displayValue(item.name) ?? "Unknown entry",
      secondary: compactList([item.kind, byteSize(item.size_bytes)]),
      meta: displayValue(item.kind),
    };
  });
  const sections = [
    fieldsSection("Directory", [
      field("Path", args?.path ?? "workspace"),
      field("Depth", args?.depth),
      result ? field("Entries", entries.length) : undefined,
    ]),
    ...failureSection(result),
    result ? rowsSection("Entries", rows, "No entries returned.") : undefined,
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    detail: compactList([
      args?.path ?? "workspace",
      args?.depth ? `depth ${args.depth}` : undefined,
    ]),
    sections,
  };
}

function delegateExplorationCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const toolsUsed = asArray(result?.tools_used).map(displayValue).filter(Boolean) as string[];
  const keyFiles = asArray(result?.key_files).map(displayValue).filter(Boolean) as string[];
  const findings = asArray(result?.findings).map(displayValue).filter(Boolean) as string[];
  const constraints = asArray(result?.constraints).map(displayValue).filter(Boolean) as string[];
  const nextReads = asArray(result?.suggested_next_reads)
    .map(displayValue)
    .filter(Boolean) as string[];

  const sections = [
    fieldsSection("Investigation", [
      result ? field("Success", result.success) : undefined,
      result ? field("Summary lines", result.summary ? 1 : 0) : undefined,
      result ? field("Key files", keyFiles.length || undefined) : undefined,
      result ? field("Findings", findings.length || undefined) : undefined,
      result ? field("Constraints", constraints.length || undefined) : undefined,
      result ? field("Next reads", nextReads.length || undefined) : undefined,
      result ? field("Tools", toolsUsed.length || undefined) : undefined,
      result ? field("Truncated", result.truncated) : undefined,
      result ? field("Reason", result.reason) : undefined,
    ]),
    textSection("Task", args?.task),
    textSection("Summary", result?.summary),
    textSection("Message", result?.message),
    textSection("Report", result?.report, true),
    result
      ? rowsSection(
          "Key files",
          keyFiles.map((file) => ({ primary: file })),
          "No key files returned."
        )
      : undefined,
    result
      ? rowsSection(
          "Findings",
          findings.map((finding) => ({ primary: finding })),
          "No findings returned."
        )
      : undefined,
    result
      ? rowsSection(
          "Constraints",
          constraints.map((constraint) => ({ primary: constraint })),
          "No constraints returned."
        )
      : undefined,
    result
      ? rowsSection(
          "Suggested next reads",
          nextReads.map((item) => ({ primary: item })),
          "No recommended next reads."
        )
      : undefined,
    result
      ? rowsSection(
          "Tools used",
          toolsUsed.map((tool) => ({ primary: tool })),
          "No tools reported."
        )
      : undefined,
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    detail: compactList([result?.summary, args?.task]),
    sections,
  };
}

function writeHarnessFileCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const path = result?.path ?? args?.path;
  const sections = [
    fieldsSection("Harness file", [
      field("Path", path),
      result ? field("Size", byteSize(result.size_bytes)) : undefined,
    ]),
    ...failureSection(result),
    textSection("Content", args?.content, true),
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    detail: displayValue(path),
    sections,
  };
}

function sourceEditCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const path = result?.path ?? args?.path;
  const startLine = result?.start_line;
  const endLine = result?.end_line;
  const range = compactList([
    startLine ? `from ${startLine}` : undefined,
    endLine ? `to ${endLine}` : undefined,
  ]);
  const sections = [
    fieldsSection("Edit", [
      field("Path", path),
      result ? field("Changed", result.changed) : undefined,
      result ? field("Replacements", result.replacements) : undefined,
      result ? field("Lines", range || undefined) : undefined,
    ]),
    ...failureSection(result),
    textSection("Diff", result?.diff_preview, true),
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    detail: compactList([path, range]),
    sections,
  };
}

function reviewModeLabel(mode: unknown) {
  const record = asRecord(mode);
  const type = displayValue(record?.type);
  if (type === "pull_request") {
    return record?.pr_number ? `PR #${record.pr_number}` : "PR";
  }
  if (type === "full_scan") return "Full scan";
  if (type === "local") return "Local";
  return displayValue(mode);
}

function severityBadge(comment: Partial<ReviewComment>) {
  return compactList([comment.severity, comment.signal_tier, comment.category]);
}

function runReviewCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const review = asRecord(result?.review) as ReviewResult | undefined;
  const focus =
    review?.focus ??
    args?.focus ??
    (activity.name === "run_security_review" ? "Security" : undefined);
  const findings = asArray(result?.findings);
  const comments = review?.comments ?? [];
  const rows =
    findings.length > 0
      ? findings.map((finding, fallbackIndex) => {
          const item = asRecord(finding) ?? {};
          const index = displayValue(item.index) ?? String(fallbackIndex + 1);
          return {
            primary: `[${index}] ${displayValue(item.title) ?? "Untitled finding"}`,
            secondary: compactList([
              item.file,
              item.line_start ? `line ${item.line_start}` : undefined,
              severityBadge(item as Partial<ReviewComment>),
            ]),
            meta: displayValue(item.comment_id),
          };
        })
      : comments.map((comment, index) => ({
          primary: `[${index + 1}] ${comment.title}`,
          secondary: compactList([
            comment.file,
            `line ${comment.line_start}`,
            severityBadge(comment),
          ]),
          meta: comment.comment_id,
        }));

  const totalFindings = review
    ? review.comments.length + review.suppressed_count
    : rows.length || undefined;
  const sections = [
    fieldsSection("Review", [
      field("Focus", focus),
      field("Mode", reviewModeLabel(review?.mode) ?? args?.mode),
      field("Run", review?.run_id),
      field("Findings", totalFindings),
      field("Shown", review?.comments.length),
      field("Suppressed", review?.suppressed_count),
      field("SNR", review ? `${review.snr_percent}%` : undefined),
      field("Files", review?.files_scanned),
      field("Visible", review?.user_visible),
    ]),
    ...failureSection(result),
    textSection("Summary", result?.message ?? review?.summary),
    rowsSection("Findings", rows, "No findings returned."),
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    detail: compactList([focus, args?.mode, review?.run_id]),
    sections,
  };
}

function delegateAgentCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const agent = displayValue(args?.agent);
  const task = displayValue(args?.task);
  const target = agent ? `@${agent}` : undefined;
  const sections = [
    fieldsSection("Delegation", [field("Agent", target), field("Task", task)]),
    textSection("Report", activity.result),
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    target,
    detail: compactList([target, task]),
    sections,
  };
}

function codeReviewScopeCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const target = displayValue(result?.target) ?? displayValue(args?.task);
  const files = asArray(result?.file_list)
    .map(displayValue)
    .filter((value): value is string => Boolean(value));
  const warnings = asArray(result?.warnings)
    .map(displayValue)
    .filter((value): value is string => Boolean(value));
  const sections = [
    fieldsSection("Scope", [
      field("Target", result?.target),
      field("Files", result?.files),
      field("Lines", result?.lines),
    ]),
    ...failureSection(result),
    files.length > 0
      ? rowsSection(
          "Scoped files",
          files.map((file) => ({ primary: file })),
          "No files in scope."
        )
      : undefined,
    warnings.length > 0
      ? rowsSection(
          "Warnings",
          warnings.map((warning) => ({ primary: warning })),
          "No warnings."
        )
      : undefined,
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    target,
    detail: compactList([
      result?.target,
      result?.files !== undefined
        ? typeof result.files === "number"
          ? pluralizeCount(result.files, "file")
          : `${result.files} files`
        : undefined,
    ]),
    sections,
  };
}

function codeReviewPlanCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const specialists = asArray(result?.specialists).map((item) => {
    const record = asRecord(item) ?? {};
    const label = displayValue(record.label) ?? displayValue(record.specialist) ?? "Specialist";
    const fileCount = displayValue(record.files);
    return {
      primary: label,
      secondary: displayValue(record.rationale),
      meta: fileCount
        ? Number.isFinite(Number(fileCount))
          ? pluralizeCount(Number(fileCount), "file")
          : `${fileCount} files`
        : undefined,
    };
  });
  const target = displayValue(args?.target);
  const sections = [
    fieldsSection("Plan", [
      field("Target", args?.target),
      field("Lead model", args?.lead_model),
      field("Specialists", specialists.length || undefined),
      result?.fallback === true ? field("Mode", "Fallback panel") : undefined,
    ]),
    textSection("Summary", result?.summary),
    specialists.length > 0
      ? rowsSection("Assignments", specialists, "No specialists assigned.")
      : undefined,
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    target,
    detail: compactList([
      specialists.length > 0 ? pluralizeCount(specialists.length, "specialist") : undefined,
      result?.summary ?? args?.target,
    ]),
    sections,
  };
}

function codeReviewSpecialistCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const label =
    displayValue(result?.label) ??
    displayValue(args?.label) ??
    displayValue(result?.specialist) ??
    displayValue(args?.specialist);
  const files = asArray(args?.files)
    .map(displayValue)
    .filter((value): value is string => Boolean(value));
  const findingsCount = result?.findings;
  const sections = [
    fieldsSection("Specialist", [
      field("Angle", label),
      field("Model", args?.model),
      field("Files", files.length || undefined),
      field("Findings", findingsCount),
      result?.dropped_rejected ? field("Suppressed", result.dropped_rejected) : undefined,
    ]),
    textSection("Rationale", args?.rationale),
    textSection("Summary", result?.summary),
    textSection("Error", result?.error),
    files.length > 0
      ? rowsSection(
          "Assigned files",
          files.map((file) => ({ primary: file })),
          "No files assigned."
        )
      : undefined,
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    target: label,
    detail: compactList([
      label,
      result?.error
        ? "failed"
        : findingsCount !== undefined
          ? `${typeof findingsCount === "number" ? formatCount(findingsCount) : findingsCount} findings`
          : undefined,
    ]),
    sections,
  };
}

function codeReviewSynthesizeCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const verdict = displayValue(result?.verdict_label) ?? displayValue(result?.verdict);
  const sections = [
    fieldsSection("Synthesis", [
      field("Verdict", verdict),
      field("Lead model", args?.lead_model),
      field("Confirmed", result?.findings),
      field("Raw candidates", result?.raw_findings ?? args?.raw_findings),
      field("Deduplicated / dropped", result?.dropped),
      field("Specialists", result?.specialists_run ?? args?.specialists),
      result?.specialists_failed ? field("Failed", result.specialists_failed) : undefined,
      field("Report", result?.report_path),
    ]),
    textSection("Summary", result?.summary),
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    target: verdict,
    detail: compactList([
      verdict,
      result?.findings !== undefined
        ? `${typeof result.findings === "number" ? formatCount(result.findings) : result.findings} findings`
        : undefined,
    ]),
    sections,
  };
}

function recordReviewOutcomeCard(activity: ToolCallActivity): Partial<ActionCard> {
  const args = parsedArguments(activity);
  const result = resultRecord(activity);
  const sections = [
    fieldsSection("Outcome", [
      field("Run", result?.run_id ?? args?.run_id),
      field("Comment", result?.comment_id ?? args?.comment_id),
      field("Outcome", result?.outcome ?? args?.outcome),
      field("Success", result?.success),
      field("Reason", result?.reason),
    ]),
    textSection("Message", result?.message),
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    detail: compactList([args?.outcome, args?.comment_id]),
    sections,
  };
}

function quoteCommandArgument(value: string): string {
  return /^[\w@%+=:,./-]+$/.test(value) ? value : `'${value.replace(/'/g, "'\\''")}'`;
}

function commandLabel(activity: ToolCallActivity): string | undefined {
  const args = parsedArguments(activity);
  if (activity.name === "run_skill_script") {
    const label = [args?.skill, args?.script].map(displayValue).filter(Boolean).join("/");
    return label || undefined;
  }
  const program =
    activity.name === "run_git_command"
      ? "git"
      : activity.name === "run_github_cli_command"
        ? "gh"
        : displayValue(args?.program);
  const label = [program, ...asArray(args?.args)]
    .filter((value): value is string => typeof value === "string")
    .map(quoteCommandArgument)
    .join(" ");
  return label || undefined;
}

function commandCard(activity: ToolCallActivity): Partial<ActionCard> {
  const result = resultRecord(activity);
  const command = commandLabel(activity);
  const stdout = displayValue(result?.stdout);
  const stderr = displayValue(result?.stderr);
  const quiet =
    result && !stdout && !stderr && result.success !== false ? "(no output)" : undefined;
  const sections = [
    textSection("Command", command, true),
    result ? undefined : textSection("Result", activity.result, true),
    fieldsSection("Result", [
      field("Exit", result?.exit_code),
      field("Truncated", result?.truncated === true || undefined),
    ]),
    ...failureSection(result),
    textSection("Output", stdout ?? quiet, true),
    textSection("Stderr", stderr, true),
    textSection("Error", result?.error),
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    detail: command,
    target: command,
    sections,
  };
}

function fallbackCard(activity: ToolCallActivity): Partial<ActionCard> {
  const result = resultRecord(activity);
  const mcpTarget = mcpToolTarget(activity, result);
  const sections = [
    mcpTarget
      ? fieldsSection("MCP tool", [field(result?.rule ? "Rule" : "Target", mcpTarget)])
      : undefined,
    textSection("Arguments", formatValue(activity.arguments), true),
    ...failureSection(result),
    textSection("Result", formatValue(activity.result), true),
    ...waitingSection(activity),
  ].filter(isRenderableSection);

  return {
    ...(mcpTarget ? { detail: mcpTarget, target: mcpTarget } : {}),
    sections,
  };
}

function actionCardTypeForTool(name: string): ActionCardType {
  const normalized = name.toLowerCase();

  if (
    normalized.includes("search") ||
    normalized.includes("find") ||
    normalized.includes("exploration") ||
    normalized.includes("review")
  ) {
    return "search";
  }

  if (
    normalized.includes("bash") ||
    normalized.includes("command") ||
    normalized.includes("terminal") ||
    normalized.includes("script")
  ) {
    return "terminal";
  }

  if (
    normalized.includes("patch") ||
    normalized.includes("edit") ||
    normalized.includes("write") ||
    normalized.includes("replace")
  ) {
    return "diff";
  }

  return "file";
}

export function formatToolActivityLabel(
  activity: Pick<ToolCallActivity, "name" | "status">,
  live = false
) {
  const label =
    TOOL_LABELS[activity.name] ??
    (parseMcpToolName(activity.name) ? "MCP tool" : startCase(activity.name));
  return live && activity.status === "calling" ? `${label}...` : label;
}

function subagentStepLabel(step: ToolCallActivity, withTarget: boolean) {
  const label = formatToolActivityLabel(step);
  const target = withTarget ? toolTarget(step) : undefined;
  return target ? `${label} ${target}` : label;
}

/** What a sub-agent is doing right now, e.g. "Read file src/llm.rs". Targets
 * are omitted where raw arguments must stay hidden, such as task previews. */
export function subagentCurrentLabel(activity: SubagentActivity, withTarget = true): string | null {
  const calling = activity.steps.findLast((step) => step.status === "calling");
  if (calling) return subagentStepLabel(calling, withTarget);
  if (activity.latest === "text" && activity.text.trim()) return "Writing report";
  if (activity.phase) return activity.phase;
  const last = activity.steps[activity.steps.length - 1];
  return last ? subagentStepLabel(last, withTarget) : null;
}

/** Live label for a running tool, extended with its sub-agent's current
 * action: "Delegate exploration: Read file src/llm.rs". */
export function formatLiveToolActivity(activity: ToolCallActivity, withTarget = true) {
  const current =
    activity.status === "calling" && activity.subagent
      ? subagentCurrentLabel(activity.subagent, withTarget)
      : null;
  return current
    ? `${formatToolActivityLabel(activity)}: ${current}`
    : formatToolActivityLabel(activity, true);
}

export function subagentCardView(activity: SubagentActivity): SubagentCardView {
  return {
    steps: toolActivitiesToTimelineSteps(activity.steps),
    liveLabel: subagentCurrentLabel(activity),
    text: activity.text,
    stepCount: activity.steps.length,
  };
}

export function summarizeLiveToolActivity(activities: ToolCallActivity[], isThinking: boolean) {
  const activeActivity = activities.findLast((activity) => activity.status === "calling");

  if (activeActivity) {
    return formatLiveToolActivity(activeActivity);
  }

  if (activities.length > 0) {
    return "Finalizing response...";
  }

  return isThinking ? "Thinking..." : null;
}

export function toolActivitiesToActionCards(activities: ToolCallActivity[]): ActionCard[] {
  return activities.map((activity) => {
    const formatter = TOOL_CARD_FORMATTERS[activity.name] ?? fallbackCard;
    const formatted = formatter(activity);
    const status: ActionCard["status"] =
      activity.status === "completed" && isApprovalDenied(activity) ? "denied" : activity.status;

    return {
      id: activity.id,
      type: actionCardTypeForTool(activity.name),
      summary: formatToolActivityLabel(activity),
      target: toolTarget(activity),
      rawPayload: rawPayload(activity),
      expanded: false,
      status,
      ...formatted,
      subagent: activity.subagent ? subagentCardView(activity.subagent) : undefined,
    };
  });
}

function groupKey(activity: ToolCallActivity, card: ActionCard): string | null {
  if (parseMcpToolName(activity.name)) return activity.name;
  if (!card.target) return null;
  return `${activity.name}::${card.target}`;
}

function mergeGroupedCards(cards: ActionCard[]): ActionCard {
  const first = cards[0];
  const status = cards.some((card) => card.status === "calling")
    ? "calling"
    : cards.some((card) => card.status === "denied")
      ? "denied"
      : cards.some((card) => card.status === "cancelled")
        ? "cancelled"
        : "completed";
  return {
    ...first,
    id: first.id,
    status,
    groupCount: cards.length,
    passes: cards,
  };
}

/**
 * Builds the collapsed timeline steps for a run of tool activities, merging
 * consecutive calls to the same tool + target into a single grouped step.
 */
export function toolActivitiesToTimelineSteps(activities: ToolCallActivity[]): ActionCard[] {
  const cards = toolActivitiesToActionCards(activities);
  const steps: ActionCard[] = [];

  let index = 0;
  while (index < cards.length) {
    const key = groupKey(activities[index], cards[index]);
    let end = index + 1;
    if (key !== null) {
      while (end < cards.length && groupKey(activities[end], cards[end]) === key) {
        end += 1;
      }
    }
    steps.push(end - index === 1 ? cards[index] : mergeGroupedCards(cards.slice(index, end)));
    index = end;
  }

  return steps;
}

const TOOL_CARD_FORMATTERS: Record<string, (activity: ToolCallActivity) => Partial<ActionCard>> = {
  read_file: readFileCard,
  search_code: searchCodeCard,
  find_files: findFilesCard,
  list_directory: listDirectoryCard,
  delegate_agent: delegateAgentCard,
  delegate_exploration: delegateExplorationCard,
  write_harness_file: writeHarnessFileCard,
  source_edit: sourceEditCard,
  run_review: runReviewCard,
  run_security_review: runReviewCard,
  record_review_outcome: recordReviewOutcomeCard,
  code_review_scope: codeReviewScopeCard,
  code_review_plan: codeReviewPlanCard,
  code_review_specialist: codeReviewSpecialistCard,
  code_review_synthesize: codeReviewSynthesizeCard,
  run_shell_command: commandCard,
  run_git_command: commandCard,
  run_github_cli_command: commandCard,
  run_skill_script: commandCard,
};
