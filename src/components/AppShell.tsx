import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useAgents } from "../hooks/useAgents";
import { AutonomyPolicyProvider, useAutonomyPolicy } from "../hooks/useAutonomyPolicy";
import type { ModelVariantWarningPayload } from "../hooks/useChatStream";
import {
  getWorkspaceLastModel,
  resolveWorkspaceLastModel,
  saveWorkspaceLastModel,
  useModelAvailability,
} from "../hooks/useModelAvailability";
import { useModelPreferences } from "../hooks/useModelPreferences";
import { useSessionManager } from "../hooks/useSessionManager";
import { useSessionShortcuts } from "../hooks/useSessionShortcuts";
import { useThemePreference } from "../hooks/useThemePreference";
import { useWorkspaceGitContext } from "../hooks/useWorkspaceGitContext";
import { useWorkspaces } from "../hooks/useWorkspaces";
import { formatCount, normalizeSingleLineText } from "../lib/format";
import { noModelCopy } from "../modelAvailabilityCopy";
import { deriveSessionActivity, nextSessionNeedingYou } from "../sessionActivity";
import {
  type ApprovalDecision,
  type ArchivePolicy,
  type ArchiveStats,
  modelOptionId,
  type Session,
  type Workspace,
} from "../types";
import { BountyFindingsPanel } from "./BountyFindingsPanel";
import { ChatView } from "./ChatView";
import { CommandCenter, LiveTaskMonitor } from "./CommandCenter";
import { CommandPalette } from "./CommandPalette";
import { InputBar } from "./InputBar";
import { NewTaskForm } from "./NewTaskForm";
import { SessionDrawer } from "./SessionDrawer";
import { SettingsModal } from "./SettingsModal";
import { SkillOptPanel } from "./SkillOptPanel";
import { TaskRail } from "./TaskRail";
import { ToastContainer, useToasts } from "./Toast";
import { TopBar } from "./TopBar";
import { WorkspaceSwitcher } from "./WorkspaceSwitcher";

type SettingsTab = "general" | "models" | "data";
type TrappedSurface = "sessions" | null;

function isSkillOptPanelRequest(): boolean {
  return new URLSearchParams(window.location.search).get("panel") === "skill-opt";
}

interface BackendSessionRecord {
  id: string;
  title: string;
  provider: string;
  model: string;
  variant?: string | null;
  status: string;
  workspace_id: string | null;
  agent_id?: string | null;
  updated_at: string;
}

interface BackendArchivedSessionRecord extends BackendSessionRecord {
  archived_at: string;
}

interface SessionBatchFailure {
  id: string;
  reason: string;
}

interface ArchiveSessionsBatchResult {
  archived: BackendArchivedSessionRecord[];
  failed: SessionBatchFailure[];
}

interface RestoreArchivedSessionsBatchResult {
  restored: BackendSessionRecord[];
  failed: SessionBatchFailure[];
}

interface DeleteArchivedSessionsBatchResult {
  deleted_count: number;
  failed: SessionBatchFailure[];
}

interface SessionBatchOutcome {
  successCount: number;
  succeededIds: string[];
  failures: SessionBatchFailure[];
}

function archiveBatchOutcome(
  result: ArchiveSessionsBatchResult | BackendArchivedSessionRecord[]
): SessionBatchOutcome {
  const archived = Array.isArray(result) ? result : result.archived;
  return {
    successCount: archived.length,
    succeededIds: archived.map((session) => session.id),
    failures: Array.isArray(result) ? [] : result.failed,
  };
}

function restoreBatchOutcome(
  result: RestoreArchivedSessionsBatchResult | BackendSessionRecord[]
): SessionBatchOutcome {
  const restored = Array.isArray(result) ? result : result.restored;
  return {
    successCount: restored.length,
    succeededIds: restored.map((session) => session.id),
    failures: Array.isArray(result) ? [] : result.failed,
  };
}

function deleteBatchOutcome(
  result: DeleteArchivedSessionsBatchResult | number
): SessionBatchOutcome {
  return {
    successCount: typeof result === "number" ? result : result.deleted_count,
    succeededIds: [],
    failures: typeof result === "number" ? [] : result.failed,
  };
}

