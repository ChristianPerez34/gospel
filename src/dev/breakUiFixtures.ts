import { invoke } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import type { BountyFindings } from "../hooks/useBountyFindings";
import type { ModelAvailabilitySnapshot } from "../hooks/useModelAvailability";
import type { SkillSummary } from "../hooks/useSkills";
import type { StagedSkillSummary } from "../hooks/useStagedSkills";
import type {
  AgentSummary,
  ApprovalPolicy,
  ArchivePolicy,
  ArchiveStats,
  McpServer,
  PlanFile,
  TurnBlock,
  Workspace,
  WorkspaceGitContext,
} from "../types";

export type BreakUiMode = "demo" | "worst" | "empty" | "one" | "huge";

export const BREAK_UI_MODES: Array<{ id: BreakUiMode; label: string }> = [
  { id: "demo", label: "Demo" },
  { id: "worst", label: "Worst case" },
  { id: "empty", label: "Empty" },
  { id: "one", label: "One" },
  { id: "huge", label: "1,000 rows" },
];

interface DevSessionRecord {
  id: string;
  title: string;
  provider: string;
  model: string;
  variant: string | null;
  status: string;
  workspace_id: string | null;
  agent_id: string | null;
  updated_at: string;
  transcript: Array<{ role: string; content: string; blocks?: TurnBlock[] }>;
}

interface DevArchivedSessionRecord extends DevSessionRecord {
  archived_at: string;
}

interface DevCustomProvider {
  id: string;
  name: string;
  baseUrl: string;
  models: string[];
  hasApiKey: boolean;
}

interface DevDatasetState {
  workspaces: Workspace[];
  activeWorkspaceId: string | null;
  gitContexts: Record<string, WorkspaceGitContext>;
  sessions: DevSessionRecord[];
  archivedSessions: DevArchivedSessionRecord[];
  archivePolicyGlobal: ArchivePolicy;
  archivePoliciesByWorkspace: Record<string, ArchivePolicy>;
  availability: ModelAvailabilitySnapshot;
  customProviders: DevCustomProvider[];
  approvalPolicy: ApprovalPolicy;
  skills: SkillSummary[];
  agents: AgentSummary[];
  mcpServers: McpServer[];
  bountyFindings: BountyFindings;
  stagedSkills: StagedSkillSummary[];
  planFile: PlanFile;
}

const HOUR_MS = 60 * 60 * 1000;
const DAY_MS = 24 * HOUR_MS;

function isoAgo(ms: number): string {
  return new Date(Date.now() - ms).toISOString();
}

function isoFromNow(ms: number): string {
  return new Date(Date.now() + ms).toISOString();
}

