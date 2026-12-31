export type AgentStatus = "idle" | "thinking" | "acting" | "error" | "connected";

export type MessageRole = "user" | "agent";

export type ActionCardType = "file" | "terminal" | "diff" | "search";

export type ThemePreference = "dark" | "light" | "system";

export type ResolvedTheme = "dark" | "light";

export type Severity = "Critical" | "High" | "Medium" | "Low" | "Info";

export type SignalTier = "tier_1" | "tier_2" | "noise" | "unclassified";

export type ReviewOutcome = "accepted" | "rejected";

export type ReviewFocus = "Security" | "BugHunt" | "Architecture" | "Performance" | "Style";

export type ReviewMode =
  | { type: "local" }
  | { type: "pull_request"; pr_number: number }
  | { type: "full_scan" };

// ── In-app approval flow & autonomy ──

export type ApprovalKind = "command" | "external_path" | "mcp_tool";

export type ApprovalRisk = "mutating" | "destructive" | "restricted" | "external_access";

export type ApprovalDecision = "approve" | "deny" | "always_allow" | "always_deny";

export type ApprovalOutcome = "approved" | "denied" | "timed_out" | "auto_approved" | "auto_denied";

export type AutonomyMode = "ask" | "auto";

export interface ApprovalPolicy {
  mode: AutonomyMode;
  allowed_patterns: string[];
  reject_patterns: string[];
}

export interface ApprovalRequest {
  id: string;
  kind: ApprovalKind;
  tool_name: string;
  title: string;
  summary: string;
  reason: string;
  risk: ApprovalRisk;
  workspace_scoped?: boolean;
  /** Streaming run that owns this request; used to route the approval card
   *  to the correct session's live turn. Absent/null falls back to the
   *  focused session. */
  run_id?: string | null;
  expires_at_ms?: number | null;
}

export interface ApprovalResolution {
  id: string;
  outcome: ApprovalOutcome;
  /** Echo of the originating request's run id; routes the status transition
   *  to the same turn that rendered the request card. */
  run_id?: string | null;
}

export interface ReviewComment {
  comment_id: string;
  file: string;
  line_start: number;
  line_end: number;
  severity: Severity;
  category: string;
  focus: ReviewFocus;
  focus_subcategory?: string | null;
  cwe_id?: string | null;
  cwe_name?: string | null;
  title: string;
  description: string;
  rationale?: string | null;
  evidence: string;
  suggestion?: string | null;
  verification_plan?: string | null;
  signal_tier: SignalTier;
}

export interface ReviewResult {
  run_id: string;
  focus: ReviewFocus;
  comments: ReviewComment[];
  summary: string;
  validated: boolean;
  warnings: string[];
  files_scanned: number;
  mode: ReviewMode;
  suppressed_count: number;
  snr_percent: number;
  user_visible: boolean;
}

export interface ToolCallActivity {
  id: string;
  name: string;
  arguments?: unknown;
  result?: string;
  status: "calling" | "completed" | "cancelled";
  subagent?: SubagentActivity;
}

export type SubagentKind = "exploration" | "review" | "verification";

/** One live step from a sub-agent, as sent on `llm-subagent-event`. */
export type SubagentStep =
  | { type: "toolCall"; id: string; name: string; arguments?: unknown }
  | { type: "toolResult"; id: string; name: string; result: string }
  | { type: "text"; text: string }
  | { type: "textReset"; text: string }
  | { type: "phase"; label: string };

/** Live-only record of what a sub-agent did. Never persisted: transcripts
 * are rebuilt from model history, which has no sub-agent steps. */
export interface SubagentActivity {
  agent: SubagentKind;
  steps: ToolCallActivity[];
  text: string;
  phase?: string;
  /** Which kind of step arrived last; picks the live label. */
  latest?: "tool" | "text" | "phase";
}

export type VerificationOutcome = "pass" | "concerns" | "fail" | "unavailable";

export interface VerificationActivity {
  status: "running" | VerificationOutcome;
  activity: SubagentActivity;
  summary?: string;
  concerns: string[];
}