function batchErrorReason(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function formatBatchFailureMessage(
  actionPast: string,
  outcome: SessionBatchOutcome,
  targets: Session[]
): string {
  const titles = new Map(targets.map((target) => [target.id, target.title]));
  const details = outcome.failures
    .slice(0, 3)
    .map((failure) => {
      const title = normalizeSingleLineText(titles.get(failure.id) ?? "") || failure.id;
      return `"${title}" (${failure.reason})`;
    })
    .join("; ");
  const remaining = outcome.failures.length - 3;
  const overflow = remaining > 0 ? `; +${formatCount(remaining)} more` : "";
  const noun = targets.length === 1 ? "session" : "sessions";
  return `${actionPast} ${formatCount(outcome.successCount)} of ${formatCount(targets.length)} ${noun}. ${formatCount(outcome.failures.length)} failed: ${details}${overflow}`;
}

function mergeBatchOutcome(target: SessionBatchOutcome, incoming: SessionBatchOutcome) {
  target.successCount += incoming.successCount;
  target.succeededIds.push(...incoming.succeededIds);
  target.failures.push(...incoming.failures);
}

function sortSessionsByTimestamp(items: Session[]): Session[] {
  return [...items].sort((left, right) => right.timestamp.getTime() - left.timestamp.getTime());
}

const SQLITE_UTC_TIMESTAMP = /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/;

function parseBackendTimestamp(value: string): Date {
  // SQLite datetime('now') is UTC but carries no zone suffix.
  return new Date(SQLITE_UTC_TIMESTAMP.test(value) ? `${value.replace(" ", "T")}Z` : value);
}

function mergeLoadedSessions(
  loadedSessions: Session[],
  existingSessions: Session[],
  archivedSessionIds: ReadonlySet<string> = new Set()
): Session[] {
  const byId = new Map(loadedSessions.map((item) => [item.id, item]));

  for (const existing of existingSessions) {
    const loaded = byId.get(existing.id);
    if (loaded && existing.messages.length > 0) {
      byId.set(existing.id, {
        ...loaded,
        messages: existing.messages,
        status: existing.status,
        timestamp:
          existing.timestamp.getTime() > loaded.timestamp.getTime()
            ? existing.timestamp
            : loaded.timestamp,
      });
    } else if (
      !loaded &&
      !archivedSessionIds.has(existing.id) &&
      (!existing.backendCreated || existing.messages.length > 0)
    ) {
      byId.set(existing.id, existing);
    }
  }

  return sortSessionsByTimestamp(Array.from(byId.values()));
}

type SessionHistory = {
  sessions: BackendSessionRecord[];
  archivedSessions: BackendArchivedSessionRecord[];
  failedWorkspaceIds: Set<string>;
  firstError: unknown;
};

async function fetchSessionHistory(workspaceIds: string[]): Promise<SessionHistory> {
  const results = await Promise.all(
    workspaceIds.map(async (workspaceId) => {
      const [live, archived] = await Promise.allSettled([
        invoke<BackendSessionRecord[]>("list_sessions", { workspaceId }),
        invoke<BackendArchivedSessionRecord[]>("list_archived_sessions", { workspaceId }),
      ]);
      return { workspaceId, live, archived };
    })
  );
  const history: SessionHistory = {
    sessions: [],
    archivedSessions: [],
    failedWorkspaceIds: new Set(),
    firstError: undefined,
  };
  for (const { workspaceId, live, archived } of results) {
    if (live.status === "fulfilled" && archived.status === "fulfilled") {
      history.sessions.push(...live.value);
      history.archivedSessions.push(...archived.value);
      continue;
    }
    history.failedWorkspaceIds.add(workspaceId);
    history.firstError ??=
      live.status === "rejected"
        ? live.reason
        : archived.status === "rejected"
          ? archived.reason
          : undefined;
  }
  return history;
}

// A workspace whose history failed to load keeps what was already shown.
function retainFailedWorkspaces(items: Session[], failedWorkspaceIds: Set<string>): Session[] {
  return items.filter((item) => item.workspaceId && failedWorkspaceIds.has(item.workspaceId));
}

function groupSessionsByWorkspace(items: Session[]): Session[][] {
  const groups = new Map<string, Session[]>();
  for (const item of items) {
    const key = item.workspaceId ?? "";
    groups.set(key, [...(groups.get(key) ?? []), item]);
  }
  return Array.from(groups.values());
}

type ModelSelectionSnapshot = {
  provider: string;
  model: string;
  variant?: string | null;
};

function sameModelSelection(
  current: ModelSelectionSnapshot | null | undefined,
  expected: ModelSelectionSnapshot
): boolean {
  if (!current) return false;
  return (
    current.provider.toLowerCase() === expected.provider.toLowerCase() &&
    current.model === expected.model &&
    (current.variant ?? null) === (expected.variant ?? null)
  );
}

function AppShellContent() {
  const [overviewOpen, setOverviewOpen] = useState(true);
  const [creatingTask, setCreatingTask] = useState(false);
  const [taskCreationError, setTaskCreationError] = useState<string | null>(null);
  const creatingTaskRef = useRef(false);
  const [sessionDrawerOpen, setSessionDrawerOpen] = useState(false);
  const [taskRailCollapsed, setTaskRailCollapsed] = useState(() => window.innerWidth < 1000);
  const [compactLayout, setCompactLayout] = useState(() => window.innerWidth < 1000);
  const [workspaceSwitcherOpen, setWorkspaceSwitcherOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsInitialTab, setSettingsInitialTab] = useState<SettingsTab>("models");
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [skillOptOpen, setSkillOptOpen] = useState(isSkillOptPanelRequest);
  const [findingsOpen, setFindingsOpen] = useState(false);
  const sessionToggleRef = useRef<HTMLButtonElement>(null);
  // The task rail reports its displayed order here so session shortcuts and
  // the palette's needs-you jump target exactly what the user sees.
  const railOrderRef = useRef<Session[]>([]);
  const commandPaletteRestoreRef = useRef<HTMLElement | null>(null);
  const commandPaletteOpenRef = useRef(false);
  const chatColumnRef = useRef<HTMLDivElement>(null);
  const { themePreference, resolvedTheme, setThemePreference } = useThemePreference();

  useEffect(() => {
    const media = window.matchMedia("(max-width: 999px)");
    const update = () => {
      setCompactLayout(media.matches);
      setTaskRailCollapsed(media.matches);
    };
    media.addEventListener("change", update);
    return () => media.removeEventListener("change", update);
  }, []);
  const closeTaskRail = useCallback(() => {
    setTaskRailCollapsed(true);
    sessionToggleRef.current?.focus();
  }, []);

  const trappedSurface: TrappedSurface = sessionDrawerOpen ? "sessions" : null;

  const openSettings = useCallback((tab: SettingsTab = "models") => {
    if (creatingTaskRef.current) return;
    const validTab: SettingsTab =
      tab === "general" || tab === "models" || tab === "data" ? tab : "models";
    setSettingsInitialTab(validTab);
    setSettingsOpen(true);
  }, []);

  const {
    workspaces,
    activeWorkspace,
    addWorkspace,
    removeWorkspace,
    switchWorkspace,
    loading: workspacesLoading,
    loadFailed: workspaceLoadFailed,
    refresh: refreshWorkspaces,
  } = useWorkspaces();
  const { toasts, dismissToast, showError, showSuccess } = useToasts();
  useEffect(() => {
    if (workspaceLoadFailed && !workspacesLoading) {
      showError("Could not confirm the active workspace.", {
        label: "Retry",
        onClick: () => void refreshWorkspaces(),
      });
    }
  }, [workspaceLoadFailed, workspacesLoading, refreshWorkspaces, showError]);
  const { agents, reload: reloadAgents } = useAgents(activeWorkspace?.path);
  const [savingAgents, setSavingAgents] = useState<ReadonlySet<string>>(new Set());
  const agentChangesDuringLoad = useRef(new Map<string, string | null>());
  const {
    models,
    providers,
    setProviders,
    selectedModel,
    setSelectedModel,
    availabilitySnapshot,
    isRefreshingModels,
    refreshModelAvailability,
  } = useModelAvailability({
    onError: showError,
    onSuccess: showSuccess,
  });
  const modelPreferences = useModelPreferences(showError);
  const {
    mode: autonomyMode,
    setMode: setAutonomyMode,
    policy: autonomyPolicy,
    refresh: refreshAutonomyPolicy,
  } = useAutonomyPolicy();

  const [sessions, setSessions] = useState<Session[]>([]);
  const [sessionsLoaded, setSessionsLoaded] = useState(false);
  const sessionLoadGenerationRef = useRef(0);
  const [archivedSessions, setArchivedSessions] = useState<Session[]>([]);
  const [showArchivedSessions, setShowArchivedSessions] = useState(false);
  const historyRequest = useRef(0);
  const historyScope = useRef<{ workspaces: Workspace[]; workspaceId?: string } | null>(null);
  const [archiveMeta, setArchiveMeta] = useState<{
    workspaceId?: string;
    globalPolicy: ArchivePolicy;
    scopedPolicy: ArchivePolicy | null;
    stats: ArchiveStats;
  } | null>(null);
  const currentMeta =
    !workspacesLoading && !workspaceLoadFailed && archiveMeta?.workspaceId === activeWorkspace?.id
      ? archiveMeta
      : null;
  const archiveStats = currentMeta?.stats ?? null;
  const [archivePolicySaving, setArchivePolicySaving] = useState(false);
  const [archiveBatchInFlight, setArchiveBatchInFlight] = useState(false);
  const archiveBatchInFlightRef = useRef(false);
  const activeWorkspaceIdRef = useRef(activeWorkspace?.id);
  activeWorkspaceIdRef.current = activeWorkspace?.id;
  const selectedModelRef = useRef(selectedModel);
  selectedModelRef.current = selectedModel;
  const activeSessionRef = useRef<Session | undefined>(undefined);

  const handleModelVariantFallback = useCallback(
    (warning: ModelVariantWarningPayload) => {
      if (warning.kind !== "missing") return;
      const current = selectedModelRef.current;
      if (!current || !sameModelSelection(current, warning)) return;
      const fallback = { provider: current.provider, model: current.model, variant: null };
      selectedModelRef.current = fallback;
      const workspaceId = activeSessionRef.current?.workspaceId ?? activeWorkspaceIdRef.current;
      if (workspaceId) saveWorkspaceLastModel(workspaceId, fallback);
      setSelectedModel(fallback);
    },
    [setSelectedModel]
  );

  const session = useSessionManager({
    models,
    selectedModel,
    sessions,
    onSessionsChange: setSessions,
    activeWorkspaceId: activeWorkspace?.id,
    workspaceChanging: workspacesLoading,
    onSwitchWorkspace: switchWorkspace,
    onError: showError,
    onSuccess: showSuccess,
    onOpenSettings: openSettings,
    onModelVariantFallback: handleModelVariantFallback,
  });

  const handleResolveApproval = useCallback(
    async (id: string, decision: ApprovalDecision) => {
      await session.resolveApproval(id, decision);
      if (decision === "always_allow" || decision === "always_deny") {
        void refreshAutonomyPolicy();
      }
    },
    [refreshAutonomyPolicy, session]
  );

  const handleAgentChange = useCallback(
    async (agentId: string | null) => {
      const active = activeSessionRef.current;
      if (!active || savingAgents.has(active.id)) return;
      const sessionId = active.id;
      if (active.backendCreated !== false) {
        setSavingAgents((prev) => new Set(prev).add(sessionId));
        try {
          await invoke("set_session_agent", { sessionId, agentId });
          agentChangesDuringLoad.current.set(sessionId, agentId);
        } catch (error) {
          showError(`Failed to save agent selection: ${error}`);
          return;
        } finally {
          setSavingAgents((prev) => {
            const next = new Set(prev);
            next.delete(sessionId);
            return next;
          });
        }
      }
      setSessions((previous) =>
        previous.map((item) => (item.id === sessionId ? { ...item, agentId } : item))
      );
    },
    [savingAgents, showError]
  );
  const gitContext = useWorkspaceGitContext(
    overviewOpen || !session.activeSessionId ? undefined : activeWorkspace?.id
  );

  const selectTask = (target: Session) => {
    if (creatingTaskRef.current || archiveBatchInFlightRef.current) return;
    if (target.provider && target.model) {
      const targetSelection = {
        provider: target.provider,
        model: target.model,
        variant: target.variant ?? null,
      };
      setSelectedModel(targetSelection);
      selectedModelRef.current = targetSelection;
    }
    setOverviewOpen(false);
    if (window.innerWidth < 1000) setTaskRailCollapsed(true);
    void session.handleSessionSelect(target);
  };
  const newTask = () => {
    if (creatingTaskRef.current) return;
    setTaskCreationError(null);
    setOverviewOpen(false);
    if (window.innerWidth < 1000) setTaskRailCollapsed(true);
    session.handleNewSession();
  };
  const openOverview = () => {
    if (creatingTaskRef.current) return;
    session.handleNewSession();
    setOverviewOpen(true);
    if (window.innerWidth < 1000) setTaskRailCollapsed(true);
  };
  const liveTurns = {
    ...session.liveTurnsBySession,
    ...(session.activeSessionId ? { [session.activeSessionId]: session.currentTurn } : {}),
  };

  const startTask = async (workspaceId: string) => {
    if (creatingTaskRef.current || archiveBatchInFlightRef.current) return;
    if (!workspaces.some((workspace) => workspace.id === workspaceId)) {
      setTaskCreationError("Choose an available workspace.");
      return;
    }
    creatingTaskRef.current = true;
    setCreatingTask(true);
    setTaskCreationError(null);
    try {
      // A task started from the workspace picker may target a workspace other
      // than the active one, whose last model differs from the current
      // selection. Resolve it synchronously so creation uses it even though
      // the restore effect only runs after the workspace switch lands.
      await session.createTask(
        "New chat",
        workspaceId,
        resolveWorkspaceLastModel(getWorkspaceLastModel(workspaceId), models) ?? undefined
      );
      sessionLoadGenerationRef.current += 1;
      requestAnimationFrame(() => {
        document.querySelector<HTMLTextAreaElement>(".composer-input")?.focus();
      });
    } catch (error) {
      setTaskCreationError(
        `Chat could not be opened: ${error instanceof Error ? error.message : String(error)}`
      );
    } finally {
      creatingTaskRef.current = false;
      setCreatingTask(false);
    }
  };

  const handleAddWorkspace = async (): Promise<Workspace | null> => {
    try {
      const path = await invoke<string | null>("pick_workspace_directory");
      if (!path || creatingTaskRef.current || archiveBatchInFlightRef.current) return null;
      const result = await addWorkspace(path);
      if (!result)
        showError("Failed to add workspace. It may already exist or the path is invalid.");
      return result;
    } catch (error) {
      showError(`Failed to pick workspace directory: ${error}`);
      return null;
    }
  };

  const workspaceNames = useMemo<Record<string, string>>(() => {
    const names: Record<string, string> = {};
    for (const item of workspaces) {
      names[item.id] = item.name;
    }
    return names;
  }, [workspaces]);

  const mapBackendSessions = useCallback((backendSessions: BackendSessionRecord[]): Session[] => {
    return backendSessions.map((session) => ({
      id: session.id,
      title: session.title,
      provider: session.provider,
      model: session.model,
      variant: session.variant ?? null,
      timestamp: parseBackendTimestamp(session.updated_at),
      messages: [],
      status: (session.status === "active" ? "idle" : "error") as Session["status"],
      backendCreated: true,
      workspaceId: session.workspace_id ?? undefined,
      agentId: session.agent_id ?? null,
    }));
  }, []);

  const mapBackendArchivedSessions = useCallback(
    (backendSessions: BackendArchivedSessionRecord[]): Session[] => {
      return backendSessions.map((session) => ({
        id: session.id,
        title: session.title,
        provider: session.provider,
        model: session.model,
        variant: session.variant ?? null,
        timestamp: parseBackendTimestamp(session.archived_at),
        messages: [],
        status: "archived" as const,
        backendCreated: true,
        workspaceId: session.workspace_id ?? undefined,
        archivedAt: parseBackendTimestamp(session.archived_at),
      }));
    },
    []
  );

  const clearArchivedActiveSessionRef = useRef<() => void>(() => {});
  useEffect(() => {
    clearArchivedActiveSessionRef.current = () => {
      session.handleNewSession();
      setOverviewOpen(true);
    };
  }, [session.handleNewSession]);

  const applySessionHistory = useCallback(
    (history: SessionHistory, canMergeSessions: () => boolean = () => true) => {
      const { failedWorkspaceIds } = history;
      const loaded = mapBackendSessions(history.sessions);
      // A list requested before a successful agent save can still contain the old binding.
      for (const item of loaded) {
        const saved = agentChangesDuringLoad.current.get(item.id);
        if (saved !== undefined) item.agentId = saved;
      }
      const loadedArchived = mapBackendArchivedSessions(history.archivedSessions);
      const loadedArchivedIds = new Set(loadedArchived.map((item) => item.id));
      const shouldMerge = canMergeSessions();
      setSessions((prev) =>
        shouldMerge
          ? mergeLoadedSessions(
              [...loaded, ...retainFailedWorkspaces(prev, failedWorkspaceIds)],
              prev,
              loadedArchivedIds
            )
          : prev
      );
      setArchivedSessions((prev) =>
        sortSessionsByTimestamp([
          ...loadedArchived,
          ...retainFailedWorkspaces(prev, failedWorkspaceIds),
        ])
      );
      if (
        shouldMerge &&
        activeSessionRef.current &&
        loadedArchivedIds.has(activeSessionRef.current.id)
      ) {
        clearArchivedActiveSessionRef.current();
      }
      if (failedWorkspaceIds.size > 0) {
        showError(`Failed to load session history: ${history.firstError}`);
      }
    },
    [mapBackendArchivedSessions, mapBackendSessions, showError]
  );

  // Automatic, event-driven and post-mutation reloads share one commit guard.
  const reloadArchiveData = useCallback(async () => {
    const scope = historyScope.current;
    if (!scope) return;
    const request = ++historyRequest.current;
    setArchiveMeta(null);
    const { workspaceId } = scope;
    const current = () => request === historyRequest.current && scope === historyScope.current;
    const generation = sessionLoadGenerationRef.current;
    const ids = scope.workspaces.map((item) => item.id);
    try {
      if (ids.length) {
        agentChangesDuringLoad.current.clear();
        const history = await fetchSessionHistory(ids);
        if (!current()) return;
        applySessionHistory(
          history,
          () => !creatingTaskRef.current && generation === sessionLoadGenerationRef.current
        );
      } else {
        setSessions((prev) => prev.filter((item) => !item.backendCreated));
        setArchivedSessions([]);
      }
      const [globalPolicy, scopedPolicy, stats] = await Promise.all([
        invoke<ArchivePolicy>("get_archive_policy", { workspaceId: null }),
        workspaceId ? invoke<ArchivePolicy>("get_archive_policy", { workspaceId }) : null,
        invoke<ArchiveStats>("get_archive_stats", { workspaceId: workspaceId ?? null }),
      ]);
      if (current()) setArchiveMeta({ workspaceId, globalPolicy, scopedPolicy, stats });
    } catch (error) {
      if (current()) {
        setArchiveMeta(null);
        showError(`Failed to load session history: ${error}`);
      }
    } finally {
      if (current()) setSessionsLoaded(true);
    }
  }, [applySessionHistory, showError]);

  useEffect(() => {
    setArchiveMeta(null);
    if (workspacesLoading || workspaceLoadFailed) return;
    historyScope.current = { workspaces, workspaceId: activeWorkspace?.id };
    void reloadArchiveData();
    return () => {
      historyScope.current = null;
    };
  }, [reloadArchiveData, workspaces, activeWorkspace?.id, workspacesLoading, workspaceLoadFailed]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listen<number>("sessions-auto-archived", () => {
      if (!cancelled) {
        void reloadArchiveData();
      }
    })
      .then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [reloadArchiveData]);

  const allSessions = useMemo(() => {
    return sortSessionsByTimestamp(session.sessions);
  }, [session.sessions]);
  const activityBySession = deriveSessionActivity(allSessions, {
    activeSessionId: session.activeSessionId,
    currentTurn: session.currentTurn,
    liveTurnsBySession: session.liveTurnsBySession,
    statusBySession: session.statusBySession,
    streamingSessionIds: session.streamingSessionIds,
    unreadSessionIds: session.unreadSessionIds,
    runStartedAtBySession: session.runStartedAtBySession,
  });
  const needsYouCount = allSessions.filter((item) => activityBySession[item.id]?.needsYou).length;
  const nextNeedsYouCandidate = nextSessionNeedingYou(
    railOrderRef.current,
    activityBySession,
    session.activeSessionId
  );
  // The reported order lags a commit behind; drop a session that left the list
  // and hand the jump the current session object, not the stale copy.
  const nextNeedsYouSession =
    allSessions.find((item) => item.id === nextNeedsYouCandidate?.id) ?? null;

  const handleSwitchWorkspace = useCallback(
    (ws: Workspace) => {
      if (creatingTaskRef.current || archiveBatchInFlightRef.current) return false;
      // Control plane: workspace switches never block on streams. In-flight
      // turns keep running against their captured workspace context.
      void switchWorkspace(ws.id).then((ok) => {
        if (!ok) showError("Unable to switch workspace.");
      });
      return true;
    },
    [switchWorkspace, showError]
  );

  const ensureSessionWorkspaceActive = useCallback(
    async (target: Session, currentWorkspaceId?: string | null) => {
      const activeId =
        currentWorkspaceId === undefined ? (activeWorkspace?.id ?? null) : currentWorkspaceId;
      if (!target.workspaceId || target.workspaceId === activeId) return true;
      return switchWorkspace(target.workspaceId);
    },
    [activeWorkspace?.id, switchWorkspace]
  );

  const runGroupedSessionBatch = useCallback(
    async (
      targets: Session[],
      runGroup: (group: Session[]) => Promise<SessionBatchOutcome>,
      initialFailures: SessionBatchFailure[] = []
    ): Promise<SessionBatchOutcome> => {
      const outcome: SessionBatchOutcome = {
        successCount: 0,
        succeededIds: [],
        failures: [...initialFailures],
      };
      let currentWorkspaceId = activeWorkspace?.id ?? null;
      for (const group of groupSessionsByWorkspace(targets)) {
        const first = group[0];
        if (!first) continue;
        if (!(await ensureSessionWorkspaceActive(first, currentWorkspaceId))) {
          currentWorkspaceId = null;
          for (const item of group) {
            outcome.failures.push({ id: item.id, reason: "could not switch workspace" });
          }
          continue;
        }
        if (first.workspaceId) currentWorkspaceId = first.workspaceId;
        try {
          mergeBatchOutcome(outcome, await runGroup(group));
        } catch (error) {
          const reason = batchErrorReason(error);
          for (const item of group) {
            outcome.failures.push({ id: item.id, reason });
          }
        }
      }
      return outcome;
    },
    [activeWorkspace?.id, ensureSessionWorkspaceActive]
  );

  const runExclusiveArchiveBatch = useCallback(
    async (operation: () => Promise<void>) => {
      if (
        archiveBatchInFlightRef.current ||
        creatingTaskRef.current ||
        workspacesLoading ||
        workspaceLoadFailed
      )
        return;
      archiveBatchInFlightRef.current = true;
      setArchiveBatchInFlight(true);
      try {
        await operation();
      } catch (error) {
        showError(`Archive action failed: ${batchErrorReason(error)}`);
      } finally {
        await reloadArchiveData();
        archiveBatchInFlightRef.current = false;
        setArchiveBatchInFlight(false);
      }
    },
    [reloadArchiveData, showError, workspacesLoading, workspaceLoadFailed]
  );

  const handleArchiveSessions = useCallback(
    async (targets: Session[]) => {
      if (targets.length === 0) return;
      await runExclusiveArchiveBatch(async () => {
        const running = new Set(session.streamingSessionIds);
        const runnableTargets = targets.filter((target) => !running.has(target.id));
        const blockedFailures = targets
          .filter((target) => running.has(target.id))
          .map((target) => ({ id: target.id, reason: "session is running" }));
        const outcome = await runGroupedSessionBatch(
          runnableTargets,
          async (group) =>
            archiveBatchOutcome(
              await invoke<ArchiveSessionsBatchResult | BackendArchivedSessionRecord[]>(
                "archive_sessions",
                { sessionIds: group.map((item) => item.id) }
              )
            ),
          blockedFailures
        );
        if (session.activeSessionId && outcome.succeededIds.includes(session.activeSessionId)) {
          session.handleNewSession();
        }
        if (outcome.failures.length > 0) {
          showError(formatBatchFailureMessage("Archived", outcome, targets));
        } else {
          showSuccess(
            targets.length === 1
              ? "Session archived."
              : `${formatCount(targets.length)} sessions archived.`
          );
        }
      });
    },
    [runExclusiveArchiveBatch, runGroupedSessionBatch, session, showError, showSuccess]
  );

  const handleRestoreArchivedSessions = useCallback(
    async (targets: Session[]) => {
      if (targets.length === 0) return;
      await runExclusiveArchiveBatch(async () => {
        const outcome = await runGroupedSessionBatch(targets, async (group) =>
          restoreBatchOutcome(
            await invoke<RestoreArchivedSessionsBatchResult | BackendSessionRecord[]>(
              "restore_archived_sessions",
              { sessionIds: group.map((item) => item.id) }
            )
          )
        );
        if (outcome.failures.length > 0) {
          showError(formatBatchFailureMessage("Restored", outcome, targets));
        } else {
          showSuccess(
            targets.length === 1
              ? "Session restored."
              : `${formatCount(targets.length)} sessions restored.`
          );
        }
      });
    },
    [runExclusiveArchiveBatch, runGroupedSessionBatch, showError, showSuccess]
  );

  const handleDeleteArchivedSessions = useCallback(
    async (targets: Session[]) => {
      if (targets.length === 0) return;
      const label =
        targets.length === 1
          ? `"${targets[0]?.title || "Untitled"}"`
          : `${formatCount(targets.length)} sessions`;
      if (!window.confirm(`Delete archived ${label} permanently?`)) return;

      await runExclusiveArchiveBatch(async () => {
        const outcome = await runGroupedSessionBatch(targets, async (group) =>
          deleteBatchOutcome(
            await invoke<DeleteArchivedSessionsBatchResult | number>("delete_archived_sessions", {
              sessionIds: group.map((item) => item.id),
            })
          )
        );
        if (outcome.failures.length > 0) {
          showError(formatBatchFailureMessage("Deleted", outcome, targets));
        } else {
          showSuccess(
            targets.length === 1
              ? "Archived session deleted."
              : `${formatCount(targets.length)} archived sessions deleted.`
          );
        }
      });
    },
    [runExclusiveArchiveBatch, runGroupedSessionBatch, showError, showSuccess]
  );

  const handleExportArchivedSessions = useCallback(
    async (targets: Session[]) => {
      if (targets.length === 0) return;
      await runExclusiveArchiveBatch(async () => {
        try {
          const exportedPayloads: string[] = [];
          // Loop-local tracking mirrors runGroupedSessionBatch: the
          // render-captured active workspace goes stale after the first
          // switch, so later groups must compare against where the loop
          // actually is.
          let currentWorkspaceId = activeWorkspace?.id ?? null;
          for (const group of groupSessionsByWorkspace(targets)) {
            const first = group[0];
            if (!first || !(await ensureSessionWorkspaceActive(first, currentWorkspaceId))) {
              if (first) showError("Unable to switch workspace for this session.");
              return;
            }
            if (first.workspaceId) currentWorkspaceId = first.workspaceId;
            exportedPayloads.push(
              await invoke<string>("export_archived_sessions", {
                sessionIds: group.map((item) => item.id),
              })
            );
          }
          const clipboardPayload =
            exportedPayloads.length === 1
              ? exportedPayloads[0]
              : JSON.stringify(
                  {
                    version: 1,
                    exported_at: new Date().toISOString(),
                    sessions: exportedPayloads.flatMap(
                      (payload) => JSON.parse(payload).sessions ?? []
                    ),
                  },
                  null,
                  2
                );
          await navigator.clipboard.writeText(clipboardPayload);
          showSuccess(
            targets.length === 1
              ? "Archive export copied."
              : `${formatCount(targets.length)} archive exports copied.`
          );
        } catch (e) {
          showError(`Failed to export archive: ${e}`);
        }
      });
    },
    [
      activeWorkspace?.id,
      ensureSessionWorkspaceActive,
      runExclusiveArchiveBatch,
      showError,
      showSuccess,
    ]
  );

  const handleImportArchivedSessions = useCallback(
    async (payload: string) => {
      if (!payload.trim()) return;
      // runExclusiveArchiveBatch reloads archive data in its finally block.
      await runExclusiveArchiveBatch(async () => {
        try {
          await invoke<BackendArchivedSessionRecord[]>("import_archived_sessions", {
            payload,
            workspaceId: activeWorkspace?.id ?? null,
          });
          showSuccess("Archive import complete.");
        } catch (e) {
          showError(`Failed to import archive: ${e}`);
        }
      });
    },
    [activeWorkspace?.id, runExclusiveArchiveBatch, showError, showSuccess]
  );

  const handleDeleteExpiredArchivedSessions = useCallback(async () => {
    if (!archiveStats || archiveStats.expired_count === 0) return;
    if (
      !window.confirm(`Delete ${archiveStats.expired_count} expired archived sessions permanently?`)
    )
      return;

    await runExclusiveArchiveBatch(async () => {
      try {
        await invoke<number>("delete_expired_archived_sessions", {
          workspaceId: activeWorkspace?.id ?? null,
        });
        showSuccess("Expired archived sessions deleted.");
      } catch (e) {
        showError(`Failed to delete expired archives: ${e}`);
      }
    });
  }, [activeWorkspace?.id, archiveStats, runExclusiveArchiveBatch, showError, showSuccess]);

  const handleArchivePolicyChange = useCallback(
    async (workspaceId: string | null, retentionDays: number, autoArchiveHours: number) => {
      setArchivePolicySaving(true);
      try {
        await invoke<ArchivePolicy>("set_archive_policy", {
          workspaceId,
          retentionDays,
          autoArchiveHours,
        });
        await reloadArchiveData();
        showSuccess("Archive policy updated.");
      } catch (e) {
        showError(`Failed to update archive policy: ${e}`);
      } finally {
        setArchivePolicySaving(false);
      }
    },
    [reloadArchiveData, showError, showSuccess]
  );

  const handleClearWorkspaceArchivePolicy = useCallback(async () => {
    if (!activeWorkspace?.id) return;
    setArchivePolicySaving(true);
    try {
      await invoke<ArchivePolicy>("clear_workspace_archive_policy", {
        workspaceId: activeWorkspace.id,
      });
      await reloadArchiveData();
      showSuccess("Workspace archive policy cleared.");
    } catch (e) {
      showError(`Failed to clear workspace policy: ${e}`);
    } finally {
      setArchivePolicySaving(false);
    }
  }, [activeWorkspace?.id, reloadArchiveData, showError, showSuccess]);

  const handleRunArchiveMaintenance = useCallback(async () => {
    if (!currentMeta) return;
    setArchivePolicySaving(true);
    try {
      await runExclusiveArchiveBatch(async () => {
        try {
          await invoke("run_archive_maintenance", {
            workspaceId: currentMeta.workspaceId ?? null,
          });
          showSuccess("Archive cleanup complete.");
        } catch (e) {
          showError(`Archive cleanup failed: ${e}`);
        }
      });
    } finally {
      setArchivePolicySaving(false);
    }
  }, [currentMeta, runExclusiveArchiveBatch, showError, showSuccess]);

  const activeSession = session.sessions.find((s) => s.id === session.activeSessionId);
  const failedHistory = session.failedHistorySession;
  const actionsDisabled =
    workspacesLoading ||
    workspaceLoadFailed ||
    session.isStreaming ||
    Boolean(activeSession && savingAgents.has(activeSession.id)) ||
    session.messageActionsPending ||
    session.historyLoading ||
    Boolean(failedHistory);
  const activeSessionId = activeSession?.id;
  const activeSessionProvider = activeSession?.provider;
  const activeSessionModel = activeSession?.model;
  const activeSessionVariant = activeSession?.variant ?? null;
  activeSessionRef.current = activeSession;
  const sessionTitleUpdateChainRef = useRef<Promise<void> | null>(null);
  const sessionTitle = activeSession?.title || "New session";
  const selectedModelId = selectedModel
    ? modelOptionId(selectedModel.provider, selectedModel.model)
    : "";
  const currentModelName =
    models.find(
      (model) =>
        selectedModel &&
        model.model === selectedModel.model &&
        model.provider.toLowerCase() === selectedModel.provider.toLowerCase()
    )?.name ||
    selectedModel?.model ||
    "No model";
  const noModels = noModelCopy(availabilitySnapshot);
  const surfaceTrapOpen = trappedSurface !== null || (compactLayout && !taskRailCollapsed);
  const modalSurfaceOpen = commandPaletteOpen || settingsOpen || workspaceSwitcherOpen;

  useSessionShortcuts({
    getOrder: () => railOrderRef.current,
    activity: activityBySession,
    activeSessionId: overviewOpen ? null : session.activeSessionId,
    paused: modalSurfaceOpen || surfaceTrapOpen || skillOptOpen || creatingTask,
    onSelect: selectTask,
    onNewSession: newTask,
  });

  useEffect(() => {
    if (!activeSessionId || !activeSessionProvider || !activeSessionModel) return;
    setSelectedModel({
      provider: activeSessionProvider,
      model: activeSessionModel,
      variant: activeSessionVariant,
    });
  }, [
    activeSessionId,
    activeSessionProvider,
    activeSessionModel,
    activeSessionVariant,
    setSelectedModel,
  ]);

  // Restore the workspace's last used model for the draft view. Writes happen
  // where a model is actually used (picker selection, task creation, sending)
  // — never here, or the write would clobber the memory before this read.
  const restoredWorkspaceRef = useRef<string | null>(null);
  useEffect(() => {
    if (activeSessionId) {
      restoredWorkspaceRef.current = null;
      return;
    }
    const workspaceId = activeWorkspace?.id;
    if (!workspaceId || models.length === 0) return;
    if (restoredWorkspaceRef.current === workspaceId) return;
    restoredWorkspaceRef.current = workspaceId;
    const resolved = resolveWorkspaceLastModel(getWorkspaceLastModel(workspaceId), models);
    if (resolved && !sameModelSelection(selectedModelRef.current, resolved)) {
      setSelectedModel(resolved);
      selectedModelRef.current = resolved;
    }
  }, [activeSessionId, activeWorkspace?.id, models, setSelectedModel]);

  const rollbackOptimisticModelSelection = useCallback(
    (
      sessionId: string,
      optimistic: ModelSelectionSnapshot,
      previous: ModelSelectionSnapshot,
      previousSelection: ModelSelectionSnapshot
    ) => {
      const latestActiveSession = activeSessionRef.current;
      if (
        latestActiveSession?.id !== sessionId ||
        !sameModelSelection(latestActiveSession, optimistic) ||
        !sameModelSelection(selectedModelRef.current, optimistic)
      ) {
        return;
      }

      const restoredSelection = {
        provider: previousSelection.provider,
        model: previousSelection.model,
        variant: previousSelection.variant ?? null,
      };
      setSessions((prev) =>
        prev.map((item) =>
          item.id === sessionId && sameModelSelection(item, optimistic)
            ? {
                ...item,
                provider: previous.provider,
                model: previous.model,
                variant: previous.variant ?? null,
              }
            : item
        )
      );
      setSelectedModel((current) =>
        sameModelSelection(current, optimistic) ? restoredSelection : current
      );
      const rollbackWorkspaceId = latestActiveSession.workspaceId ?? activeWorkspaceIdRef.current;
      if (rollbackWorkspaceId) {
        saveWorkspaceLastModel(rollbackWorkspaceId, restoredSelection);
      }
    },
    [setSelectedModel]
  );

  const applyModelSelection = useCallback(
    (modelId: string) => {
      const match = models.find((m) => m.id === modelId);
      if (!match) return;
      const next = {
        provider: match.provider,
        model: match.model,
        variant: null,
      };
      const previousSelection = selectedModel ?? next;
      setSelectedModel(next);
      selectedModelRef.current = next;
      const workspaceId = activeSession?.workspaceId ?? activeWorkspace?.id;
      if (workspaceId) saveWorkspaceLastModel(workspaceId, next);

      if (!activeSession || session.isStreaming) return;

      const previous = {
        provider: activeSession.provider,
        model: activeSession.model,
        variant: activeSession.variant ?? null,
      };
      setSessions((prev) =>
        prev.map((item) =>
          item.id === activeSession.id
            ? { ...item, provider: next.provider, model: next.model, variant: next.variant }
            : item
        )
      );
      activeSessionRef.current = {
        ...activeSession,
        provider: next.provider,
        model: next.model,
        variant: next.variant,
      };

      if (!activeSession.backendCreated) return;

      void invoke("update_session_model_selection", {
        sessionId: activeSession.id,
        provider: next.provider,
        model: next.model,
        variant: next.variant,
      }).catch((error) => {
        rollbackOptimisticModelSelection(activeSession.id, next, previous, previousSelection);
        showError(`Failed to update session model: ${error}`);
      });
    },
    [
      activeSession,
      activeWorkspace?.id,
      models,
      rollbackOptimisticModelSelection,
      selectedModel,
      session.isStreaming,
      setSelectedModel,
      showError,
    ]
  );

  const applyVariantSelection = useCallback(
    (variant: string | null) => {
      if (!selectedModel) return;
      const next = { ...selectedModel, variant };
      const previousSelection = selectedModel;
      setSelectedModel(next);
      selectedModelRef.current = next;
      const variantWorkspaceId = activeSession?.workspaceId ?? activeWorkspace?.id;
      if (variantWorkspaceId) saveWorkspaceLastModel(variantWorkspaceId, next);

      if (!activeSession || session.isStreaming) return;

      const previous = {
        provider: activeSession.provider,
        model: activeSession.model,
        variant: activeSession.variant ?? null,
      };
      setSessions((prev) =>
        prev.map((item) => (item.id === activeSession.id ? { ...item, variant } : item))
      );
      activeSessionRef.current = { ...activeSession, variant };

      if (!activeSession.backendCreated) return;

      void invoke("update_session_model_selection", {
        sessionId: activeSession.id,
        provider: selectedModel.provider,
        model: selectedModel.model,
        variant,
      }).catch((error) => {
        rollbackOptimisticModelSelection(activeSession.id, next, previous, previousSelection);
        showError(`Failed to update session model: ${error}`);
      });
    },
    [
      activeSession,
      activeWorkspace?.id,
      rollbackOptimisticModelSelection,
      selectedModel,
      session.isStreaming,
      setSelectedModel,
      showError,
    ]
  );

  const closeSessionDrawer = useCallback(() => {
    setSessionDrawerOpen(false);
  }, []);

  const handleSessionTitleChange = useCallback(
    async (title: string) => {
      const current = activeSessionRef.current;
      if (!current) return;

      const previous = current.title;
      setSessions((prev) =>
        prev.map((item) => (item.id === current.id ? { ...item, title } : item))
      );
      activeSessionRef.current = { ...current, title };

      if (!current.backendCreated) return;

      const persistTitle = async () => {
        try {
          await invoke<void>("update_session_title", { sessionId: current.id, title });
        } catch (e) {
          // Only roll back if the session still shows the title this request
          // submitted. A newer rename may have superseded it (or already
          // persisted); blindly restoring `previous` would clobber that newer
          // title and leave the UI out of sync with the database. Mirrors the
          // model-selection rollback guard above.
          const latest = activeSessionRef.current;
          if (latest?.id === current.id && latest.title === title) {
            setSessions((prev) =>
              prev.map((item) =>
                item.id === current.id && item.title === title ? { ...item, title: previous } : item
              )
            );
            activeSessionRef.current = { ...latest, title: previous };
          }
          showError(`Failed to rename session: ${e}`);
        }
      };
      const previousUpdate = sessionTitleUpdateChainRef.current ?? Promise.resolve();
      sessionTitleUpdateChainRef.current = previousUpdate.then(persistTitle, persistTitle);
    },
    [showError]
  );

  const toggleSessionDrawer = useCallback(() => {
    if (creatingTaskRef.current) return;
    setSessionDrawerOpen((open) => !open);
  }, []);

  const toggleTaskRail = useCallback(() => {
    setTaskRailCollapsed((collapsed) => !collapsed);
  }, []);

  const openHistoryDrawer = useCallback(() => {
    if (creatingTaskRef.current) return;
    setShowArchivedSessions(true);
    setSessionDrawerOpen(true);
  }, []);

  useEffect(() => {
    const target = chatColumnRef.current as (HTMLDivElement & { inert?: boolean }) | null;
    if (!target) return;
    target.inert = surfaceTrapOpen;
    return () => {
      target.inert = false;
    };
  }, [surfaceTrapOpen]);

  useEffect(() => {
    document.documentElement.dataset.theme = resolvedTheme;
    document.documentElement.dataset.themePreference = themePreference;
    document.documentElement.style.colorScheme = resolvedTheme;

    const themeColors = {
      dark: "oklch(0.22174 0.00772 95.41)",
      light: "oklch(0.99366 0.00945 93.57)",
    } as const;
    const activeColor = themeColors[resolvedTheme];
    const darkMeta = document.querySelector<HTMLMetaElement>(
      'meta[name="theme-color"][media*="dark"]'
    );
    const lightMeta = document.querySelector<HTMLMetaElement>(
      'meta[name="theme-color"][media*="light"]'
    );
    if (darkMeta) {
      darkMeta.content = themePreference === "system" ? themeColors.dark : activeColor;
    }
    if (lightMeta) {
      lightMeta.content = themePreference === "system" ? themeColors.light : activeColor;
    }
  }, [resolvedTheme, themePreference]);

  useEffect(() => {
    commandPaletteOpenRef.current = commandPaletteOpen;
  }, [commandPaletteOpen]);

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key.toLowerCase() !== "k" || (!event.metaKey && !event.ctrlKey)) return;
      if (creatingTaskRef.current) return;

      event.preventDefault();
      if (commandPaletteOpenRef.current) return;
      commandPaletteRestoreRef.current =
        document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setCommandPaletteOpen(true);
    };

    document.addEventListener("keydown", handleKeyDown);
    return () => document.removeEventListener("keydown", handleKeyDown);
  }, []);

  return (
    <div
      className="app-shell"
      data-theme={resolvedTheme}
      data-theme-preference={themePreference}
      data-view={overviewOpen ? "overview" : "conversation"}
      data-rail-collapsed={taskRailCollapsed ? "true" : "false"}
    >
      <TopBar
        workspace={activeWorkspace ?? { id: "", name: "No workspace", path: "", sessionCount: 0 }}
        workspaceLoading={workspacesLoading && !activeWorkspace}
        gitContext={gitContext}
        sessionTitle={sessionTitle}
        onSessionTitleChange={handleSessionTitleChange}
        model={currentModelName}
        status={session.status}
        autonomyMode={autonomyMode}
        onToggleAutonomy={() => setAutonomyMode(autonomyMode === "auto" ? "ask" : "auto")}
        allowedRuleCount={autonomyPolicy.allowed_patterns.length}
        runningTaskCount={session.streamingSessionIds.length}
        showWorkspaceSwitch={taskRailCollapsed}
        needsYouCount={needsYouCount}
        onWorkspaceSwitch={() => {
          if (creatingTaskRef.current) return;
          setWorkspaceSwitcherOpen(true);
        }}
        onToggleSessions={toggleTaskRail}
        onOpenSettings={openSettings}
        sessionsOpen={!taskRailCollapsed}
        sessionToggleRef={sessionToggleRef}
        overviewOpen={overviewOpen}
        onOpenOverview={openOverview}
        taskSetupOpen={!overviewOpen && !session.activeSessionId}
        onOpenCommandPalette={() => setCommandPaletteOpen(true)}
      />
      <div
        className="app-layout"
        data-session-drawer-open={sessionDrawerOpen ? "true" : "false"}
        data-task-rail-collapsed={taskRailCollapsed ? "true" : "false"}
      >
        <TaskRail
          // Remount on collapse so a hidden rail keeps no stale search or
          // pointer-held layout; shortcuts then follow the full order.
          key={taskRailCollapsed ? "collapsed" : "open"}
          sessions={allSessions}
          activeSessionId={session.activeSessionId}
          activityBySession={activityBySession}
          workspaces={workspaces}
          workspaceNames={workspaceNames}
          activeWorkspaceId={activeWorkspace?.id}
          onSelect={selectTask}
          onPrefetchSession={session.prefetchSession}
          onNewTask={newTask}
          onWorkspaceSwitch={() => {
            if (creatingTaskRef.current) return;
            setWorkspaceSwitcherOpen(true);
          }}
          onOpenOverview={openOverview}
          overviewOpen={overviewOpen}
          liveTurnsBySession={liveTurns}
          trapFocus={
            compactLayout &&
            !taskRailCollapsed &&
            !modalSurfaceOpen &&
            !sessionDrawerOpen &&
            !skillOptOpen
          }
          onClose={closeTaskRail}
          onOpenHistory={openHistoryDrawer}
          onDisplayedOrderChange={(order) => {
            railOrderRef.current = order;
          }}
          collapsed={taskRailCollapsed}
        />
        {!taskRailCollapsed && (
          <button
            type="button"
            tabIndex={-1}
            className="task-rail-scrim"
            aria-label="Close task navigation"
            onClick={closeTaskRail}
          />
        )}
        <div
          className="app-workspace"
          ref={chatColumnRef}
          aria-hidden={surfaceTrapOpen ? "true" : undefined}
        >
          <div className="task-detail">
            {overviewOpen ? (
              <CommandCenter
                sessions={allSessions}
                activityBySession={activityBySession}
                liveTurnsBySession={liveTurns}
                workspaces={workspaces}
                loading={workspacesLoading || (!sessionsLoaded && !workspaceLoadFailed)}
                onSelect={selectTask}
                onPrefetchSession={session.prefetchSession}
                onNewTask={newTask}
                onManageWorkspaces={() => setWorkspaceSwitcherOpen(true)}
              />
            ) : !session.activeSessionId ? (
              <NewTaskForm
                workspaces={workspaces}
                activeWorkspaceId={activeWorkspace?.id}
                hasModel={models.length > 0 && selectedModel !== null}
                onContinue={startTask}
                onCancel={openOverview}
                onAddWorkspace={handleAddWorkspace}
                onOpenSettings={() => openSettings("models")}
                creating={creatingTask}
                error={taskCreationError}
              />
            ) : (
              <ChatView
                messages={session.messages}
                workspacePath={activeWorkspace?.path ?? ""}
                isThinking={session.isThinking}
                currentTurn={session.currentTurn}
                onResolveApproval={handleResolveApproval}
                onRetry={session.retryMessage}
                onFork={session.forkMessage}
                actionsDisabled={actionsDisabled}
                historyLoading={session.historyLoading}
                onRetryHistory={
                  failedHistory ? () => selectTask(activeSession ?? failedHistory) : undefined
                }
                hasMoreHistory={session.hasMoreHistory}
                earlierHistoryLoading={session.earlierHistoryLoading}
                onLoadEarlier={session.loadEarlierMessages}
              />
            )}
            {!overviewOpen && session.activeSessionId && (
              <InputBar
                models={models}
                selectedModel={selectedModelId}
                selectedVariant={selectedModel?.variant ?? null}
                modelPreferences={modelPreferences}
                onModelChange={applyModelSelection}
                onVariantChange={applyVariantSelection}
                agents={agents}
                selectedAgentId={activeSession?.agentId}
                onAgentChange={handleAgentChange}
                onReloadAgents={reloadAgents}
                onSend={(message, skill, delegatedAgent) => {
                  setOverviewOpen(false);
                  session.handleSend(message, skill, delegatedAgent);
                }}
                onCancelStream={() => void session.cancelStream()}
                isStreaming={session.isStreaming}
                disabled={actionsDisabled || models.length === 0}
                unavailableMessage={models.length === 0 ? noModels.title : "Connecting..."}
                unavailableDetail={noModels.detail}
                unavailableActionLabel={noModels.actionLabel}
                onUnavailableAction={() => openSettings("models")}
                workspacePath={activeWorkspace?.path}
              />
            )}
          </div>
          {!overviewOpen && (
            <LiveTaskMonitor
              sessions={allSessions}
              activityBySession={activityBySession}
              liveTurnsBySession={liveTurns}
              workspaces={workspaces}
              activeSessionId={session.activeSessionId}
              onSelect={selectTask}
              onPrefetchSession={session.prefetchSession}
              onNewTask={newTask}
              onManageWorkspaces={() => setWorkspaceSwitcherOpen(true)}
            />
          )}
        </div>
      </div>
      <SessionDrawer
        sessions={allSessions}
        archivedSessions={archivedSessions}
        activeSessionId={session.activeSessionId ?? undefined}
        workspaceNames={workspaceNames}
        activeWorkspaceId={activeWorkspace?.id}
        showArchived={showArchivedSessions}
        onShowArchivedChange={setShowArchivedSessions}
        archiveStats={archiveStats}
        onSelect={(s) => {
          selectTask(s);
          closeSessionDrawer();
        }}
        onPrefetchSession={session.prefetchSession}
        onArchiveSessions={(items) => {
          void handleArchiveSessions(items);
        }}
        onRestoreArchivedSessions={(items) => {
          void handleRestoreArchivedSessions(items);
        }}
        onDeleteArchivedSessions={(items) => {
          void handleDeleteArchivedSessions(items);
        }}
        onExportArchivedSessions={(items) => {
          void handleExportArchivedSessions(items);
        }}
        onImportArchivedSessions={(payload) => {
          void handleImportArchivedSessions(payload);
        }}
        onDeleteExpiredArchivedSessions={() => {
          void handleDeleteExpiredArchivedSessions();
        }}
        archiveActionsDisabled={archiveBatchInFlight || workspacesLoading || workspaceLoadFailed}
        onNewSession={() => {
          newTask();
          closeSessionDrawer();
        }}
        onClose={closeSessionDrawer}
        open={sessionDrawerOpen}
        triggerRef={sessionToggleRef}
        trapPaused={modalSurfaceOpen || trappedSurface !== "sessions"}
      />
      {workspaceSwitcherOpen && (
        <WorkspaceSwitcher
          workspaces={workspaces}
          activeWorkspaceId={activeWorkspace?.id ?? ""}
          onSelect={handleSwitchWorkspace}
          onAdd={() => {
            void handleAddWorkspace();
          }}
          onRemove={(id) => {
            if (creatingTaskRef.current || archiveBatchInFlightRef.current) return;
            void removeWorkspace(id).then((ok) => {
              if (!ok) showError("Unable to remove workspace.");
            });
          }}
          onClose={() => setWorkspaceSwitcherOpen(false)}
          loading={workspacesLoading}
          onRetry={workspaceLoadFailed ? refreshWorkspaces : undefined}
          trapPaused={commandPaletteOpen || settingsOpen}
        />
      )}
      <SettingsModal
        open={settingsOpen}
        onClose={() => setSettingsOpen(false)}
        providers={providers}
        onProvidersChange={setProviders}
        onRefreshAvailability={refreshModelAvailability}
        isRefreshingModels={isRefreshingModels}
        initialTab={settingsInitialTab}
        themePreference={themePreference}
        onThemePreferenceChange={setThemePreference}
        archivePolicy={currentMeta?.globalPolicy ?? null}
        workspaceArchivePolicy={currentMeta?.scopedPolicy ?? null}
        archiveStats={archiveStats}
        activeWorkspaceName={activeWorkspace?.name}
        onArchivePolicyChange={handleArchivePolicyChange}
        onClearWorkspaceArchivePolicy={handleClearWorkspaceArchivePolicy}
        onRunArchiveMaintenance={
          currentMeta && !archiveBatchInFlight ? handleRunArchiveMaintenance : undefined
        }
        archivePolicySaving={archivePolicySaving}
      />
      <CommandPalette
        open={commandPaletteOpen}
        sessions={allSessions}
        activeSessionId={session.activeSessionId}
        workspace={activeWorkspace}
        models={models}
        hiddenModelIds={modelPreferences.hidden}
        selectedModelId={selectedModelId}
        selectedVariant={selectedModel?.variant ?? null}
        workspaceNames={workspaceNames}
        onClose={() => setCommandPaletteOpen(false)}
        onSelectSession={(s) => {
          selectTask(s);
        }}
        onNewSession={() => {
          newTask();
        }}
        onOpenSettings={openSettings}
        onOpenWorkspaceSwitcher={() => {
          setWorkspaceSwitcherOpen(true);
        }}
        onToggleSessions={toggleSessionDrawer}
        onSelectModel={(modelId) => {
          applyModelSelection(modelId);
        }}
        onVariantChange={applyVariantSelection}
        recentWorkspaces={workspaces}
        onSelectWorkspace={handleSwitchWorkspace}
        onOpenSkillOpt={() => setSkillOptOpen(true)}
        onOpenBountyFindings={() => setFindingsOpen(true)}
        restoreFocusRef={commandPaletteRestoreRef}
        activityBySession={activityBySession}
        needsYouCount={needsYouCount}
        onJumpToNextNeedsYou={
          nextNeedsYouSession
            ? () => {
                selectTask(nextNeedsYouSession);
              }
            : undefined
        }
      />
      {skillOptOpen && (
        <SkillOptPanel
          workspacePath={activeWorkspace?.path ?? ""}
          provider={selectedModel?.provider ?? ""}
          model={selectedModel?.model ?? ""}
          variant={selectedModel?.variant ?? null}
          onClose={() => setSkillOptOpen(false)}
        />
      )}
      {findingsOpen && <BountyFindingsPanel onClose={() => setFindingsOpen(false)} />}
      <ToastContainer toasts={toasts} onDismiss={dismissToast} />
    </div>
  );
}

export function AppShell() {
  return (
    <AutonomyPolicyProvider>
      <AppShellContent />
    </AutonomyPolicyProvider>
  );
}