function buildDemoState(): DevDatasetState {
  const workspaces: Workspace[] = [
    { id: "ws-gospel", name: "gospel", path: "/Users/dev/projects/gospel", sessionCount: 3 },
    { id: "ws-api", name: "billing-api", path: "/Users/dev/projects/billing-api", sessionCount: 2 },
    {
      id: "ws-web",
      name: "marketing-site",
      path: "/Users/dev/projects/marketing",
      sessionCount: 1,
    },
  ];

  const sessions: DevSessionRecord[] = [
    {
      id: "s-demo-1",
      title: "Fix command palette focus restore",
      provider: "anthropic",
      model: "claude-sonnet-4-5",
      variant: "balanced",
      status: "active",
      workspace_id: "ws-gospel",
      agent_id: null,
      updated_at: isoAgo(5 * 60 * 1000),
      transcript: [
        { role: "user", content: "Check focus restoration when closing the command palette." },
        {
          role: "agent",
          content:
            "Updated `CommandPalette.tsx` to restore focus via `restoreFocusRef` when Escape is pressed.",
          blocks: [
            {
              kind: "tool",
              id: "t-demo-1",
              name: "read_file",
              arguments: { path: "src/components/CommandPalette.tsx" },
              result: "Read 493 lines from CommandPalette.tsx",
              status: "completed",
            },
            {
              kind: "text",
              id: "txt-demo-1",
              text: "Updated `CommandPalette.tsx` to restore focus via `restoreFocusRef` when Escape is pressed.\n\n- Verified `bun run test`\n- Added regression spec in `CommandPalette.test.tsx`",
            },
          ],
        },
      ],
    },
    {
      id: "s-demo-2",
      title: "Investigate Stripe webhook retries",
      provider: "openai",
      model: "gpt-5.4",
      variant: null,
      status: "active",
      workspace_id: "ws-api",
      agent_id: "code-review",
      updated_at: isoAgo(42 * 60 * 1000),
      transcript: [
        { role: "user", content: "Inspect idempotency keys in webhook handler." },
        {
          role: "agent",
          content: "Webhook retries deduplicate on `event.id` within a 24-hour window.",
        },
      ],
    },
    {
      id: "s-demo-3",
      title: "Migrate pricing table to CSS grid",
      provider: "chatgpt",
      model: "gpt-5.6-sol",
      variant: "high",
      status: "active",
      workspace_id: "ws-web",
      agent_id: null,
      updated_at: isoAgo(3 * HOUR_MS),
      transcript: [],
    },
    {
      id: "s-demo-4",
      title: "Audit SQLite WAL checkpoints",
      provider: "anthropic",
      model: "claude-sonnet-4-5",
      variant: null,
      status: "error",
      workspace_id: "ws-gospel",
      agent_id: null,
      updated_at: isoAgo(2 * DAY_MS),
      transcript: [{ role: "user", content: "Check WAL checkpoint cadence under heavy writes." }],
    },
  ];

  return {
    workspaces,
    activeWorkspaceId: "ws-gospel",
    gitContexts: {
      "ws-gospel": {
        branch: "dev",
        revision: "8f31c9a",
        root: "/Users/dev/projects/gospel",
        isWorktree: false,
      },
      "ws-api": {
        branch: "fix/webhook-idempotency",
        revision: "2d09e4b",
        root: "/Users/dev/projects/billing-api",
        isWorktree: true,
      },
      "ws-web": {
        branch: "main",
        revision: "a4b11c0",
        root: "/Users/dev/projects/marketing",
        isWorktree: false,
      },
    },
    sessions,
    archivedSessions: [
      {
        ...sessions[0],
        id: "s-demo-arch-1",
        title: "Initial token audit",
        archived_at: isoAgo(4 * DAY_MS),
        updated_at: isoAgo(5 * DAY_MS),
      },
    ],
    archivePolicyGlobal: {
      workspace_id: null,
      retention_days: 90,
      auto_archive_hours: 168,
      uses_workspace_override: false,
    },
    archivePoliciesByWorkspace: {},
    availability: {
      providers: [
        {
          provider: "anthropic",
          display_name: "Anthropic",
          auth_type: "api_key",
          credentialed: true,
          visible: true,
          model_fetch_status: "ok",
          model_count: 3,
        },
        {
          provider: "chatgpt",
          display_name: "ChatGPT",
          auth_type: "oauth",
          credentialed: true,
          visible: true,
          model_fetch_status: "ok",
          model_count: 2,
        },
        {
          provider: "openai",
          display_name: "OpenAI",
          auth_type: "api_key",
          credentialed: true,
          visible: true,
          model_fetch_status: "ok",
          model_count: 2,
        },
      ],
      available_models: [
        {
          provider: "chatgpt",
          model: "gpt-5.6-sol",
          variants: [
            { id: "fast", name: "Fast", description: "Lower reasoning latency" },
            { id: "high", name: "High", description: "Extended reasoning budget" },
          ],
        },
        {
          provider: "anthropic",
          model: "claude-sonnet-4-5",
          variants: [{ id: "balanced", name: "Balanced", description: "Default coding cadence" }],
        },
        { provider: "openai", model: "gpt-5.4", variants: [] },
      ],
      warnings: [],
    },
    customProviders: [],
    approvalPolicy: {
      mode: "ask",
      allowed_patterns: ["bun run test", "git status"],
      reject_patterns: ["rm -rf *", "git push *--force*"],
    },
    skills: [
      {
        name: "tdd",
        description: "Test-driven development loop for features and fixes.",
        source: "Workspace",
        scripts: [],
        user_invocable: true,
      },
      {
        name: "diagnose",
        description: "Disciplined reproduction and root-cause loop.",
        source: "Global",
        scripts: [],
        user_invocable: true,
      },
    ],
    agents: [
      {
        name: "research",
        description: "Read-only codebase and documentation explorer.",
        source: "BuiltIn",
        tools: ["read_file", "grep"],
        skills: [],
        network: false,
      },
      {
        name: "code-review",
        description: "Multi-angle diff reviewer.",
        source: "Workspace",
        tools: ["read_file", "run_git_command"],
        skills: ["tdd"],
        network: false,
        orchestration: "code_review",
      },
    ],
    mcpServers: [
      {
        id: "mcp-refero",
        kind: "custom",
        displayName: "Refero Design",
        description: "Design screen and pattern research.",
        enabled: true,
        trusted: true,
        safetyClass: "read_only",
        scope: "main_and_exploration",
        transport: "http",
        args: [],
        env: [],
        url: "https://api.refero.design/mcp",
        headers: [],
        secretEnvKeys: [],
        secretHeaderKeys: [],
        missingSecretEnvKeys: [],
        missingSecretHeaderKeys: [],
        authStatus: "authorized",
        readiness: "ready",
        health: "connected",
        inventory: [
          { name: "refero_search_screens", description: "Search UI screens", readOnly: true },
          { name: "refero_get_flow", description: "Inspect user flow", readOnly: true },
        ],
        createdAt: isoAgo(10 * DAY_MS),
        updatedAt: isoAgo(1 * HOUR_MS),
      },
    ],
    bountyFindings: {
      runId: "run-demo-01",
      runs: ["run-demo-01"],
      checkpointPending: false,
      signals: [
        {
          id: "sig-demo-1",
          created_at: isoAgo(2 * HOUR_MS),
          kind: "authz",
          endpoint: "/api/v1/workspaces/export",
          method: "GET",
          summary: "Workspace export endpoint accepts cross-tenant workspaceId parameter.",
          evidence_ids: ["ev-1", "ev-2"],
          confidence: "high",
          status: "needs_review",
        },
      ],
      verdicts: [],
      report: "## Demo Sweep\n1 signal awaiting review.",
    },
    stagedSkills: [
      {
        name: "diagnose",
        staged: true,
        has_rejected: false,
        current_mean: 0.78,
        candidate_mean: 0.91,
        diff: "- Check logs\n+ Reproduce with minimal fixture first",
      },
    ],
    planFile: {
      hasPlanFile: true,
      goal: "Ship command center layout improvements.",
      steps: [
        { text: "Audit task rail overflow", done: true },
        { text: "Verify responsive breakpoint behavior", done: false },
      ],
      evidence: ["526/526 Vitest specs passing"],
      openQuestions: ["Should narrow viewports hide model badge?"],
      nextAction: "Run visual checks at 320px and 1440px.",
    },
  };
}