export type TurnBlock =
  | { kind: "text"; id: string; text: string }
  | {
      kind: "tool";
      id: string;
      name: string;
      arguments?: unknown;
      result?: string;
      status: "calling" | "completed" | "cancelled";
      subagent?: SubagentActivity;
    }
  | {
      /** Ephemeral, live-only model reasoning block. Stripped from the
       * finalized `Message` so reasoning never persists, copies into
       * clipboard text, or feeds verification/tracing. */
      kind: "reasoning";
      id: string;
      text: string;
      phase: "delta" | "complete";
    }
  | {
      kind: "approval";
      id: string;
      toolName: string;
      /** Why approval is needed: a mutating/destructive command or an
       * external path read. Distinct from the `kind: "approval"`
       * discriminator above. */
      approvalKind: ApprovalKind;
      title: string;
      summary: string;
      reason: string;
      risk: ApprovalRisk;
      workspaceScoped?: boolean;
      expiresAtMs?: number | null;
      status: "pending" | "approved" | "denied" | "timed_out" | "auto_approved" | "auto_denied";
    };

export interface CurrentTurn {
  id: string;
  blocks: TurnBlock[];
  createdAt: Date;
}

export interface User {
  name: string;
  avatar?: string;
}

export interface Message {
  image?: string;
  id: string;
  role: MessageRole;
  content: string;
  timestamp: Date;
  error?: string;
  /** Absolute entry index in the persisted Display Transcript. Live rows may
   * lack it until the session manager derives it from adjacent anchored rows. */
  transcriptIndex?: number;
  /** Persisted terminal Controlled Stop row. */
  controlledStop?: boolean;
  /** ADR-0017 linkage for a persisted failure row. */
  promptInModelHistory?: boolean;
  blocks?: TurnBlock[];
  /** Live-only background check of this reply. */
  verification?: VerificationActivity;
}

export interface ActionCard {
  id: string;
  type: ActionCardType;
  summary: string;
  detail?: string;
  /** Primary target (path / pattern / glob / identifier) shown inline in the
   * compact timeline header and used as the grouping key. */
  target?: string;
  sections?: ActionCardSection[];
  rawPayload?: string;
  expanded?: boolean;
  status?: "calling" | "completed" | "cancelled" | "denied";
  /** Number of consecutive identical calls merged into this step (>= 2 when grouped). */
  groupCount?: number;
  /** Per-call cards when consecutive identical calls are grouped into one step. */
  passes?: ActionCard[];
  subagent?: SubagentCardView;
}

export interface SubagentCardView {
  steps: ActionCard[];
  /** What the sub-agent is doing now, shown on the collapsed row. */
  liveLabel: string | null;
  /** Streamed report text, shown while the parent call runs. */
  text: string;
  stepCount: number;
}

export interface ActionCardField {
  label: string;
  value: string;
}

export interface ActionCardRow {
  primary: string;
  secondary?: string;
  meta?: string;
}

export type ActionCardSection =
  | {
      type: "fields";
      title?: string;
      fields: ActionCardField[];
    }
  | {
      type: "rows";
      title?: string;
      rows: ActionCardRow[];
      emptyText?: string;
    }
  | {
      type: "text";
      title?: string;
      content: string;
      monospace?: boolean;
    };

export interface Session {
  id: string;
  title: string;
  provider: string;
  model: string;
  variant?: string | null;
  agentId?: string | null;
  timestamp: Date;
  messages: Message[];
  status: "idle" | "active" | "error" | "archived";
  workspaceId?: string;
  backendCreated?: boolean;
  /** Created locally and still omitted by list_sessions until the first Turn. */
  isDraft?: boolean;
  archivedAt?: Date;
}

export interface AgentSummary {
  name: string;
  description: string;
  source: "Workspace" | "Global" | "BuiltIn";
  tools: string[];
  skills: string[];
  network: boolean;
  orchestration?: "sweep" | "code_review" | null;
}

export interface ArchivePolicy {
  workspace_id: string | null;
  retention_days: number;
  auto_archive_hours: number;
  uses_workspace_override: boolean;
}

export interface ArchiveStats {
  workspace_id: string | null;
  live_count: number;
  archived_count: number;
  expired_count: number;
  archived_bytes: number;
  oldest_archived_at: string | null;
}

