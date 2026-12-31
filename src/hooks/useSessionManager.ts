import { invoke } from "@tauri-apps/api/core";
import {
  type Dispatch,
  type SetStateAction,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { updateMessageById } from "../subagentActivity";
import type {
  AgentStatus,
  ApprovalDecision,
  CurrentTurn,
  Message,
  ModelOption,
  Session,
  TurnBlock,
} from "../types";
import {
  isBackendStreamError,
  type ModelVariantWarningPayload,
  useChatStream,
} from "./useChatStream";
import { resolveWorkspaceLastModel, type SelectedModel } from "./useModelAvailability";
import { useModelSelection } from "./useModelSelection";

export interface SessionManagerStreamOptions {
  provider: string;
  prompt: string;
  image?: string;
  model: string;
  variant?: string | null;
  sessionId: string | null;
  /** Frontend Session.id used for stream event routing; differs from the
   * backend sessionId for local-only sessions. */
  runSessionId?: string | null;
  invokedSkill?: { name: string; args?: string } | null;
  agentId?: string | null;
  delegatedAgent?: { name: string; task: string } | null;
}

export interface SessionManagerErrorAction {
  label: string;
  onClick: () => void;
}

export interface UseSessionManagerParams {
  models: ModelOption[];
  selectedModel: SelectedModel | null;
  sessions: Session[];
  onSessionsChange: Dispatch<SetStateAction<Session[]>>;
  activeWorkspaceId?: string;
  workspaceChanging?: boolean;
  onSwitchWorkspace?: (workspaceId: string) => Promise<boolean>;
  onError?: (message: string, action?: SessionManagerErrorAction) => void;
  onSuccess?: (message: string) => void;
  onOpenSettings?: () => void;
  onModelVariantFallback?: (warning: ModelVariantWarningPayload) => void;
}

export interface UseSessionManagerResult {
  selection: ReturnType<typeof useModelSelection>;
  sessions: Session[];
  activeSessionId: string | null;
  messages: Message[];
  status: AgentStatus;
  currentTurn: CurrentTurn | null;
  isStreaming: boolean;
  isThinking: boolean;
  /** Sessions with an in-flight turn (control-plane running indicator). */
  streamingSessionIds: string[];
  /** Background sessions with a reply the user has not opened yet. */
  unreadSessionIds: string[];
  /** Live (unfinalized) turn per session, including background tasks. */
  liveTurnsBySession: Record<string, CurrentTurn | null>;
  /** Latest known status per session. */
  statusBySession: Record<string, AgentStatus>;
  /** Epoch ms when each streaming session's current run started. */
  runStartedAtBySession: Record<string, number>;
  /** The focused session's first transcript page is still loading. */
  historyLoading: boolean;
  /** Keep the retry target even if a concurrent list refresh drops its row. */
  failedHistorySession: Session | null;
  /** An earlier-history page is being prepended to the focused session. */
  earlierHistoryLoading: boolean;
  /** Whether the focused session has older transcript pages to load.
   * `undefined` for sessions that were never paged (drafts, local-only,
   * sessions created in this app lifetime). */
  hasMoreHistory: boolean | undefined;
  loadEarlierMessages: () => Promise<void>;
  /** Begins fetching a session's first transcript page on intent signals
   * (hover/focus) so the eventual select resolves instantly. */
  prefetchSession: (session: Session) => void;
  createTask: (
    title: string,
    workspaceId: string,
    modelOverride?: SelectedModel
  ) => Promise<Session>;
  messageActionsPending: boolean;
  retryMessage: (messageId: string) => Promise<void>;
  forkMessage: (messageId: string) => Promise<void>;
  handleSend: (
    message: string,
    invokedSkill?: { name: string; args?: string },
    delegatedAgent?: { name: string; task: string },
    image?: string
  ) => Promise<void>;
  handleSessionSelect: (session: Session) => Promise<void>;
  handleNewSession: () => void;
  resolveApproval: (id: string, decision: ApprovalDecision) => Promise<void>;
  cancelStream: () => Promise<void>;
  cancelStreamForSession: (sessionId: string | null) => Promise<void>;
}

function isRunningStatus(status: AgentStatus): boolean {
  return status === "thinking" || status === "acting";
}

/** Transcript entries loaded per fetch; older pages prepend on scroll-up. */
const HISTORY_PAGE_SIZE = 40;
const HISTORY_CACHE_LIMIT = 25;
type HistoryState = "ready" | "loading" | { failed: Session };

interface SessionTranscriptPage {
  id: string;
  display_transcript: string;
  transcript_start: number;
  transcript_total: number;
  user_turn_total: number;
}

interface TranscriptSnapshot {
  entryTotal: number;
  userTurnTotal: number;
}

function transcriptPageToMessages(
  sessionId: string,
  timestamp: Date,
  page: SessionTranscriptPage
): Message[] {
  const transcript = JSON.parse(page.display_transcript) as Array<{
    role: string;
    content: string;
    blocks?: TurnBlock[];
    error?: boolean;
    controlled_stop?: boolean;
    prompt_in_model_history?: boolean;
  }>;
  return transcript.map((msg, i) => {
    if (
      !["user", "assistant", "agent"].includes(msg.role) ||
      typeof msg.content !== "string" ||
      (msg.blocks != null && !Array.isArray(msg.blocks))
    ) {
      throw new Error("Invalid transcript message");
    }
    const role = msg.role === "user" ? ("user" as const) : ("agent" as const);
    const terminalFailure = msg.error === true || msg.controlled_stop === true;
    // Legacy assistant entries without `blocks` synthesize a single text
    // block. Terminal failure rows already carry their text in `error`; an
    // empty block list keeps that message from rendering twice.
    const blocks: TurnBlock[] | undefined =
      msg.blocks && msg.blocks.length > 0
        ? msg.blocks
        : terminalFailure
          ? []
          : role === "agent"
            ? [{ kind: "text", id: `text-0`, text: msg.content }]
            : undefined;
    return {
      id: `m-${sessionId}-${page.transcript_start + i}-${msg.role}`,
      role,
      content: msg.content,
      timestamp,
      transcriptIndex: page.transcript_start + i,
      error: terminalFailure ? msg.content : undefined,
      controlledStop: msg.controlled_stop === true ? true : undefined,
      promptInModelHistory: msg.prompt_in_model_history === true,
      blocks,
    };
  });
}

function snapshotFromTranscript(displayTranscript: string): TranscriptSnapshot | null {
  try {
    const entries = JSON.parse(displayTranscript) as Array<{ role?: string }>;
    if (!Array.isArray(entries)) return null;
    return {
      entryTotal: entries.length,
      userTurnTotal: entries.filter((entry) => entry.role === "user").length,
    };
  } catch {
    return null;
  }
}

function userEntryPositions(page: SessionTranscriptPage): number[] | null {
  try {
    const entries = JSON.parse(page.display_transcript) as Array<{ role?: string }>;
    if (!Array.isArray(entries)) return null;
    return entries.flatMap((entry, index) =>
      entry.role === "user" ? [page.transcript_start + index] : []
    );
  } catch {
    return null;
  }
}

/** Align rendered user rows as a suffix of transcript user turns. This avoids
 * counting rendered assistant rows, which can collapse several persisted
 * entries after tool iterations, and remains positional when prompts repeat. */
function resolvePromptTranscriptIndex(
  page: SessionTranscriptPage,
  messages: Message[],
  userIndex: number
): number | undefined {
  const positions = userEntryPositions(page);
  if (!positions) return undefined;
  const localUserIndexes = messages.flatMap((message, index) =>
    message.role === "user" ? [index] : []
  );
  const targetOrdinal = localUserIndexes.indexOf(userIndex);
  const suffixOffset = positions.length - localUserIndexes.length;
  if (targetOrdinal < 0 || suffixOffset < 0) return undefined;
  return positions[suffixOffset + targetOrdinal];
}

/** Fill live rows' positions from the nearest anchored persisted row. Rows
 * for a session that started empty in memory have no anchor, but their array
 * positions are already absolute transcript positions. */
function withInferredTranscriptIndices(messages: Message[]): Message[] {
  const anchored = messages.some((message) => message.transcriptIndex !== undefined);
  return messages.map((message, index) => {
    if (message.transcriptIndex !== undefined) return message;
    if (!anchored) return { ...message, transcriptIndex: index };
    for (let cursor = index - 1; cursor >= 0; cursor -= 1) {
      const anchor = messages[cursor].transcriptIndex;
      if (anchor !== undefined) {
        return { ...message, transcriptIndex: anchor + index - cursor };
      }
    }
    for (let cursor = index + 1; cursor < messages.length; cursor += 1) {
      const anchor = messages[cursor].transcriptIndex;
      if (anchor !== undefined) {
        const inferred = anchor - (cursor - index);
        return inferred >= 0 ? { ...message, transcriptIndex: inferred } : message;
      }
    }
    return message;
  });
}

function nextTranscriptIndex(messages: Message[]): number | undefined {
  if (messages.length === 0) return 0;
  const indexed = withInferredTranscriptIndices(messages);
  const last = indexed[indexed.length - 1].transcriptIndex;
  return last === undefined ? undefined : last + 1;
}

function absoluteUserTurnCount(
  messages: Message[],
  snapshot: TranscriptSnapshot | undefined
): number {
  const localUserTurns = messages.filter((message) => message.role === "user").length;
  if (!snapshot) return localUserTurns;
  const persistedPrefixUsers = messages.filter(
    (message) =>
      message.role === "user" &&
      message.transcriptIndex !== undefined &&
      message.transcriptIndex < snapshot.entryTotal
  ).length;
  // The snapshot's total already includes every persisted row in the loaded
  // window. Rows at or beyond its end are newer than that snapshot. Counting
  // only those newer rows avoids both window-relative undercounts and double
  // counting when a fetched page already contained a background completion.
  return snapshot.userTurnTotal + Math.max(0, localUserTurns - persistedPrefixUsers);
}

/** A draft has no run of its own, so it must not inherit the spinner of the
 * session that was focused before it. */
function draftStatus(current: AgentStatus): AgentStatus {
  return isRunningStatus(current) ? "connected" : current;
}

export function useSessionManager({
  models,
  selectedModel: startupModel,
  sessions,
  onSessionsChange,
  activeWorkspaceId,
  workspaceChanging,
  onSwitchWorkspace,
  onError,
  onSuccess,
  onOpenSettings,
  onModelVariantFallback,
}: UseSessionManagerParams): UseSessionManagerResult {
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [messages, setMessages] = useState<Message[]>([]);
  const [status, setStatus] = useState<AgentStatus>("idle");
  const [messageActionsPending, setMessageActionsPending] = useState(false);
  const messageActionPendingRef = useRef(false);
  // ponytail: unread state is session-memory only; persist read timestamps if it must survive restarts.
  const [unreadSessionIds, setUnreadSessionIds] = useState<string[]>([]);
  const [liveTurnsBySession, setLiveTurnsBySession] = useState<Record<string, CurrentTurn | null>>(
    {}
  );
  const [statusBySession, setStatusBySession] = useState<Record<string, AgentStatus>>({});
  const [runStartedAtBySession, setRunStartedAtBySession] = useState<Record<string, number>>({});
  const statusRef = useRef(status);
  statusRef.current = status;
  const sessionsRef = useRef(sessions);
  useEffect(() => {
    sessionsRef.current = sessions;
  }, [sessions]);
  const selectionVersion = useRef(0);
  const skipNextWorkspaceResetRef = useRef<string | null>(null);
  const pendingWorkspaceSwitchRef = useRef<string | null>(null);
  const pendingWorkspaceSwitchPromiseRef = useRef<Promise<boolean> | null>(null);
  const activeSessionIdRef = useRef<string | null>(activeSessionId);
  const [historyState, setHistoryState] = useState<HistoryState>("ready");
  const historyBlocked = useRef(false);
  const setHistory = useCallback((state: HistoryState) => {
    historyBlocked.current = state !== "ready";
    setHistoryState(state);
  }, []);
  // A live reply alone cannot replace a first page that never loaded.
  const incompleteHistory = useRef(new Set<string>());
  const [earlierHistoryLoading, setEarlierHistoryLoading] = useState(false);
  const earlierLoadingRef = useRef(false);
  /** In-flight/resolved first transcript pages, keyed by session. Lets hover
   * prefetch feed the same promise a later click awaits. */
  const historyCacheRef = useRef(
    new Map<string, Promise<{ page: SessionTranscriptPage; messages: Message[] }>>()
  );
  const [historyCursors, setHistoryCursors] = useState<Record<string, number>>({});
  const historyCursorsRef = useRef(historyCursors);
  historyCursorsRef.current = historyCursors;
  const transcriptSnapshotsRef = useRef<Record<string, TranscriptSnapshot>>({});

  const prevWorkspaceRef = useRef(activeWorkspaceId);

  useEffect(() => {
    activeSessionIdRef.current = activeSessionId;
  }, [activeSessionId]);

  // Control plane: workspace switches no longer wait for streams to finish.
  // Selecting a task from another project switches workspace and keeps every
  // in-flight turn running; the reset below only clears the draft view.
  useEffect(() => {
    const workspaceChanged = prevWorkspaceRef.current !== activeWorkspaceId;
    if (!workspaceChanged) return;

    prevWorkspaceRef.current = activeWorkspaceId;

    // If another workspace switch initiated by session selection is still in flight
    // towards a different target, do not reset the view — wait until the final target lands.
    if (
      pendingWorkspaceSwitchRef.current &&
      pendingWorkspaceSwitchRef.current !== activeWorkspaceId
    ) {
      return;
    }

    if (
      skipNextWorkspaceResetRef.current &&
      skipNextWorkspaceResetRef.current === activeWorkspaceId
    ) {
      skipNextWorkspaceResetRef.current = null;
      return;
    }

    skipNextWorkspaceResetRef.current = null;
    selectionVersion.current++;
    setActiveSessionId(null);
    activeSessionIdRef.current = null;
    setMessages([]);
    setHistory("ready");
    setStatus(draftStatus);
  }, [activeWorkspaceId, setHistory]);

  const handleModelVariantWarning = useCallback(
    (warning: ModelVariantWarningPayload) => {
      if (warning.kind !== "missing") return;
      onModelVariantFallback?.(warning);
      const sessionId = activeSessionIdRef.current;
      if (!sessionId) return;
      onSessionsChange((prev) =>
        prev.map((session) =>
          session.id === sessionId &&
          session.model === warning.model &&
          session.provider.toLowerCase() === warning.provider.toLowerCase() &&
          session.variant === warning.variant
            ? { ...session, variant: null }
            : session
        )
      );
    },
    [onModelVariantFallback, onSessionsChange]
  );

  const handleMessagesForSession = useCallback(
    (sessionId: string | null, updater: (prev: Message[]) => Message[]) => {
      const focused = activeSessionIdRef.current;
      if (sessionId === focused) {
        setMessages(updater);
        return;
      }
      // Background task completed while viewing another task: append to that
      // task's stored transcript so switching back shows the result.
      if (!sessionId) {
        setMessages(updater);
        return;
      }
      setUnreadSessionIds((prev) => (prev.includes(sessionId) ? prev : [...prev, sessionId]));
      // A prefetched transcript may now be missing this turn; the appended
      // messages are newer than any cached page.
      historyCacheRef.current.delete(sessionId);
      onSessionsChange((prev) =>
        prev.map((session) =>
          session.id === sessionId
            ? {
                ...session,
                messages: updater(session.messages),
                timestamp: new Date(),
              }
            : session
        )
      );
    },
    [onSessionsChange]
  );

  const handleMessageUpdateForSession = useCallback(
    (sessionId: string | null, messageId: string, update: (message: Message) => Message) => {
      if (!sessionId || sessionId === activeSessionIdRef.current) {
        setMessages((prev) => updateMessageById(prev, messageId, update));
        return;
      }
      onSessionsChange((prev) =>
        prev.map((session) =>
          session.id === sessionId
            ? { ...session, messages: updateMessageById(session.messages, messageId, update) }
            : session
        )
      );
    },
    [onSessionsChange]
  );

  const handleLiveTurnForSession = useCallback(
    (sessionId: string | null, turn: CurrentTurn | null) => {
      if (!sessionId) return;
      setLiveTurnsBySession((prev) => ({ ...prev, [sessionId]: turn }));
    },
    []
  );

  // One writer for the per-session maps so run start times are recorded at
  // event time and cleared when a run ends (thinking/acting -> anything else).
  const markSessionStatus = useCallback((sessionId: string | null, next: AgentStatus) => {
    if (!sessionId) return;
    setStatusBySession((prev) => ({ ...prev, [sessionId]: next }));
    setRunStartedAtBySession((prev) => {
      if (isRunningStatus(next)) {
        if (prev[sessionId] !== undefined) return prev;
        return { ...prev, [sessionId]: Date.now() };
      }
      if (!(sessionId in prev)) return prev;
      const remaining = { ...prev };
      delete remaining[sessionId];
      return remaining;
    });
  }, []);

  const handleStatusForSession = useCallback(
    (sessionId: string | null, next: AgentStatus) => {
      markSessionStatus(sessionId, next);
      if (sessionId === activeSessionIdRef.current) {
        setStatus(next);
      }
    },
    [markSessionStatus]
  );

  const {
    currentTurn,
    startStream,
    resetStream,
    cancelStream,
    cancelStreamForSession,
    resolveApproval,
  } = useChatStream({
    onMessages: setMessages,
    onMessagesForSession: handleMessagesForSession,
    onMessageUpdateForSession: handleMessageUpdateForSession,
    onLiveTurnForSession: handleLiveTurnForSession,
    onStatusForSession: handleStatusForSession,
    onStatusChange: setStatus,
    onErrorToast: onError,
    onSuccessToast: onSuccess,
    onOpenSettings,
    onModelVariantWarning: handleModelVariantWarning,
    sessionId: activeSessionId,
  });

  // Keep the focused status in sync when switching tasks: show that task's
  // latest known status (running tasks stay green while viewed elsewhere).
  useEffect(() => {
    if (!activeSessionId) return;
    const known = statusBySession[activeSessionId];
    if (known) setStatus(known);
  }, [activeSessionId, statusBySession]);

  const streamingSessionIds = Object.entries(statusBySession)
    .filter(([, s]) => s === "thinking" || s === "acting")
    .map(([id]) => id);
  // The focused turn also counts as streaming even before the per-session map
  // catches up (status state updates synchronously on send).
  if (
    activeSessionId &&
    (status === "thinking" || status === "acting") &&
    !streamingSessionIds.includes(activeSessionId)
  ) {
    streamingSessionIds.push(activeSessionId);
  }

  const isStreaming = status === "thinking" || status === "acting";
  const isThinking = status === "thinking";
  const selection = useModelSelection(
    models,
    startupModel,
    sessions.find((row) => row.id === activeSessionId),
    activeWorkspaceId,
    isStreaming || messageActionsPending || historyState !== "ready" || !!workspaceChanging,
    onSessionsChange,
    onError
  );
  const { selectedModel, saving } = selection;

  // One availability rule for every prompt-sending path: the selected model
  // must be listed and its provider must be credentialed.
  const selectedModelAvailable = Boolean(resolveWorkspaceLastModel(selectedModel, models));

  useEffect(() => {
    if (statusRef.current === "thinking" || statusRef.current === "acting") return;
    setStatus(models.length > 0 ? "connected" : "idle");
  }, [models.length]);

  useEffect(() => {
    if (!activeSessionId) return;
    // Once the chat owns a transcript, a prefetched page can only go stale.
    // Archive/restore reuses the session ID but drops the in-memory messages.
    if (messages.length > 0) historyCacheRef.current.delete(activeSessionId);
    onSessionsChange((prev) =>
      prev.map((session) =>
        session.id === activeSessionId
          ? {
              ...session,
              messages,
              isDraft: session.isDraft && messages.length === 0,
              timestamp: messages[messages.length - 1]?.timestamp ?? session.timestamp,
            }
          : session
      )
    );
  }, [activeSessionId, messages, onSessionsChange]);

  const handleSend = useCallback(
    async (
      message: string,
      invokedSkill?: { name: string; args?: string },
      delegatedAgent?: { name: string; task: string },
      image?: string
    ) => {
      if (
        saving ||
        messageActionPendingRef.current ||
        historyBlocked.current ||
        pendingWorkspaceSwitchRef.current
      )
        return;
      if (!selectedModel || !selectedModelAvailable) {
        onError?.("Select an available model before sending.", {
          label: "Open Settings",
          onClick: () => onOpenSettings?.(),
        });
        return;
      }

      const userMsg: Message = {
        id: `m-${Date.now()}-user`,
        role: "user",
        image,
        content: invokedSkill
          ? `/${invokedSkill.name}${invokedSkill.args ? ` ${invokedSkill.args}` : ""}`
          : message,
        timestamp: new Date(),
        transcriptIndex: nextTranscriptIndex(messages),
      };
      const firstMessageSession = activeSessionId
        ? sessions.find(
            (session) =>
              session.id === activeSessionId &&
              session.backendCreated &&
              session.messages.length === 0 &&
              session.title === "New chat"
          )
        : undefined;
      if (firstMessageSession) {
        const context = userMsg.content.trim().replace(/\s+/g, " ");
        const characters = Array.from(context);
        const fallbackTitle =
          characters.slice(0, 50).join("") + (characters.length > 50 ? "..." : "");
        onSessionsChange((previous) =>
          previous.map((session) =>
            session.id === firstMessageSession.id && session.title === "New chat"
              ? { ...session, title: fallbackTitle }
              : session
          )
        );
        void invoke<string | null>("generate_session_title", {
          sessionId: firstMessageSession.id,
          prompt: userMsg.content,
        })
          .then((title) => {
            if (!title?.trim()) return;
            onSessionsChange((previous) =>
              previous.map((session) =>
                session.id === firstMessageSession.id && session.title === fallbackTitle
                  ? { ...session, title }
                  : session
              )
            );
          })
          .catch(() => {});
      }
      setMessages((prev) => [...prev, userMsg]);
      setStatus("thinking");
      markSessionStatus(activeSessionIdRef.current, "thinking");
      resetStream();

      let effectiveSessionId = activeSessionId;
      let turnAgentId: string | null = null;
      let streamSessionId: string | null = effectiveSessionId;
      if (!activeSessionId) {
        const title = userMsg.content.slice(0, 50) + (userMsg.content.length > 50 ? "..." : "");

        // Try backend session creation first
        let backendSession: { id: string } | null = null;
        try {
          backendSession = await invoke<{ id: string }>("create_session", {
            title,
            provider: selectedModel.provider,
            model: selectedModel.model,
            variant: selectedModel.variant ?? null,
            workspaceId: activeWorkspaceId ?? null,
            agentId: null,
          });
        } catch (e) {
          console.warn("Backend session creation failed, using local session:", e);
        }

        const sessionId = backendSession?.id ?? `s-${Date.now()}`;
        const isLocalOnly = !backendSession;
        if (backendSession) {
          transcriptSnapshotsRef.current[sessionId] = { entryTotal: 0, userTurnTotal: 0 };
        }
        const newSession: Session = {
          id: sessionId,
          title,
          provider: selectedModel.provider,
          model: selectedModel.model,
          variant: selectedModel.variant ?? null,
          timestamp: new Date(),
          messages: [userMsg],
          status: "active",
          backendCreated: !!backendSession,
          workspaceId: activeWorkspaceId,
        };
        onSessionsChange((prev) => [newSession, ...prev]);
        setActiveSessionId(sessionId);
        activeSessionIdRef.current = sessionId;
        markSessionStatus(sessionId, "thinking");
        effectiveSessionId = sessionId;
        streamSessionId = isLocalOnly ? null : sessionId;
      } else {
        const existing = sessions.find((session) => session.id === activeSessionId);
        turnAgentId = existing?.agentId ?? null;
        const isLocalOnly = existing?.backendCreated === false;
        streamSessionId = isLocalOnly ? null : effectiveSessionId;
        markSessionStatus(effectiveSessionId, "thinking");
      }

      try {
        await startStream({
          provider: selectedModel.provider,
          prompt: message,
          image,
          model: selectedModel.model,
          variant: selectedModel.variant ?? null,
          sessionId: streamSessionId,
          // Route the run's events by the frontend Session.id so local-only
          // sessions (backend sessionId null) still get their own stream.
          runSessionId: effectiveSessionId,
          invokedSkill: invokedSkill ?? null,
          agentId: turnAgentId,
          delegatedAgent: delegatedAgent ?? null,
        });
      } catch (e) {
        // Backend LlmErrorDto rejections are paired with llm-error, which is
        // authoritative for the row, status, and toast. Transport failures
        // produce no event and still need local cleanup.
        if (isBackendStreamError(e)) return;
        setStatus("error");
        markSessionStatus(effectiveSessionId ?? activeSessionIdRef.current, "error");
        resetStream();
        onError?.(`Failed to send: ${e}`, {
          label: "Open Settings",
          onClick: () => onOpenSettings?.(),
        });
      }
    },
    [
      activeSessionId,
      activeWorkspaceId,
      markSessionStatus,
      messages,
      onError,
      onOpenSettings,
      onSessionsChange,
      resetStream,
      selectedModel,
      selectedModelAvailable,
      saving,
      sessions,
      startStream,
    ]
  );

  /** Only the selection that accepts this page can publish its cursor and totals. */
  const requestFirstPage = useCallback((session: Session) => {
    const cache = historyCacheRef.current;
    const cached = cache.get(session.id);
    if (cached) {
      // Re-insert to refresh recency for LRU eviction
      cache.delete(session.id);
      cache.set(session.id, cached);
      return cached;
    }
    const pending = invoke<SessionTranscriptPage>("get_session", {
      sessionId: session.id,
      tail: HISTORY_PAGE_SIZE,
    })
      .then((page) => {
        if (page?.id !== session.id) throw new Error("Unexpected transcript page");
        const messages = transcriptPageToMessages(session.id, new Date(session.timestamp), page);
        if (
          !Number.isSafeInteger(page.transcript_start) ||
          page.transcript_start < 0 ||
          (messages.length === 0 && page.transcript_total !== 0) ||
          page.transcript_start + messages.length !== page.transcript_total
        ) {
          throw new Error("Incomplete transcript page");
        }
        return { page, messages };
      })
      .catch((error) => {
        if (cache.get(session.id) === pending) cache.delete(session.id);
        throw error;
      });
    cache.set(session.id, pending);
    // Bound the cache; Map iteration order is insertion order.
    while (cache.size > HISTORY_CACHE_LIMIT) {
      const oldest = cache.keys().next().value;
      if (oldest === undefined) break;
      cache.delete(oldest);
    }
    return pending;
  }, []);

  const prefetchSession = useCallback(
    (session: Session) => {
      if (
        !session.backendCreated ||
        session.messages.length > 0 ||
        pendingWorkspaceSwitchRef.current ||
        session.workspaceId !== activeWorkspaceId
      )
        return;
      void requestFirstPage(session).catch(() => {});
    },
    [activeWorkspaceId, requestFirstPage]
  );

  const loadEarlierMessages = useCallback(async () => {
    const sessionId = activeSessionIdRef.current;
    if (!sessionId || historyBlocked.current || earlierLoadingRef.current) return;
    const nextBefore = historyCursorsRef.current[sessionId];
    if (nextBefore === undefined || nextBefore <= 0) return;
    earlierLoadingRef.current = true;
    setEarlierHistoryLoading(true);
    try {
      const page = await invoke<SessionTranscriptPage>("get_session", {
        sessionId,
        tail: HISTORY_PAGE_SIZE,
        before: nextBefore,
      });
      transcriptSnapshotsRef.current[sessionId] = {
        entryTotal: page.transcript_total,
        userTurnTotal: page.user_turn_total,
      };
      const timestamp =
        sessionsRef.current.find((item) => item.id === sessionId)?.timestamp ?? new Date();
      const older = transcriptPageToMessages(sessionId, new Date(timestamp), page);
      const prepend = (prev: Message[]) => {
        const known = new Set(prev.map((m) => m.id));
        return [...older.filter((m) => !known.has(m.id)), ...prev];
      };
      if (activeSessionIdRef.current === sessionId) setMessages(prepend);
      onSessionsChange((prev) =>
        prev.map((item) =>
          item.id === sessionId ? { ...item, messages: prepend(item.messages) } : item
        )
      );
      setHistoryCursors((prev) => ({ ...prev, [sessionId]: page.transcript_start }));
    } catch (e) {
      onError?.(`Unable to load earlier messages: ${e}`);
    } finally {
      earlierLoadingRef.current = false;
      setEarlierHistoryLoading(false);
    }
  }, [onError, onSessionsChange]);

  const switchToWorkspace = useCallback(
    (workspaceId: string): Promise<boolean> | null => {
      const pending = pendingWorkspaceSwitchPromiseRef.current;
      const currentWorkspace = pendingWorkspaceSwitchRef.current ?? activeWorkspaceId;
      // A picker or archive write may already be leaving the rendered workspace.
      if (workspaceId === currentWorkspace && !workspaceChanging) return pending;
      if (!onSwitchWorkspace) return Promise.resolve(false);
      pendingWorkspaceSwitchRef.current = workspaceId;
      skipNextWorkspaceResetRef.current = workspaceId;
      // Submit immediately. The provider orders these with picker and archive requests.
      const request = onSwitchWorkspace(workspaceId);
      const tracked = request.finally(() => {
        if (pendingWorkspaceSwitchPromiseRef.current === tracked) {
          pendingWorkspaceSwitchRef.current = null;
          pendingWorkspaceSwitchPromiseRef.current = null;
        }
      });
      pendingWorkspaceSwitchPromiseRef.current = tracked;
      return tracked;
    },
    [activeWorkspaceId, onSwitchWorkspace, workspaceChanging]
  );

  const handleSessionSelect = useCallback(
    async (session: Session) => {
      const selectionId = session.id;
      const version = ++selectionVersion.current;
      // A prior optimistic selection is not a confirmed rollback target.
      const previousSessionId =
        pendingWorkspaceSwitchRef.current || historyBlocked.current
          ? null
          : activeSessionIdRef.current;

      // Selection applies in the same frame: the rail highlight and the chat
      // pane respond before any history loads.
      setActiveSessionId(selectionId);
      activeSessionIdRef.current = selectionId;
      setUnreadSessionIds((prev) => prev.filter((id) => id !== selectionId));
      setMessages(session.messages);
      // Restore that task's last known status so running tasks show live
      // while viewed and idle tasks do not inherit the previous spinner.
      // The live turn itself is restored by the stream hook's focus switch.
      setStatus((current) => {
        const known = statusBySession[selectionId];
        if (known) return known;
        // If the previous view was streaming but this task has no known
        // status, fall back to connected/idle instead of the stale spinner.
        if (current === "thinking" || current === "acting") return "connected";
        return current;
      });

      const needsTranscript =
        session.backendCreated &&
        (session.messages.length === 0 || incompleteHistory.current.has(selectionId));
      try {
        const switchPromise =
          session.workspaceId && onSwitchWorkspace
            ? switchToWorkspace(session.workspaceId)
            : pendingWorkspaceSwitchPromiseRef.current;
        setHistory(needsTranscript || switchPromise ? "loading" : "ready");
        if (switchPromise) {
          const switched = await switchPromise;
          if (selectionVersion.current !== version) return;
          if (!switched) {
            skipNextWorkspaceResetRef.current = null;
            // Roll back the optimistic selection.
            const previous = sessionsRef.current.find((item) => item.id === previousSessionId);
            setActiveSessionId(previousSessionId);
            activeSessionIdRef.current = previousSessionId;
            setMessages(previous?.messages ?? []);
            setHistory("ready");
            onError?.("Unable to switch workspace for this session.");
            return;
          }
        }

        if (!needsTranscript) {
          setHistory("ready");
          return;
        }

        incompleteHistory.current.add(selectionId);
        try {
          const { page, messages: loadedMessages } = await requestFirstPage(session);
          if (selectionVersion.current !== version) return;
          transcriptSnapshotsRef.current[selectionId] = {
            entryTotal: page.transcript_total,
            userTurnTotal: page.user_turn_total,
          };
          setHistoryCursors((prev) => ({ ...prev, [selectionId]: page.transcript_start }));
          // A background turn may have finished while the page was in flight;
          // streamed-in messages are newer than the fetched snapshot.
          const freshest = sessionsRef.current.find((item) => item.id === selectionId);
          const recentMessages = freshest?.messages ?? [];
          const knownIds = new Set(loadedMessages.map((message) => message.id));
          // ponytail: live messages have no persisted IDs; matching text may
          // collapse identical repeated turns. Persist stable IDs to remove the heuristic.
          let overlap = Math.min(loadedMessages.length, recentMessages.length);
          while (
            overlap > 0 &&
            !recentMessages.slice(0, overlap).every((message, index) => {
              const loaded = loadedMessages[loadedMessages.length - overlap + index];
              return loaded.role === message.role && loaded.content === message.content;
            })
          )
            overlap -= 1;
          const finalMessages = [
            ...loadedMessages,
            ...recentMessages.slice(overlap).filter((message) => !knownIds.has(message.id)),
          ];
          setMessages(finalMessages);
          onSessionsChange((prev) => {
            if (!prev.some((item) => item.id === selectionId)) {
              return [{ ...session, messages: finalMessages }, ...prev];
            }
            return prev.map((item) =>
              item.id === selectionId
                ? {
                    ...item,
                    messages: finalMessages,
                  }
                : item
            );
          });
          incompleteHistory.current.delete(selectionId);
          setHistory("ready");
        } catch {
          if (selectionVersion.current !== version) return;
          setHistory({ failed: session });
        }
      } catch (e) {
        if (selectionVersion.current !== version) return;
        setHistory({ failed: session });
        onError?.(`Unable to open session: ${e}`);
      }
    },
    [
      onError,
      onSessionsChange,
      onSwitchWorkspace,
      requestFirstPage,
      setHistory,
      statusBySession,
      switchToWorkspace,
    ]
  );

  const runMessageAction = useCallback(
    async (messageId: string, fork: boolean) => {
      if (
        saving ||
        messageActionPendingRef.current ||
        historyBlocked.current ||
        pendingWorkspaceSwitchRef.current ||
        isRunningStatus(statusRef.current)
      )
        return;
      const source = sessions.find((item) => item.id === activeSessionId);
      const positionedMessages = withInferredTranscriptIndices(messages);
      const index = positionedMessages.findIndex(
        (message) => message.id === messageId && message.role === "agent"
      );
      if (!source || index < 0) return;
      if (source.backendCreated === false) {
        onError?.("Save this conversation before retrying or forking it.");
        return;
      }
      const preceding = positionedMessages.slice(0, index);
      let userIndex = preceding.length - 1;
      while (userIndex >= 0 && preceding[userIndex].role !== "user") userIndex -= 1;
      const userMessage = preceding[userIndex];
      if (!userMessage) {
        onError?.("There is no user message to retry or fork.");
        return;
      }
      if (userMessage.transcriptIndex === undefined) {
        onError?.("Reopen this conversation before retrying or forking it.");
        return;
      }
      if (!fork && (!selectedModel || !selectedModelAvailable)) {
        onError?.("Select an available model before retrying.", {
          label: "Open Settings",
          onClick: () => onOpenSettings?.(),
        });
        return;
      }
      if (
        !fork &&
        index < positionedMessages.length - 1 &&
        !window.confirm(
          "Retry this response? Later messages in this conversation will be removed. Fork instead to keep them."
        )
      )
        return;
      const targetMessage = positionedMessages[index];
      const expectedUserTurns = absoluteUserTurnCount(
        positionedMessages,
        transcriptSnapshotsRef.current[source.id]
      );
      messageActionPendingRef.current = true;
      setMessageActionsPending(true);
      try {
        // Rendered live rows can collapse several persisted assistant entries
        // after tool iterations. Resolve the user ordinal against the backend
        // transcript immediately before mutating; the freshness count still
        // comes from the user's snapshot rather than this read.
        const transcriptPage = await invoke<SessionTranscriptPage>("get_session", {
          sessionId: source.id,
        });
        let resolvedPromptIndex = userMessage.transcriptIndex;
        if (transcriptPage) {
          transcriptSnapshotsRef.current[source.id] = {
            entryTotal: transcriptPage.transcript_total,
            userTurnTotal: transcriptPage.user_turn_total,
          };
          resolvedPromptIndex =
            resolvePromptTranscriptIndex(transcriptPage, positionedMessages, userIndex) ??
            resolvedPromptIndex;
        }
        if (resolvedPromptIndex === undefined) {
          throw new Error("This response is no longer available in the saved conversation.");
        }
        const detail = await invoke<{
          id: string;
          title: string;
          provider: string;
          model: string;
          variant?: string | null;
          workspace_id?: string;
          agent_id?: string | null;
          display_transcript?: string;
        }>("run_session_message_action", {
          request: {
            sessionId: source.id,
            promptTranscriptIndex: resolvedPromptIndex,
            fork,
            responseText: targetMessage.content,
            expectedUserTurns,
            retryPrompt: userMessage.content,
          },
        });
        if (!detail?.id) throw new Error("The conversation could not be saved.");
        if (detail.display_transcript) {
          const snapshot = snapshotFromTranscript(detail.display_transcript);
          if (snapshot) transcriptSnapshotsRef.current[detail.id] = snapshot;
        }
        if (fork) {
          const task: Session = {
            ...source,
            id: detail.id,
            title: detail.title,
            provider: detail.provider,
            model: detail.model,
            variant: detail.variant,
            workspaceId: detail.workspace_id ?? source.workspaceId,
            agentId: detail.agent_id ?? source.agentId ?? null,
            messages: positionedMessages.slice(0, index + 1),
            timestamp: new Date(),
            status: "active",
            backendCreated: true,
          };
          onSessionsChange((previous) => [task, ...previous]);
          // Do not steal focus if the user navigated away while saving.
          if (activeSessionIdRef.current === source.id) {
            setActiveSessionId(task.id);
            activeSessionIdRef.current = task.id;
            selectionVersion.current++;
            setMessages(task.messages);
            setStatus("connected");
          }
          onSuccess?.("Conversation forked.");
          return;
        }
        const retryMessages = positionedMessages.slice(0, userIndex + 1);
        onSessionsChange((previous) =>
          previous.map((item) =>
            item.id === source.id ? { ...item, messages: retryMessages } : item
          )
        );
        if (activeSessionIdRef.current === source.id) {
          setMessages(retryMessages);
          setStatus("thinking");
          resetStream();
        }
        markSessionStatus(source.id, "thinking");
        if (!selectedModel) return;
        void startStream({
          ...selectedModel,
          prompt: userMessage.content,
          image: userMessage.image,
          sessionId: source.id,
          runSessionId: source.id,
          agentId: source.agentId ?? null,
        }).catch((error) => {
          // Structured backend failures are finalized by llm-error. Only
          // transport failures need this local retryable row and status.
          if (isBackendStreamError(error)) return;
          handleStatusForSession(source.id, "error");
          handleMessagesForSession(source.id, (previous) => {
            // llm-error may already have finalized the failed turn. Command
            // failures that arrive without that event still need a retryable row.
            if (previous[previous.length - 1]?.error) return previous;
            return [
              ...previous,
              {
                id: `m-${crypto.randomUUID()}-error`,
                role: "agent",
                content: "",
                timestamp: new Date(),
                error: "The retry failed. Try again or check provider settings.",
              },
            ];
          });
          onError?.(`Failed to retry: ${error}`);
        });
      } catch (error) {
        onError?.(`Failed to ${fork ? "fork" : "retry"}: ${error}`);
      } finally {
        messageActionPendingRef.current = false;
        setMessageActionsPending(false);
      }
    },
    [
      activeSessionId,
      handleStatusForSession,
      handleMessagesForSession,
      markSessionStatus,
      messages,
      onError,
      onOpenSettings,
      onSessionsChange,
      onSuccess,
      resetStream,
      selectedModel,
      selectedModelAvailable,
      saving,
      sessions,
      startStream,
    ]
  );

  const retryMessage = useCallback(
    (messageId: string) => runMessageAction(messageId, false),
    [runMessageAction]
  );
  const forkMessage = useCallback(
    (messageId: string) => runMessageAction(messageId, true),
    [runMessageAction]
  );

  const handleNewSession = useCallback(() => {
    const leavingRun = isRunningStatus(statusRef.current);
    selectionVersion.current++;
    setActiveSessionId(null);
    activeSessionIdRef.current = null;
    setMessages([]);
    setHistory("ready");
    setStatus(draftStatus);
    // A running session keeps going in the background: the stream hook stashes
    // its live turn when focus moves to the draft. Resetting here would drop it.
    if (!leavingRun) resetStream();
  }, [resetStream, setHistory]);

  const createTask = useCallback(
    async (title: string, workspaceId: string, modelOverride?: SelectedModel): Promise<Session> => {
      if (!title.trim() || !workspaceId) throw new Error("A task name and workspace are required.");
      const candidate = resolveWorkspaceLastModel(
        modelOverride ?? selection.forWorkspace(workspaceId),
        models
      );
      if (!candidate) {
        throw new Error("Select an available model before creating a task.");
      }
      const switchPromise = switchToWorkspace(workspaceId);
      if (switchPromise && !(await switchPromise)) {
        skipNextWorkspaceResetRef.current = null;
        throw new Error("Unable to switch to the selected workspace.");
      }
      const record = await invoke<{ id: string }>("create_session", {
        title: title.trim(),
        workspaceId,
        provider: candidate.provider,
        model: candidate.model,
        variant: candidate.variant ?? null,
        agentId: null,
      });
      if (!record?.id) throw new Error("The task could not be saved. Try again.");
      transcriptSnapshotsRef.current[record.id] = { entryTotal: 0, userTurnTotal: 0 };
      const task: Session = {
        id: record.id,
        title: title.trim(),
        isDraft: true,
        workspaceId,
        provider: candidate.provider,
        model: candidate.model,
        variant: candidate.variant ?? null,
        messages: [],
        timestamp: new Date(),
        status: "idle",
        backendCreated: true,
      };
      onSessionsChange((previous) => [task, ...previous]);
      selectionVersion.current++;
      setActiveSessionId(task.id);
      activeSessionIdRef.current = task.id;
      setMessages([]);
      setHistory("ready");
      setStatus("connected");
      return task;
    },
    [models, onSessionsChange, selection, setHistory, switchToWorkspace]
  );

  const cursor = activeSessionId ? historyCursors[activeSessionId] : undefined;
  const hasMoreHistory = cursor !== undefined ? cursor > 0 : undefined;

  return {
    selection,
    sessions,
    activeSessionId,
    messages,
    status,
    currentTurn,
    isStreaming,
    isThinking,
    streamingSessionIds,
    unreadSessionIds,
    liveTurnsBySession,
    statusBySession,
    runStartedAtBySession,
    historyLoading: historyState === "loading",
    failedHistorySession: typeof historyState === "object" ? historyState.failed : null,
    earlierHistoryLoading,
    hasMoreHistory,
    loadEarlierMessages,
    prefetchSession,
    createTask,
    messageActionsPending,
    retryMessage,
    forkMessage,
    handleSend,
    handleSessionSelect,
    handleNewSession,
    resolveApproval,
    cancelStream,
    cancelStreamForSession,
  };
}