function buildWorstCaseState(): DevDatasetState {
  const workspaces: Workspace[] = [
    {
      id: "ws-worst-1",
      name: "Aleksandra Wiśniewska-Kowalczyk — Northwind Platform Infrastructure",
      path: "/Users/aleksandra.wisniewska-kowalczyk/Developer/northwind-industries-holdings-monorepo/packages/platform-infrastructure-core/services/billing-notifications/customer-feedback-from-enterprise-onboarding",
      sessionCount: 1284,
    },
    {
      id: "ws-worst-2",
      name: "Jo",
      path: "/tmp/jo",
      sessionCount: 1,
    },
    {
      id: "ws-worst-3",
      name: "نور الهدى عبد الرحمن — المستودع",
      path: "/Users/dev/نور-الهدى/workspaces/customer-feedback-from-enterprise-onboarding",
      sessionCount: 1000000,
    },
    {
      id: "ws-worst-4",
      name: "BenachrichtigungseinstellungenFürEnterprisePlattform",
      path: "/Volumes/ExternalSSD/repos/BenachrichtigungseinstellungenFürEnterprisePlattform/Q3 Board Deck — FINAL (revised) v12 [approved by legal]",
      sessionCount: 0,
    },
  ];

  const longTranscript: Array<{ role: string; content: string; blocks?: TurnBlock[] }> = [
    {
      role: "user",
      content:
        "Investigate `bartholomew.fitzgerald@northwind-industries-holdings.example.com` failing at https://example.com/workspaces/acme/projects/q3-launch/docs/9f8e7d6c5b4a?tab=comments&filter=unresolved&token=eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9_very_long_unbreakable_segment and verify `<script>alert(1)</script>` escaping plus Đặng Thị Ngọc Hân / 👩🏽‍💻 Priya / نور الهدى عبد الرحمن handling.",
    },
    {
      role: "agent",
      content:
        "Checked `Q3 Board Deck — FINAL (revised) v12 [approved by legal].pdf` and reproduced the unbreakable string issue.",
      blocks: [
        {
          kind: "tool",
          id: "t-worst-1",
          name: "read_file",
          arguments: {
            path: "/Users/aleksandra.wisniewska-kowalczyk/Developer/northwind-industries-holdings-monorepo/packages/platform-infrastructure-core/services/billing-notifications/IMG_20250914_183022_HDR_portrait_edited_edited.HEIC.metadata.json",
          },
          result:
            "bartholomew.fitzgerald@northwind-industries-holdings.example.com|https://example.com/workspaces/acme/projects/q3-launch/docs/9f8e7d6c5b4a?tab=comments&filter=unresolved&veryLongQueryParamWithoutAnySpaces=1234567890abcdef1234567890abcdef\nLine 2 with Đặng Thị Ngọc Hân stacked Vietnamese diacritics\nLine 3 with <script>alert(1)</script> &amp; **bold**\nLine 4\nLine 5\nLine 6\nLine 7 overflow line\nLine 8 overflow line",
          status: "completed",
        },
        {
          kind: "tool",
          id: "t-worst-sub",
          name: "invoke_subagent",
          arguments: {
            role: "Senior Product Design Engineer, Platform Infrastructure",
            task: "Verify https://example.com/workspaces/acme/projects/q3-launch/docs/9f8e7d6c5b4a?tab=comments&filter=unresolved",
          },
          result: "Done checking 1,284 records.",
          status: "completed",
          subagent: {
            agent: "exploration",
            phase: "Scanning BenachrichtigungseinstellungenFürEnterprisePlattform",
            text: "Inspected 1,284 entries across 10 workspaces.",
            latest: "phase",
            steps: Array.from({ length: 12 }, (_, idx) => ({
              id: `sub-step-${idx}`,
              name: "grep_search",
              arguments: {
                query: "bartholomew.fitzgerald@northwind-industries-holdings.example.com",
                path: `packages/service-${idx}/src/handlers/customer-feedback-from-enterprise-onboarding.ts`,
              },
              result: "1 match",
              status: "completed" as const,
            })),
          },
        },
        {
          kind: "text",
          id: "txt-worst-1",
          text: [
            "### Audit Findings for `Aleksandra Wiśniewska-Kowalczyk` & `Đặng Thị Ngọc Hân`",
            "",
            "Literal escaping check: `<script>alert(1)</script>` and `&amp;` and **bold** inside prose.",
            "",
            "Unbreakable URL: https://example.com/workspaces/acme/projects/q3-launch/docs/9f8e7d6c5b4a?tab=comments&filter=unresolved&audit=customer-feedback-from-enterprise-onboarding-very-long-identifier",
            "",
            "| User | Email | Count | Status |",
            "| --- | --- | --- | --- |",
            "| Christopher Alexander Montgomery III | bartholomew.fitzgerald@northwind-industries-holdings.example.com | 1,284 | Invitation expired 12 days ago |",
            "| 👩🏽‍💻 Priya | first.last+billing-notifications@example.com | $12,345,678.90 | Active |",
            "| نور الهدى عبد الرحمن | ops@sub.department.region.example.test | 1,000,000 | Needs review |",
            "",
            "```ts",
            'const extremelyLongUnbrokenLine = "https://example.com/workspaces/northwind-industries-holdings/projects/customer-feedback-from-enterprise-onboarding/9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f?token=abcdef0123456789";',
            "```",
            "",
            "Long pasted paragraph: " +
              "Paramètres de confidentialité et de sécurité across Benachrichtigungseinstellungen for Aleksandra Wiśniewska-Kowalczyk and María José de la Cruz y Fernández. ".repeat(
                10
              ),
          ].join("\n"),
        },
      ],
    },
    {
      role: "user",
      content: "Trigger a failing reply too so ErrorBlock is tested.",
    },
    {
      role: "agent",
      content:
        "HTTP 502 from https://api.northwind-industries-holdings.example.com/v1/workspaces/9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f/chat/completions — bartholomew.fitzgerald@northwind-industries-holdings.example.com quota exceeded (0.30000000000000004 credits remaining)",
    },
  ];

  const sessions: DevSessionRecord[] = [
    {
      id: "s-worst-1",
      title:
        "Aleksandra Wiśniewska-Kowalczyk — bartholomew.fitzgerald@northwind-industries-holdings.example.com Q3 Board Deck — FINAL (revised) v12 [approved by legal].pdf",
      provider: "anthropic",
      model: "claude-opus-4-5-20251101-enterprise-thinking-preview-extended-context",
      variant: "extended-reasoning-budget-high-priority",
      status: "active",
      workspace_id: "ws-worst-1",
      agent_id: "customer-feedback-from-enterprise-onboarding-agent",
      updated_at: isoAgo(15 * 1000), // "now"
      transcript: [
        ...Array.from({ length: 84 - longTranscript.length }, (_, index) => ({
          role: index % 2 === 0 ? "user" : "agent",
          content: `Earlier message ${index + 1}`,
        })),
        ...longTranscript,
      ],
    },
    {
      id: "s-worst-2",
      title: "Đặng Thị Ngọc Hân — BenachrichtigungseinstellungenFürEnterprisePlattform",
      provider: "openai",
      model: "gpt-5.4-enterprise-preview-long-identifier",
      variant: null,
      status: "error",
      workspace_id: "ws-worst-4",
      agent_id: null,
      updated_at: isoAgo(12 * DAY_MS),
      transcript: [
        { role: "user", content: "Check Vietnamese diacritics clipping." },
        {
          role: "agent",
          content:
            "Request failed for https://example.com/workspaces/acme/projects/q3-launch/docs/9f8e7d6c5b4a",
        },
      ],
    },
    {
      id: "s-worst-3",
      title: "Jo",
      provider: "chatgpt",
      model: "gpt-5.6-sol",
      variant: "fast",
      status: "active",
      workspace_id: "ws-worst-2",
      agent_id: null,
      updated_at: isoAgo(330 * DAY_MS), // 11 months ago
      transcript: [{ role: "user", content: "Hi" }],
    },
    {
      id: "s-worst-4",
      title: "نور الهدى عبد الرحمن — مراجعة صلاحيات الوصول واختبار النص العربي",
      provider: "anthropic",
      model: "claude-sonnet-4-5",
      variant: null,
      status: "active",
      workspace_id: "ws-worst-3",
      agent_id: null,
      updated_at: isoFromNow(3 * DAY_MS), // future date
      transcript: [],
    },
    {
      id: "s-worst-5",
      title: "<script>alert(1)</script> &amp; **bold**",
      provider: "custom-1",
      model: "9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f",
      variant: "Paramètres de confidentialité et de sécurité",
      status: "active",
      workspace_id: "ws-worst-1",
      agent_id: null,
      updated_at: "1970-01-01T00:00:00.000Z", // zero epoch timestamp
      transcript: [],
    },
    {
      id: "s-worst-6",
      title: "Line one\nLine two — 👩🏽‍💻 Priya & 🦊 Fox",
      provider: "anthropic",
      model: "claude-sonnet-4-5",
      variant: null,
      status: "active",
      workspace_id: "ws-worst-1",
      agent_id: null,
      updated_at: "2025-12-31T23:30:00-08:00",
      transcript: [],
    },
    {
      id: "s-worst-7",
      title: "",
      provider: "openai",
      model: "gpt-5.4",
      variant: null,
      status: "active",
      workspace_id: "ws-worst-2",
      agent_id: null,
      updated_at: isoAgo(3 * 365 * DAY_MS),
      transcript: [],
    },
  ];

  return {
    workspaces,
    activeWorkspaceId: "ws-worst-1",
    gitContexts: {
      "ws-worst-1": {
        branch:
          "feat/JIRA-48291-aleksandra-wisniewska-kowalczyk-fix-oauth-callback-redirect-uri-validation-for-northwind-holdings",
        revision: "9f8e7d6c5b4a4c3d",
        root: workspaces[0].path,
        isWorktree: true,
      },
      "ws-worst-2": {
        branch: null,
        revision: "a1b2c3d",
        root: workspaces[1].path,
        isWorktree: false,
      },
      "ws-worst-3": {
        branch: "نور-الهدى/مراجعة-الأمان",
        revision: null,
        root: workspaces[2].path,
        isWorktree: true,
      },
      "ws-worst-4": {
        branch: null,
        revision: null,
        root: workspaces[3].path,
        isWorktree: false,
      },
    },
    sessions,
    archivedSessions: sessions.slice(0, 4).map((s, index) => ({
      ...s,
      id: `arch-${s.id}`,
      archived_at: isoAgo((index + 1) * 3 * DAY_MS),
    })),
    archivePolicyGlobal: {
      workspace_id: null,
      retention_days: 365,
      auto_archive_hours: 720,
      uses_workspace_override: false,
    },
    archivePoliciesByWorkspace: {
      "ws-worst-1": {
        workspace_id: "ws-worst-1",
        retention_days: 30,
        auto_archive_hours: 24,
        uses_workspace_override: true,
      },
    },
    availability: {
      providers: [
        {
          provider: "anthropic",
          display_name: "Anthropic (Northwind Enterprise Production Account)",
          auth_type: "api_key",
          credentialed: true,
          visible: true,
          model_fetch_status: "failed",
          model_count: 1284,
          error_kind: "network",
          error_detail:
            "Upstream timeout contacting https://api.northwind-industries-holdings.example.com/v1/models?org=9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f",
        },
        {
          provider: "chatgpt",
          display_name:
            "ChatGPT OAuth — bartholomew.fitzgerald@northwind-industries-holdings.example.com",
          auth_type: "oauth",
          credentialed: false,
          visible: false,
          model_fetch_status: "ok",
          model_count: 0,
        },
        {
          provider: "custom-1",
          display_name:
            "Northwind-Platform-Infrastructure-Enterprise-Inference-Gateway-Cluster-EU-West-Production-Endpoint",
          auth_type: "api_key",
          is_custom: true,
          credentialed: true,
          visible: true,
          model_fetch_status: "stale",
          model_count: 1000000,
        },
      ],
      available_models: [
        {
          provider: "anthropic",
          model: "claude-opus-4-5-20251101-enterprise-thinking-preview-extended-context",
          variants: [
            {
              id: "extended-reasoning-budget-high-priority",
              name: "Extended Reasoning Budget (High Priority — Paramètres de confidentialité)",
              description:
                "Allocates maximum thinking budget for BenachrichtigungseinstellungenFürEnterprisePlattform tasks with full tracing.",
            },
            {
              id: "fast",
              name: "Fast",
              description: "Low-latency draft",
            },
          ],
        },
        {
          provider: "custom-1",
          model: "models/northwind-enterprise-v4-instruct-fp8-quantized-128k-context-window",
          variants: [],
        },
        {
          provider: "chatgpt",
          model: "gpt-5.6-sol",
          variants: [],
        },
      ],
      warnings: ["1 provider model catalog is stale."],
    },
    customProviders: [
      {
        id: "custom-1",
        name: "Northwind-Platform-Infrastructure-Enterprise-Inference-Gateway-Cluster-EU-West-Production-Endpoint",
        baseUrl:
          "https://inference-gateway.internal.northwind-industries-holdings.example.com/v1/openai-compatible",
        models: [
          "models/northwind-enterprise-v4-instruct-fp8-quantized-128k-context-window",
          "models/fallback-9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f",
        ],
        hasApiKey: true,
      },
    ],
    approvalPolicy: {
      mode: "auto",
      allowed_patterns: [
        "bun run test --filter customer-feedback-from-enterprise-onboarding-very-long-workspace-script",
        "git status --porcelain=v2",
      ],
      reject_patterns: [
        "curl -X POST https://northwind-industries-holdings.example.com/internal/admin/dangerous-endpoint/*",
        "rm -rf /*",
      ],
    },
    skills: [
      {
        name: "customer-feedback-from-enterprise-onboarding",
        description:
          "Paramètres de confidentialité et de sécurité — full enterprise onboarding diagnostic & Đặng Thị Ngọc Hân telemetry verification workflow.",
        source: "Workspace",
        scripts: ["check.sh"],
        user_invocable: true,
      },
      {
        name: "BenachrichtigungseinstellungenFürEnterprisePlattform",
        description:
          "Handles bartholomew.fitzgerald@northwind-industries-holdings.example.com notifications and 1,284 alert rules.",
        source: "Global",
        scripts: [],
        user_invocable: true,
      },
    ],
    agents: [
      {
        name: "customer-feedback-from-enterprise-onboarding-agent",
        description:
          "Senior Product Design Engineer, Platform Infrastructure — verifies https://example.com/workspaces/acme/projects/q3-launch/docs/9f8e7d6c5b4a",
        source: "Workspace",
        tools: ["read_file", "run_shell_command"],
        skills: ["customer-feedback-from-enterprise-onboarding"],
        network: true,
        orchestration: "code_review",
      },
      {
        name: "Jo",
        description: "Short agent.",
        source: "BuiltIn",
        tools: ["read_file"],
        skills: [],
        network: false,
      },
    ],
    mcpServers: [
      {
        id: "mcp-worst-1",
        kind: "custom",
        displayName:
          "Benachrichtigungseinstellungen — Northwind Industries Holdings Enterprise MCP Gateway",
        description:
          "Provides access to https://example.com/workspaces/acme/projects/q3-launch/docs/9f8e7d6c5b4a?tab=comments&filter=unresolved",
        enabled: true,
        trusted: false,
        trustRevokedReason: "command_or_url_changed_during_enterprise_audit",
        safetyClass: "mutating",
        scope: "main_and_exploration",
        transport: "http",
        args: [],
        env: [],
        url: "https://mcp.northwind-industries-holdings.example.com/v2/clusters/eu-west/workspaces/9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f/sse",
        headers: [],
        secretEnvKeys: [],
        secretHeaderKeys: [
          "X-NORTHWIND-ENTERPRISE-AUTH-TOKEN-V2",
          "X-SECONDARY-FALLBACK-SECRET-HEADER",
        ],
        missingSecretEnvKeys: [],
        missingSecretHeaderKeys: ["X-NORTHWIND-ENTERPRISE-AUTH-TOKEN-V2"],
        authStatus: "required",
        readiness: "approval_required",
        health: "auth_required",
        inventory: [
          "design",
          "frontend",
          "q3",
          "urgent",
          "needs-review",
          "customer-feedback-from-enterprise-onboarding",
          "mcp_northwind_platform_infrastructure_execute_database_migration_dry_run",
          "mcp_northwind_verify_bartholomew_fitzgerald_billing_notifications",
          "audit",
          "telemetry",
          "compliance",
          "security",
          "billing",
          "export",
        ].map((name, idx) => ({
          name,
          description: `Tool ${idx + 1}`,
          readOnly: idx % 3 === 0,
        })),
        lastErrorSummary:
          "Connection refused by https://mcp.northwind-industries-holdings.example.com/v2/clusters/eu-west/workspaces/9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f/sse (TLS handshake error)",
        lastResolvedExecutablePath:
          "/Users/aleksandra.wisniewska-kowalczyk/.local/share/mcp/bin/northwind-enterprise-mcp-gateway-darwin-arm64",
        createdAt: isoAgo(30 * DAY_MS),
        updatedAt: isoAgo(60 * 1000),
      },
    ],
    bountyFindings: {
      runId: "run-2026-12-07-northwind-enterprise-onboarding-audit-9f8e7d6c5b4a",
      runs: [
        "run-2026-12-07-northwind-enterprise-onboarding-audit-9f8e7d6c5b4a",
        "run-2026-12-06-short",
      ],
      checkpointPending: true,
      signals: [
        {
          id: "sig-worst-1",
          created_at: isoAgo(10 * 60 * 1000),
          kind: "authorization_boundary_bypass_idor",
          endpoint:
            "https://api.northwind-industries-holdings.example.com/v2/workspaces/9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f/billing/bartholomew.fitzgerald@northwind-industries-holdings.example.com/invoices/export?format=csv",
          method: "POST",
          summary:
            "Aleksandra Wiśniewska-Kowalczyk can download invoices for bartholomew.fitzgerald@northwind-industries-holdings.example.com across tenants (<script>alert(1)</script>).",
          evidence_ids: Array.from({ length: 1284 }, (_, idx) => `ev-${idx}`),
          confidence: "confirmed_99_percent",
          status: "needs_review",
        },
      ],
      verdicts: [
        {
          id: "sig-worst-1",
          status: "needs_review",
          severity: "Critical (CVSS 9.8)",
          rationale:
            "Reproduced across 1,284 tenant accounts via https://api.northwind-industries-holdings.example.com/v2/workspaces/export",
          source: "user",
        },
      ],
      report:
        "Sweep report line without spaces: https://api.northwind-industries-holdings.example.com/v2/workspaces/9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f/billing/export",
    },
    stagedSkills: [
      {
        name: "customer-feedback-from-enterprise-onboarding-optimizer",
        staged: true,
        has_rejected: false,
        current_mean: 0.30000000000000004,
        candidate_mean: 0.94,
        diff: "+ Handle bartholomew.fitzgerald@northwind-industries-holdings.example.com and Đặng Thị Ngọc Hân safely",
      },
    ],
    planFile: {
      hasPlanFile: true,
      goal: "Verify Paramètres de confidentialité et de sécurité for Aleksandra Wiśniewska-Kowalczyk across 1,284 workspaces.",
      steps: [
        {
          text: "Check https://example.com/workspaces/acme/projects/q3-launch/docs/9f8e7d6c5b4a?tab=comments&filter=unresolved",
          done: false,
        },
      ],
      evidence: ["Q3 Board Deck — FINAL (revised) v12 [approved by legal].pdf"],
      openQuestions: ["Why did 0.1 + 0.2 produce 0.30000000000000004?"],
      nextAction: "Inspect every surface at 320px, 1440px, 2560px, and 200% zoom.",
    },
  };
}