export type McpServerKind = "built_in" | "custom";

export type McpSafetyClass = "read_only" | "mutating" | "unknown";

export interface McpEnvValue {
  key: string;
  value: string;
}

export interface McpToolInventoryItem {
  name: string;
  description?: string | null;
  /** True when the server declares readOnlyHint — the tool skips approval. */
  readOnly: boolean;
}

export type McpTransport = "stdio" | "http";

export type McpAuthStatus = "none" | "required" | "authorized";

export interface McpServer {
  id: string;
  kind: McpServerKind;
  displayName: string;
  description?: string | null;
  enabled: boolean;
  trusted: boolean;
  trustRevokedReason?: string | null;
  safetyClass: McpSafetyClass;
  scope: string;
  transport: McpTransport;
  command?: string | null;
  args: string[];
  env: McpEnvValue[];
  url?: string | null;
  headers: McpEnvValue[];
  /** Secret key names only — values never leave the credential store. */
  secretEnvKeys: string[];
  secretHeaderKeys: string[];
  /** Declared secrets that still need a value. */
  missingSecretEnvKeys: string[];
  missingSecretHeaderKeys: string[];
  authStatus: McpAuthStatus;
  readiness: string;
  health: string;
  inventory: McpToolInventoryItem[];
  lastErrorSummary?: string | null;
  lastSuccessAt?: string | null;
  lastResolvedExecutablePath?: string | null;
  externalFingerprint?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface CreateMcpServerRequest {
  displayName: string;
  command?: string;
  args?: string[];
  env?: McpEnvValue[];
  /** Secret env pairs. Empty value = declared, value to fill later. */
  secretEnv?: McpEnvValue[];
  secretEnvKeys?: string[];
  transport?: McpTransport;
  url?: string;
  headers?: McpEnvValue[];
  /** Secret header pairs, same storage contract as secretEnv. */
  secretHeaders?: McpEnvValue[];
  safetyClass?: McpSafetyClass;
  scope?: string;
}

export type UpdateMcpServerRequest = CreateMcpServerRequest;

export interface McpImportFieldDiff {
  field: string;
  current?: string | null;
  incoming?: string | null;
}

export interface McpImportPreviewServer {
  externalId: string;
  name: string;
  proposed: CreateMcpServerRequest;
  matchedServerId?: string | null;
  conflict: boolean;
  fieldDiffs: McpImportFieldDiff[];
  warnings: string[];
}

export interface McpImportPreview {
  token: string;
  sourcePath: string;
  servers: McpImportPreviewServer[];
  warnings: string[];
}

export interface McpApplyImportResult {
  created: string[];
  updated: string[];
  skipped: string[];
  warnings: string[];
}

export interface Workspace {
  id: string;
  name: string;
  path: string;
  sessionCount: number;
}

export interface WorkspaceGitContext {
  branch: string | null;
  revision: string | null;
  root: string;
  isWorktree: boolean;
}

/**
 * Parsed contents of `.gospel/PLAN.md`. Mirrors the Rust `PlanFile` struct in
 * `src-tauri/src/harness_plan.rs`. Returned by the `read_harness_plan` Tauri
 * command. When `hasPlanFile === false`, all other fields are empty/`null`
 * and the UI should render a "No plan yet" state.
 */
export interface PlanStep {
  text: string;
  done: boolean;
}

export interface PlanFile {
  goal: string | null;
  steps: PlanStep[];
  evidence: string[];
  openQuestions: string[];
  nextAction: string | null;
  hasPlanFile: boolean;
}

export interface AvailableModelVariant {
  id: string;
  name: string;
  description: string;
  deprecated?: boolean;
}

export interface ModelOption {
  id: string;
  name: string;
  provider: string;
  providerLabel?: string;
  model: string;
  variant?: string | null;
  variantName?: string;
  description?: string;
  deprecated?: boolean;
  configured?: boolean;
  variants?: AvailableModelVariant[];
}

export function modelOptionId(provider: string, model: string, variant?: string | null): string {
  const base = `${provider.toLowerCase()}::${model}`;
  return variant ? `${base}::${variant}` : base;
}