function buildEmptyState(): DevDatasetState {
  return {
    workspaces: [],
    activeWorkspaceId: null,
    gitContexts: {},
    sessions: [],
    archivedSessions: [],
    archivePolicyGlobal: {
      workspace_id: null,
      retention_days: 90,
      auto_archive_hours: 168,
      uses_workspace_override: false,
    },
    archivePoliciesByWorkspace: {},
    availability: {
      providers: [
        {
          provider: "anthropic",
          display_name: "Anthropic",
          auth_type: "api_key",
          credentialed: false,
          visible: false,
          model_fetch_status: "empty",
          model_count: 0,
        },
      ],
      available_models: [],
      empty_reason: "No credentialed providers configured",
      warnings: [],
    },
    customProviders: [],
    approvalPolicy: { mode: "ask", allowed_patterns: [], reject_patterns: [] },
    skills: [],
    agents: [],
    mcpServers: [],
    bountyFindings: {
      runId: null,
      runs: [],
      checkpointPending: false,
      signals: [],
      verdicts: [],
      report: null,
    },
    stagedSkills: [],
    planFile: {
      hasPlanFile: false,
      goal: null,
      steps: [],
      evidence: [],
      openQuestions: [],
      nextAction: null,
    },
  };
}

function buildOneState(): DevDatasetState {
  const demo = buildDemoState();
  return {
    ...demo,
    workspaces: [{ ...demo.workspaces[0], sessionCount: 1 }],
    activeWorkspaceId: demo.workspaces[0].id,
    sessions: [demo.sessions[0]],
    archivedSessions: [demo.archivedSessions[0]],
    availability: {
      providers: [demo.availability.providers[0]],
      available_models: [demo.availability.available_models[1]],
      warnings: [],
    },
    skills: [demo.skills[0]],
    agents: [demo.agents[0]],
    mcpServers: [
      {
        ...demo.mcpServers[0],
        inventory: [demo.mcpServers[0].inventory[0]],
      },
    ],
  };
}

function buildHugeState(): DevDatasetState {
  const demo = buildDemoState();
  const workspaces: Workspace[] = Array.from({ length: 24 }, (_, idx) => ({
    id: `ws-huge-${idx}`,
    name: idx === 0 ? "northwind-core" : `service-cluster-${idx + 1}`,
    path: `/Users/dev/northwind/packages/service-cluster-${idx + 1}`,
    sessionCount: idx === 0 ? 1284 : 40 + idx,
  }));

  const sessions: DevSessionRecord[] = Array.from({ length: 1284 }, (_, idx) => {
    const ws = workspaces[idx % workspaces.length];
    return {
      id: `s-huge-${idx}`,
      title:
        idx === 0
          ? "Primary architecture thread with 240 messages"
          : `Task #${idx + 1}: Inspect worker pool throughput and retry budget`,
      provider: idx % 2 === 0 ? "anthropic" : "openai",
      model: idx % 2 === 0 ? "claude-sonnet-4-5" : "gpt-5.4",
      variant: idx % 3 === 0 ? "high" : null,
      status: idx % 17 === 0 ? "error" : "active",
      workspace_id: ws.id,
      agent_id: null,
      updated_at: isoAgo((idx + 1) * 5 * 60 * 1000),
      transcript:
        idx === 0
          ? Array.from({ length: 240 }, (__, mIdx) => ({
              role: mIdx % 2 === 0 ? "user" : "agent",
              content:
                mIdx % 2 === 0
                  ? `Turn ${mIdx + 1}: check batch ${mIdx + 1} latency metrics.`
                  : `Batch ${mIdx + 1} completed in ${12 + (mIdx % 40)}ms across 1,284 rows.`,
            }))
          : [{ role: "user", content: `Prompt for task ${idx + 1}` }],
    };
  });

  const extraModels = Array.from({ length: 80 }, (_, idx) => ({
    provider: idx % 2 === 0 ? "anthropic" : "openai",
    model: `model-catalog-entry-${String(idx + 1).padStart(3, "0")}`,
    variants: [],
  }));

  return {
    ...demo,
    workspaces,
    activeWorkspaceId: workspaces[0].id,
    sessions,
    archivedSessions: sessions.slice(0, 120).map((s) => ({
      ...s,
      id: `arch-${s.id}`,
      archived_at: s.updated_at,
    })),
    availability: {
      ...demo.availability,
      available_models: [...demo.availability.available_models, ...extraModels],
    },
  };
}

export function createBreakUiDataset(mode: BreakUiMode): DevDatasetState {
  switch (mode) {
    case "worst":
      return buildWorstCaseState();
    case "empty":
      return buildEmptyState();
    case "one":
      return buildOneState();
    case "huge":
      return buildHugeState();
    default:
      return buildDemoState();
  }
}

export function readBreakUiModeFromUrl(): BreakUiMode {
  const param = new URLSearchParams(window.location.search).get("data");
  if (
    param === "demo" ||
    param === "worst" ||
    param === "empty" ||
    param === "one" ||
    param === "huge"
  ) {
    return param;
  }
  return "demo";
}

function toWireSession(record: DevSessionRecord) {
  return {
    id: record.id,
    title: record.title,
    provider: record.provider,
    model: record.model,
    variant: record.variant,
    status: record.status,
    workspace_id: record.workspace_id,
    agent_id: record.agent_id,
    updated_at: record.updated_at,
  };
}

function toWireArchived(record: DevArchivedSessionRecord) {
  return {
    ...toWireSession(record),
    archived_at: record.archived_at,
  };
}

let activeState: DevDatasetState = createBreakUiDataset("demo");

export function installBreakUiMockIPC(mode: BreakUiMode): void {
  activeState = createBreakUiDataset(mode);
  let modelPreferences: string | null = null;
  mockWindows("main");

  mockIPC(
    async (cmd, rawArgs) => {
      const args = (rawArgs ?? {}) as Record<string, unknown>;
      const state = activeState;

      switch (cmd) {
        case "get_model_preferences":
          return modelPreferences;
        case "set_model_preferences":
          modelPreferences = String(args.value);
          return null;
        case "plugin:app|version":
          return "0.1.0-alpha.2";

        case "list_workspaces":
          return state.workspaces;

        case "get_active_workspace":
          return state.workspaces.find((w) => w.id === state.activeWorkspaceId) ?? null;

        case "set_active_workspace": {
          state.activeWorkspaceId = String(args.id ?? "");
          return null;
        }

        case "add_workspace": {
          const path = String(args.path ?? "/tmp/new-workspace");
          const name = path.split("/").filter(Boolean).pop() || path;
          const ws: Workspace = {
            id: `ws-${Date.now()}`,
            name,
            path,
            sessionCount: 0,
          };
          state.workspaces = [...state.workspaces, ws];
          return ws;
        }

        case "remove_workspace": {
          const id = String(args.id ?? "");
          state.workspaces = state.workspaces.filter((w) => w.id !== id);
          if (state.activeWorkspaceId === id) {
            state.activeWorkspaceId = state.workspaces[0]?.id ?? null;
          }
          return null;
        }

        case "pick_workspace_directory":
          return `/Users/dev/workspaces/added-${Date.now()}`;

        case "get_workspace_git_context": {
          const wsId = String(args.workspaceId ?? "");
          return state.gitContexts[wsId] ?? null;
        }

        case "list_sessions": {
          const wsId = String(args.workspaceId ?? "");
          return state.sessions.filter((s) => s.workspace_id === wsId).map(toWireSession);
        }

        case "list_archived_sessions": {
          const wsId = String(args.workspaceId ?? "");
          return state.archivedSessions.filter((s) => s.workspace_id === wsId).map(toWireArchived);
        }

        case "get_session": {
          const id = String(args.sessionId ?? "");
          const tail = typeof args.tail === "number" ? args.tail : 40;
          const before = typeof args.before === "number" ? args.before : undefined;
          const session = state.sessions.find((s) => s.id === id);
          if (!session) {
            return { id, display_transcript: "[]", transcript_start: 0, transcript_total: 0 };
          }
          const full = session.transcript;
          const end = before !== undefined ? Math.min(before, full.length) : full.length;
          const start = Math.max(0, end - tail);
          const slice = full.slice(start, end);
          return {
            id: session.id,
            display_transcript: JSON.stringify(slice),
            transcript_start: start,
            transcript_total: full.length,
            user_turn_total: full.filter((entry) => entry.role === "user").length,
          };
        }

        case "create_session": {
          const newRecord: DevSessionRecord = {
            id: `s-new-${Date.now()}`,
            title: String(args.title ?? "New chat"),
            provider: String(args.provider ?? "anthropic"),
            model: String(args.model ?? "claude-sonnet-4-5"),
            variant: (args.variant as string | null) ?? null,
            status: "active",
            workspace_id: (args.workspaceId as string | null) ?? state.activeWorkspaceId,
            agent_id: (args.agentId as string | null) ?? null,
            updated_at: new Date().toISOString(),
            transcript: [],
          };
          state.sessions = [newRecord, ...state.sessions];
          return { id: newRecord.id };
        }

        case "update_session_title": {
          const id = String(args.sessionId ?? "");
          const title = String(args.title ?? "");
          state.sessions = state.sessions.map((s) => (s.id === id ? { ...s, title } : s));
          return null;
        }

        case "generate_session_title":
          return null;

        case "set_session_agent": {
          const id = String(args.sessionId ?? "");
          const agentId = (args.agentId as string | null) ?? null;
          state.sessions = state.sessions.map((s) =>
            s.id === id ? { ...s, agent_id: agentId } : s
          );
          return null;
        }

        case "update_session_model_selection": {
          const id = String(args.sessionId ?? "");
          state.sessions = state.sessions.map((s) =>
            s.id === id
              ? {
                  ...s,
                  provider: String(args.provider ?? s.provider),
                  model: String(args.model ?? s.model),
                  variant: (args.variant as string | null) ?? null,
                }
              : s
          );
          return null;
        }

        case "get_archive_policy": {
          const wsId = (args.workspaceId as string | null) ?? null;
          if (!wsId) return state.archivePolicyGlobal;
          return (
            state.archivePoliciesByWorkspace[wsId] ?? {
              ...state.archivePolicyGlobal,
              workspace_id: wsId,
              uses_workspace_override: false,
            }
          );
        }

        case "set_archive_policy": {
          const wsId = (args.workspaceId as string | null) ?? null;
          const next: ArchivePolicy = {
            workspace_id: wsId,
            retention_days: Number(args.retentionDays ?? 90),
            auto_archive_hours: Number(args.autoArchiveHours ?? 168),
            uses_workspace_override: wsId !== null,
          };
          if (wsId) state.archivePoliciesByWorkspace[wsId] = next;
          else state.archivePolicyGlobal = next;
          return next;
        }

        case "clear_workspace_archive_policy": {
          const wsId = String(args.workspaceId ?? "");
          delete state.archivePoliciesByWorkspace[wsId];
          return {
            ...state.archivePolicyGlobal,
            workspace_id: wsId,
            uses_workspace_override: false,
          };
        }

        case "get_archive_stats": {
          const wsId = (args.workspaceId as string | null) ?? null;
          const liveCount = wsId
            ? state.sessions.filter((s) => s.workspace_id === wsId).length
            : state.sessions.length;
          const archCount = wsId
            ? state.archivedSessions.filter((s) => s.workspace_id === wsId).length
            : state.archivedSessions.length;
          const stats: ArchiveStats = {
            workspace_id: wsId,
            live_count: liveCount,
            archived_count: mode === "worst" ? 1284 : archCount,
            expired_count: mode === "worst" ? 42 : archCount > 0 ? 1 : 0,
            archived_bytes: mode === "worst" ? 12_840_000 : archCount * 42_000,
            oldest_archived_at: state.archivedSessions[0]?.archived_at ?? null,
          };
          return stats;
        }

        case "archive_sessions": {
          const ids = new Set((args.sessionIds as string[]) ?? []);
          const moved = state.sessions
            .filter((s) => ids.has(s.id))
            .map((s) => ({ ...s, archived_at: new Date().toISOString() }));
          state.sessions = state.sessions.filter((s) => !ids.has(s.id));
          state.archivedSessions = [...moved, ...state.archivedSessions];
          return moved.map(toWireArchived);
        }

        case "restore_archived_sessions": {
          const ids = new Set((args.sessionIds as string[]) ?? []);
          const restored = state.archivedSessions.filter((s) => ids.has(s.id));
          state.archivedSessions = state.archivedSessions.filter((s) => !ids.has(s.id));
          state.sessions = [...restored, ...state.sessions];
          return restored.map(toWireSession);
        }

        case "delete_archived_sessions": {
          const ids = new Set((args.sessionIds as string[]) ?? []);
          const beforeLen = state.archivedSessions.length;
          state.archivedSessions = state.archivedSessions.filter((s) => !ids.has(s.id));
          return beforeLen - state.archivedSessions.length;
        }

        case "export_archived_sessions":
          return JSON.stringify({ version: 1, sessions: state.archivedSessions }, null, 2);

        case "import_archived_sessions":
        case "delete_expired_archived_sessions":
          return 0;

        case "run_archive_maintenance":
          return null;

        case "get_model_availability":
          return state.availability;

        case "is_provider_authenticated": {
          const p = state.availability.providers.find((item) => item.provider === args.provider);
          return { configured: Boolean(p?.credentialed) };
        }

        case "set_provider_visibility": {
          const provider = String(args.provider ?? "");
          const visible = Boolean(args.visible);
          state.availability.providers = state.availability.providers.map((p) =>
            p.provider === provider ? { ...p, visible } : p
          );
          return null;
        }

        case "set_api_key": {
          const provider = String(args.provider ?? "");
          state.availability.providers = state.availability.providers.map((p) =>
            p.provider === provider ? { ...p, credentialed: true, visible: true } : p
          );
          return null;
        }

        case "delete_api_key":
        case "logout_provider_oauth": {
          const provider = String(args.provider ?? "");
          state.availability.providers = state.availability.providers.map((p) =>
            p.provider === provider ? { ...p, credentialed: false, visible: false } : p
          );
          return null;
        }

        case "list_custom_providers":
          return state.customProviders;

        case "save_custom_provider": {
          const id = (args.id as string | null) ?? `custom-${Date.now()}`;
          const next: DevCustomProvider = {
            id,
            name: String(args.name ?? "Custom"),
            baseUrl: String(args.baseUrl ?? "https://example.com/v1"),
            models: (args.models as string[]) ?? [],
            hasApiKey: Boolean(args.apiKey) && !args.removeKey,
          };
          state.customProviders = [...state.customProviders.filter((p) => p.id !== id), next];
          return { warning: null };
        }

        case "delete_custom_provider": {
          const id = String(args.id ?? "");
          state.customProviders = state.customProviders.filter((p) => p.id !== id);
          return null;
        }

        case "get_approval_policy":
          return state.approvalPolicy;

        case "set_autonomy_mode": {
          state.approvalPolicy = {
            ...state.approvalPolicy,
            mode: args.mode === "auto" ? "auto" : "ask",
          };
          return state.approvalPolicy;
        }

        case "add_approval_allow_rule": {
          const pattern = String(args.pattern ?? "");
          if (pattern && !state.approvalPolicy.allowed_patterns.includes(pattern)) {
            state.approvalPolicy = {
              ...state.approvalPolicy,
              allowed_patterns: [...state.approvalPolicy.allowed_patterns, pattern],
            };
          }
          return state.approvalPolicy;
        }

        case "add_approval_reject_rule": {
          const pattern = String(args.pattern ?? "");
          if (pattern && !state.approvalPolicy.reject_patterns.includes(pattern)) {
            state.approvalPolicy = {
              ...state.approvalPolicy,
              reject_patterns: [...state.approvalPolicy.reject_patterns, pattern],
            };
          }
          return state.approvalPolicy;
        }

        case "remove_approval_rule": {
          const pattern = String(args.pattern ?? "");
          state.approvalPolicy = {
            ...state.approvalPolicy,
            allowed_patterns: state.approvalPolicy.allowed_patterns.filter((p) => p !== pattern),
            reject_patterns: state.approvalPolicy.reject_patterns.filter((p) => p !== pattern),
          };
          return state.approvalPolicy;
        }

        case "clear_approval_rules": {
          state.approvalPolicy = { ...state.approvalPolicy, allowed_patterns: [] };
          return state.approvalPolicy;
        }

        case "list_skills":
        case "reload_skills":
          return state.skills;

        case "list_agents":
        case "reload_agents":
          return state.agents;

        case "list_mcp_servers":
          return state.mcpServers;

        case "set_mcp_server_enabled": {
          const id = String(args.id ?? "");
          const enabled = Boolean(args.enabled);
          state.mcpServers = state.mcpServers.map((s) => (s.id === id ? { ...s, enabled } : s));
          return state.mcpServers.find((s) => s.id === id) ?? null;
        }

        case "trust_mcp_server": {
          const id = String(args.id ?? "");
          state.mcpServers = state.mcpServers.map((s) =>
            s.id === id ? { ...s, trusted: true, trustRevokedReason: null } : s
          );
          return state.mcpServers.find((s) => s.id === id) ?? null;
        }

        case "revoke_trust_mcp_server": {
          const id = String(args.id ?? "");
          state.mcpServers = state.mcpServers.map((s) =>
            s.id === id ? { ...s, trusted: false, trustRevokedReason: "user_revoked" } : s
          );
          return state.mcpServers.find((s) => s.id === id) ?? null;
        }

        case "refresh_mcp_server":
          return state.mcpServers.find((s) => s.id === args.id) ?? null;

        case "delete_mcp_server": {
          state.mcpServers = state.mcpServers.filter((s) => s.id !== args.id);
          return null;
        }

        case "list_bounty_findings":
          return state.bountyFindings;

        case "approve_bounty_checkpoint": {
          state.bountyFindings = { ...state.bountyFindings, checkpointPending: false };
          return null;
        }

        case "set_bounty_verdict": {
          const signalId = String(args.signalId ?? "");
          const status = String(args.status ?? "needs_review");
          const rest = state.bountyFindings.verdicts.filter((v) => v.id !== signalId);
          state.bountyFindings = {
            ...state.bountyFindings,
            verdicts: [...rest, { id: signalId, status, source: "user" }],
          };
          return null;
        }

        case "list_staged_skills":
          return state.stagedSkills;

        case "harvest_skill_optimization_tasks":
          return {
            skill: String(args.skillName ?? ""),
            train: ["ex-1", "ex-2"],
            selection: ["sel-1", "sel-2"],
          };

        case "read_harness_plan":
          return state.planFile;

        case "complete_streaming": {
          const runId = String(args.runId ?? "");
          const prompt = String(args.prompt ?? "");
          setTimeout(() => {
            void emit("llm-tool-call", {
              runId,
              id: `call-${runId}`,
              name: "run_shell_command",
              arguments: {
                command:
                  mode === "worst"
                    ? "curl -X POST https://northwind-industries-holdings.example.com/api/v2/workspaces/9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f/deploy?token=preview_only"
                    : "bun run test",
              },
            });
            void emit("approval-requested", {
              id: `appr-${runId}`,
              kind: "command",
              tool_name: "run_shell_command",
              title:
                mode === "worst"
                  ? "Approve deployment webhook for bartholomew.fitzgerald@northwind-industries-holdings.example.com"
                  : "Run workspace test suite",
              summary:
                mode === "worst"
                  ? "curl -X POST https://northwind-industries-holdings.example.com/api/v2/workspaces/9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f/deploy?token=preview_only"
                  : "bun run test",
              reason:
                mode === "worst"
                  ? "External URL targets northwind-industries-holdings.example.com outside workspace /Users/aleksandra.wisniewska-kowalczyk/Developer/northwind-industries-holdings-monorepo"
                  : "Mutating workspace command requires approval in Ask mode.",
              risk: mode === "worst" ? "external_access" : "mutating",
              workspace_scoped: true,
              run_id: runId,
              expires_at_ms: Date.now() + 55_000,
            });
          }, 50);
          return `Mock stream started for "${prompt.slice(0, 40)}"`;
        }

        case "resolve_approval_request": {
          const id = String(args.id ?? "");
          const decision = String(args.decision ?? "approve");
          const outcome = decision === "deny" || decision === "always_deny" ? "denied" : "approved";
          const runId = id.startsWith("appr-") ? id.slice("appr-".length) : null;
          await emit("approval-resolved", { id, outcome, run_id: runId });
          if (runId) {
            await emit("llm-tool-result", {
              runId,
              id: `call-${runId}`,
              name: "run_shell_command",
              result: outcome === "approved" ? "Command exited with code 0." : "Denied by user.",
            });
            await emit("llm-done", {
              runId,
              response:
                outcome === "approved"
                  ? "Completed the live command verification."
                  : "Command was denied; stopped without executing.",
            });
          }
          return null;
        }

        case "cancel_streaming":
          return null;

        default:
          return null;
      }
    },
    { shouldMockEvents: true }
  );

  // Guard unused import warning if emit/invoke are referenced indirectly.
  void invoke;
}
