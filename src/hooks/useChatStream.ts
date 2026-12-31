import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { RunLifecycle } from "../runLifecycle";
import {
  applySubagentStepToTurn,
  applyVerificationStep,
  completeVerification,
  updateMessageById,
} from "../subagentActivity";
import type {
  AgentStatus,
  ApprovalDecision,
  ApprovalRequest,
  ApprovalResolution,
  CurrentTurn,
  Message,
  SubagentKind,
  SubagentStep,
  TurnBlock,
  VerificationOutcome,
} from "../types";

interface UseChatStreamOptions {
  onMessages?: React.Dispatch<React.SetStateAction<Message[]>>;
  /** Routed completion for a specific session. When provided, llm-done /
   * llm-error / cancel finalize via this instead of the focused onMessages,
   * enabling free switching between running tasks. */
  onMessagesForSession?: (
    sessionId: string | null,
    updater: (prev: Message[]) => Message[]
  ) => void;
  /** Updates one finalized message in place, without the unread and
   * recency side effects of appending a reply. */
  onMessageUpdateForSession?: (
    sessionId: string | null,
    messageId: string,
    update: (message: Message) => Message
  ) => void;
  /** Live turn updates for background (non-focused) sessions. */
  onLiveTurnForSession?: (sessionId: string | null, turn: CurrentTurn | null) => void;
  /** Per-session status updates. Falls back to onStatusChange for focused. */
  onStatusForSession?: (sessionId: string | null, status: AgentStatus) => void;
  onStatusChange?: (status: AgentStatus) => void;
  onErrorToast?: (message: string, action?: { label: string; onClick: () => void }) => void;
  onSuccessToast?: (message: string) => void;
  onOpenSettings?: () => void;
  onRetry?: () => void;
  onModelVariantWarning?: (warning: ModelVariantWarningPayload) => void;
  /** Invoked when the frontend must resolve a pending approval (e.g. an
   *  in-app card asks the backend to approve/deny). Resolves with the
   *  backend's acknowledgement. */
  onResolveApproval?: (id: string, decision: ApprovalDecision) => Promise<unknown>;
  /** Active session id; used by `cancelStream` to target the in-flight run.
   *  May be null for local-only sessions (cancel is a no-op then). */
  sessionId?: string | null;
}

interface LlmTokenPayload {
  runId?: string;
  token: string;
}

interface LlmDonePayloadObject {
  runId?: string;
  response: string;
  prompt_tokens?: number;
  response_tokens?: number;
  tool_calls?: number;
}

type LlmDonePayload = string | LlmDonePayloadObject;

export interface ModelVariantWarningPayload {
  kind: string;
  provider: string;
  model: string;
  variant: string;
  message: string;
}

interface LlmReasoningPayload {
  runId?: string;
  id: string;
  text: string;
  phase: "delta" | "complete";
}

interface LlmRetryResetPayload {
  runId?: string;
  text: string;
  reasoningIds: string[];
}

interface LlmToolCallPayload {
  runId?: string;
  id: string;
  name: string;
  arguments?: unknown;
}

interface LlmToolResultPayload {
  runId?: string;
  id: string;
  name: string;
  result: string;
}

interface LlmErrorPayload {
  runId?: string;
  code: string;
  message: string;
}

interface LlmCancelledPayload {
  runId?: string;
}

type FinalizeOutcome =
  | { kind: "done"; response?: string }
  | { kind: "error"; code?: string; message?: string }
  | { kind: "cancelled" };

/** Tauri serializes a backend `LlmErrorDto` rejection as a plain object with
 * string `code` and `message` fields. Transport/IPC failures do not have that
 * shape. */
export function isBackendStreamError(error: unknown): error is { code: string; message: string } {
  if (!error || typeof error !== "object") return false;
  const candidate = error as { code?: unknown; message?: unknown };
  return typeof candidate.code === "string" && typeof candidate.message === "string";
}

interface LlmSubagentPayload {
  runId?: string;
  /** Parent tool call; null for verification, which runs after the turn. */
  parentId: string | null;
  agent: SubagentKind;
  step: SubagentStep;
}

interface LlmVerificationPayload {
  runId?: string;
  status: VerificationOutcome;
  summary?: string;
  concerns?: string[];
}

/** Buffered sub-agent report text for one session, by parent tool call. */
type PendingSubagentText = Map<string, { agent: SubagentKind; text: string }>;

function appendTextToTurn(turn: CurrentTurn, text: string): CurrentTurn {
  const blocks = [...turn.blocks];
  const last = blocks[blocks.length - 1];
  if (last && last.kind === "text") {
    blocks[blocks.length - 1] = { ...last, text: last.text + text };
  } else {
    blocks.push({ kind: "text", id: `text-${blocks.length}`, text });
  }
  return { ...turn, blocks };
}

function foldPendingIntoTurn(
  turn: CurrentTurn,
  text: string,
  subagentText: PendingSubagentText | undefined
): CurrentTurn {
  let next = text ? appendTextToTurn(turn, text) : turn;
  for (const [parentId, pending] of subagentText ?? []) {
    next = applySubagentStepToTurn(next, parentId, pending.agent, {
      type: "text",
      text: pending.text,
    });
  }
  return next;
}

function joinTextBlocks(blocks: TurnBlock[]): string {
  return blocks
    .filter((block): block is { kind: "text"; id: string; text: string } => block.kind === "text")
    .map((block) => block.text)
    .join("");
}

/** Strip ephemeral reasoning blocks. Reasoning is shown live only and must
 * never reach a finalized `Message` (which is persisted, copied, or fed to
 * verification and tracing downstream). */
function finalizedTurnBlocks(blocks: TurnBlock[]): TurnBlock[] {
  return blocks.filter(
    (block) =>
      block.kind !== "reasoning" && (block.kind !== "approval" || block.status !== "pending")
  );
}

function cancelledTurnBlocks(blocks: TurnBlock[]): TurnBlock[] {
  return finalizedTurnBlocks(blocks).map((block) => {
    if (block.kind !== "tool") return block;
    return {
      ...block,
      status: block.status === "calling" ? "cancelled" : block.status,
      subagent: block.subagent
        ? {
            ...block.subagent,
            steps: block.subagent.steps.map((step) =>
              step.status === "calling" ? { ...step, status: "cancelled" } : step
            ),
          }
        : undefined,
    };
  });
}

function hasApproval(turn: CurrentTurn | null, id: string): boolean {
  return !!turn?.blocks.some((b) => b.kind === "approval" && b.id === id);
}

function appendApproval(turn: CurrentTurn, req: ApprovalRequest): CurrentTurn {
  if (turn.blocks.some((b) => b.kind === "approval" && b.id === req.id)) return turn;
  return {
    ...turn,
    blocks: [
      ...turn.blocks,
      {
        kind: "approval",
        id: req.id,
        toolName: req.tool_name,
        approvalKind: req.kind,
        title: req.title,
        summary: req.summary,
        reason: req.reason,
        risk: req.risk,
        workspaceScoped: req.workspace_scoped,
        expiresAtMs: req.expires_at_ms,
        status: "pending",
      },
    ],
  };
}

function markApprovalResolved(
  turn: CurrentTurn,
  id: string,
  status: ApprovalResolution["outcome"]
): CurrentTurn {
  return {
    ...turn,
    blocks: turn.blocks.map((block) =>
      block.kind === "approval" && block.id === id ? { ...block, status } : block
    ),
  };
}

interface StartStreamOptions {
  provider: string;
  prompt: string;
  image?: string;
  model: string;
  variant?: string | null;
  sessionId: string | null;
  /** Frontend Session.id used for event routing; may differ from backend
   * sessionId for local-only sessions. */
  runSessionId?: string | null;
  invokedSkill?: { name: string; args?: string } | null;
  agentId?: string | null;
  delegatedAgent?: { name: string; task: string } | null;
}

/** Schedules a single frame flush of buffered streamed text. Defaults to the
 * browser animation frame; tests substitute a deterministic queue via
 * `setFrameSchedulerForTest`. A scheduled handle is cancelled by
 * `cancelFrameHandle` before a synchronous flush or cleanup. */
type FrameHandle = number;
interface FrameScheduler {
  schedule: (cb: () => void) => FrameHandle;
  cancel: (handle: FrameHandle) => void;
}

const browserFrameScheduler: FrameScheduler = {
  schedule:
    typeof requestAnimationFrame === "function"
      ? (cb) => requestAnimationFrame(cb)
      : (cb) => setTimeout(cb, 0) as unknown as FrameHandle,
  cancel:
    typeof cancelAnimationFrame === "function"
      ? (handle) => cancelAnimationFrame(handle)
      : (handle) => clearTimeout(handle as number),
};

let testFrameScheduler: FrameScheduler | null = null;

/** Test-only seam: replace the frame scheduler/canceller with a deterministic
 * queue. Pass `null` to restore the browser animation-frame scheduler. */
export function setFrameSchedulerForTest(scheduler: FrameScheduler | null) {
  testFrameScheduler = scheduler;
}

function scheduleFlush(cb: () => void): FrameHandle {
  return (testFrameScheduler ?? browserFrameScheduler).schedule(cb);
}

function cancelFrameHandle(handle: FrameHandle | null) {
  if (handle == null) return;
  (testFrameScheduler ?? browserFrameScheduler).cancel(handle);
}

export function useChatStream(options: UseChatStreamOptions = {}) {
  const focusedSessionId = options.sessionId ?? null;
  const [focusedTurn, setFocusedTurn] = useState<{
    sessionId: string | null;
    turn: CurrentTurn;
  } | null>(null);
  const currentTurnRef = useRef<CurrentTurn | null>(null);
  /** Control-plane truth for every in-flight run, keyed by runId. The owner
   * makes terminal transitions exactly-once; focus only chooses where blocks
   * are rendered, never whether a run finalizes. */
  const [lifecycle] = useState(() => new RunLifecycle());
  /** Live turns for background (non-focused) sessions, keyed by sessionId. */
  const backgroundTurnsRef = useRef<Map<string | null, CurrentTurn>>(new Map());
  // Buffered streamed text per session: accepted `llm-token` events append to
  // the buffer for their run's session and are flushed at frame cadence (or
  // synchronously before any ordering-sensitive event / lifecycle finalizer)
  // so long responses do not trigger one React state update per token. A
  // flush applies to the visible turn only while that session is focused;
  // otherwise it lands on the session's stashed live turn. Keying by session
  // guarantees text can never be attributed to the wrong session.
  const pendingBySessionRef = useRef<Map<string | null, string>>(new Map());
  const pendingFrameBySessionRef = useRef<Map<string | null, FrameHandle>>(new Map());
  // Sub-agent report text streams token by token too; it is buffered and
  // flushed alongside the session's main text.
  const pendingSubagentTextRef = useRef<Map<string | null, PendingSubagentText>>(new Map());
  const prevFocusedSessionRef = useRef(focusedSessionId);
  const turnSequenceRef = useRef(0);
  const optionsRef = useRef(options);
  const streamHandlersRef = useRef<Map<string, (event: { payload: unknown }) => void>>(new Map());
  const pendingVerificationRef = useRef<
    Map<string, { steps: SubagentStep[]; outcome?: LlmVerificationPayload }>
  >(new Map());
  useLayoutEffect(() => {
    optionsRef.current = options;
  }, [options]);

  const getFocusedSession = useCallback((): string | null => {
    return optionsRef.current.sessionId ?? null;
  }, []);

  const generateTurnId = useCallback(() => {
    turnSequenceRef.current += 1;
    return `turn-${Date.now()}-${turnSequenceRef.current}`;
  }, []);

  const createTurn = useCallback((): CurrentTurn => {
    return {
      id: generateTurnId(),
      blocks: [],
      createdAt: new Date(),
    };
  }, [generateTurnId]);

  const updateCurrentTurn = useCallback(
    (updater: (turn: CurrentTurn) => CurrentTurn) => {
      const existing = currentTurnRef.current ?? createTurn();
      const next = updater(existing);
      currentTurnRef.current = next;
      setFocusedTurn({ sessionId: getFocusedSession(), turn: next });
      return next;
    },
    [createTurn, getFocusedSession]
  );

  const clearPendingForSession = useCallback((sessionId: string | null) => {
    const frame = pendingFrameBySessionRef.current.get(sessionId);
    if (frame != null) {
      cancelFrameHandle(frame);
      pendingFrameBySessionRef.current.delete(sessionId);
    }
    pendingBySessionRef.current.delete(sessionId);
    pendingSubagentTextRef.current.delete(sessionId);
  }, []);

  const clearCurrentTurn = useCallback(() => {
    clearPendingForSession(getFocusedSession());
    currentTurnRef.current = null;
    setFocusedTurn(null);
  }, [clearPendingForSession, getFocusedSession]);

  const sessionForRun = useCallback(
    (runId: unknown): string | null => {
      if (typeof runId !== "string") return getFocusedSession();
      const mapped = lifecycle.sessionOf(runId);
      return mapped === undefined ? getFocusedSession() : mapped;
    },
    [getFocusedSession, lifecycle]
  );

  const emitStatus = useCallback(
    (sessionId: string | null, status: AgentStatus) => {
      optionsRef.current.onStatusForSession?.(sessionId, status);
      if (sessionId === getFocusedSession()) {
        optionsRef.current.onStatusChange?.(status);
      }
    },
    [getFocusedSession]
  );

  const updateBackgroundTurn = useCallback(
    (sessionId: string | null, updater: (turn: CurrentTurn) => CurrentTurn) => {
      const existing = backgroundTurnsRef.current.get(sessionId) ?? {
        id: `turn-${Date.now()}-bg`,
        blocks: [],
        createdAt: new Date(),
      };
      const next = updater(existing);
      backgroundTurnsRef.current.set(sessionId, next);
      optionsRef.current.onLiveTurnForSession?.(sessionId, next);
      return next;
    },
    []
  );

  /** Apply any buffered streamed text for a session to that session's turn:
   * the visible current turn while the session is focused, otherwise its
   * stashed background turn (published via onLiveTurnForSession). Then clear
   * the buffer and cancel any pending frame. Synchronous and idempotent:
   * safe to call before any ordering-sensitive event or lifecycle finalizer.
   * Every call site derives the session from the event payload
   * (sessionForRun) or the known focused session — never a bare flush. */
  const flushPendingForSession = useCallback(
    (sessionId: string | null) => {
      const buffered = pendingBySessionRef.current.get(sessionId) ?? "";
      const subagentText = pendingSubagentTextRef.current.get(sessionId);
      clearPendingForSession(sessionId);
      if (!buffered && !subagentText) return;
      const apply = (turn: CurrentTurn) => foldPendingIntoTurn(turn, buffered, subagentText);
      return sessionId === getFocusedSession()
        ? updateCurrentTurn(apply)
        : updateBackgroundTurn(sessionId, apply);
    },
    [clearPendingForSession, getFocusedSession, updateCurrentTurn, updateBackgroundTurn]
  );

  // The rendered turn is checked against its owner even on the first commit
  // after a switch. Move the turns and their buffers only once focus commits.
  useLayoutEffect(() => {
    const previous = prevFocusedSessionRef.current;
    if (previous === focusedSessionId) return;
    prevFocusedSessionRef.current = focusedSessionId;
    const outgoing = currentTurnRef.current;
    const incoming = backgroundTurnsRef.current.get(focusedSessionId) ?? null;
    backgroundTurnsRef.current.delete(focusedSessionId);
    currentTurnRef.current = incoming;
    setFocusedTurn(incoming ? { sessionId: focusedSessionId, turn: incoming } : null);

    const previousIsRunning = lifecycle
      .activeRuns()
      .some((runId) => lifecycle.sessionOf(runId) === previous);
    if (previousIsRunning) {
      if (outgoing) backgroundTurnsRef.current.set(previous, outgoing);
      if (!flushPendingForSession(previous) && outgoing) {
        optionsRef.current.onLiveTurnForSession?.(previous, outgoing);
      }
    } else {
      clearPendingForSession(previous);
    }
    flushPendingForSession(focusedSessionId);
  }, [clearPendingForSession, flushPendingForSession, focusedSessionId, lifecycle]);

  // A runId-less completion is legacy/test traffic. When exactly one session
  // is in flight it still belongs to that session; undefined means there is
  // no unique owner and the legacy focused path applies. Null is a real
  // session key here, not the absence of a match.
  const singleActiveSession = useCallback((): string | null | undefined => {
    const sessions = new Set<string | null>();
    for (const runId of lifecycle.activeRuns()) {
      const mapped = lifecycle.sessionOf(runId);
      if (mapped !== undefined) sessions.add(mapped);
    }
    return sessions.size === 1 ? Array.from(sessions)[0] : undefined;
  }, [lifecycle]);

  /** Finalize whichever turn object renders this session. The session is
   * already resolved by the lifecycle owner; focus only decides whether the
   * blocks live in currentTurnRef or the background stash. */
  const finalizeSessionTurn = useCallback(
    (sessionId: string | null, outcome: FinalizeOutcome, runId: string | null): boolean => {
      flushPendingForSession(sessionId);
      const focused = getFocusedSession();
      const unroutedStandaloneView = optionsRef.current.sessionId === undefined;
      const useVisibleTurn = sessionId === focused || unroutedStandaloneView;
      const finalTurn = useVisibleTurn
        ? currentTurnRef.current
        : (backgroundTurnsRef.current.get(sessionId) ?? null);
      const rawBlocks = finalTurn?.blocks ?? [];
      const blocks =
        outcome.kind === "done" ? finalizedTurnBlocks(rawBlocks) : cancelledTurnBlocks(rawBlocks);
      const derivedContent = joinTextBlocks(blocks);
      const messageId = finalTurn?.id ?? generateTurnId();
      let message: Message | null = null;

      if (outcome.kind === "done") {
        const payloadContent = outcome.response ?? "";
        const content = payloadContent || derivedContent || "";
        if (content || blocks.length > 0) {
          message = {
            id: messageId,
            role: "agent",
            content: content || "Completed.",
            timestamp: new Date(),
            blocks: blocks.length > 0 ? blocks : undefined,
          };
        }
      } else if (outcome.kind === "error") {
        if (outcome.message || derivedContent || blocks.length > 0) {
          message = {
            id: messageId,
            role: "agent",
            content: derivedContent || "",
            timestamp: new Date(),
            error: outcome.message || "Completion failed.",
            blocks: blocks.length > 0 ? blocks : undefined,
          };
        }
      } else {
        message = {
          id: messageId,
          role: "agent",
          content: derivedContent || "Stream cancelled by user.",
          timestamp: new Date(),
          blocks: blocks.length > 0 ? blocks : undefined,
        };
      }

      if (message) {
        const finalizedMessage = message;
        if (optionsRef.current.onMessagesForSession) {
          optionsRef.current.onMessagesForSession(sessionId, (prev) => [...prev, finalizedMessage]);
        } else {
          optionsRef.current.onMessages?.((prev) => [...prev, finalizedMessage]);
        }
        if (outcome.kind === "done" && runId) {
          lifecycle.complete(runId, sessionId, finalizedMessage.id);
        }
      }

      // Only the focused session owns the visible turn. Background sessions
      // clean their stash without discarding an unrelated in-progress view.
      if (sessionId === focused || unroutedStandaloneView) {
        clearCurrentTurn();
      }
      backgroundTurnsRef.current.delete(sessionId);
      clearPendingForSession(sessionId);
      optionsRef.current.onLiveTurnForSession?.(sessionId, null);
      emitStatus(sessionId, outcome.kind === "error" ? "error" : "connected");

      if (outcome.kind === "error") {
        if (outcome.code === "API_KEY_MISSING" || outcome.code === "ENTITLEMENT_FAILED") {
          optionsRef.current.onErrorToast?.(outcome.message || "Completion failed.", {
            label: "Open Settings",
            onClick: optionsRef.current.onOpenSettings ?? (() => {}),
          });
        } else if (outcome.code === "AUTH_EXPIRED") {
          optionsRef.current.onErrorToast?.(outcome.message || "Completion failed.", {
            label: "Sign in again",
            onClick: optionsRef.current.onOpenSettings ?? (() => {}),
          });
        } else {
          optionsRef.current.onErrorToast?.(outcome.message || "Completion failed.", {
            label: "Retry",
            onClick: optionsRef.current.onRetry ?? (() => {}),
          });
        }
      }
      return true;
    },
    [
      clearCurrentTurn,
      clearPendingForSession,
      emitStatus,
      flushPendingForSession,
      generateTurnId,
      getFocusedSession,
      lifecycle,
    ]
  );

  /** Exactly-once terminal transition for one run. The owner is terminated
   * before rendering side effects so duplicate terminal events are absorbed
   * even if a callback reenters the hook. */
  const finalizeRun = useCallback(
    (runId: string | null, outcome: FinalizeOutcome): boolean => {
      let sessionId: string | null;
      if (typeof runId === "string") {
        const mapped = lifecycle.sessionOf(runId);
        if (mapped === undefined) return false;
        if (!lifecycle.terminate(runId)) return false;
        sessionId = mapped;
      } else {
        const single = singleActiveSession();
        sessionId = single === undefined ? getFocusedSession() : single;
        if (single !== undefined) lifecycle.terminateSession(single);
      }
      if (outcome.kind !== "done" && runId) {
        pendingVerificationRef.current.delete(runId);
      }
      return finalizeSessionTurn(sessionId, outcome, runId);
    },
    [finalizeSessionTurn, getFocusedSession, lifecycle, singleActiveSession]
  );

  const hasLiveTurnForSession = useCallback(
    (sessionId: string | null): boolean => {
      const hasPendingText = (pendingBySessionRef.current.get(sessionId) ?? "") !== "";
      return sessionId === getFocusedSession()
        ? currentTurnRef.current != null || hasPendingText
        : backgroundTurnsRef.current.has(sessionId) || hasPendingText;
    },
    [getFocusedSession]
  );

  useEffect(() => {
    let cancelled = false;
    let cleanup: (() => void) | null = null;

    (async () => {
      const unlisteners: (() => void)[] = [];

      const track = (p: Promise<() => void>) =>
        p.then((u) => {
          if (cancelled) {
            u();
          } else {
            unlisteners.push(u);
          }
          return u;
        });

      // Channel messages dispatch synchronously to these handlers in send
      // order; global listen() subscriptions stay registered below so app.emit
      // events (approvals, verification) and dev fixtures still reach them.
      const streamHandlers = new Map<string, (event: { payload: unknown }) => void>();
      streamHandlersRef.current = streamHandlers;
      const listenStream = <T>(name: string, callback: (event: { payload: T }) => void) => {
        streamHandlers.set(name, (event) => callback({ payload: event.payload as T }));
        return track(listen<T>(name, callback));
      };

      // Stale-event guard: ignore events whose runId is not in the active
      // set. Multiple tasks may run concurrently, so every started run stays
      // active until done/error/cancel. Events with no runId (e.g. approval-*
      // from the broker, legacy string payloads) pass through to focused.
      // Unknown string runIds are always stale (e.g. post-cancel late events).
      const isStale = (runId: unknown): boolean => {
        if (runId == null) return false;
        if (typeof runId !== "string") return false;
        return !lifecycle.isActive(runId);
      };
      const isBackground = (runId: unknown): boolean => {
        if (typeof runId !== "string") return false;
        const focused = optionsRef.current.sessionId;
        // Standalone callers can omit session routing. An explicit null,
        // however, means the task picker or overview is open: any run for a
        // saved task must still update that task's own turn.
        if (focused === undefined) return false;
        const mapped = lifecycle.sessionOf(runId);
        // Defensive-only: every string-runId caller checks isStale first,
        // which drops unmapped ids, so this is unreachable in practice.
        if (mapped === undefined) return false;
        return mapped !== focused;
      };
      const scheduleSessionFlush = (sessionId: string | null) => {
        if (pendingFrameBySessionRef.current.has(sessionId)) return;
        const handle = scheduleFlush(() => {
          pendingFrameBySessionRef.current.delete(sessionId);
          flushPendingForSession(sessionId);
        });
        pendingFrameBySessionRef.current.set(sessionId, handle);
      };
      const updateCompletedRunMessage = (runId: unknown, update: (message: Message) => Message) => {
        if (typeof runId !== "string") return;
        const target = lifecycle.completedTarget(runId);
        if (!target) return;
        const options = optionsRef.current;
        if (options.onMessageUpdateForSession) {
          options.onMessageUpdateForSession(target.sessionId, target.messageId, update);
        } else {
          options.onMessages?.((prev) => updateMessageById(prev, target.messageId, update));
        }
      };
      const flushBufferedVerification = (runId: string) => {
        const pending = pendingVerificationRef.current.get(runId);
        if (!pending) return;
        pendingVerificationRef.current.delete(runId);
        // Steps must be applied before the verdict: applyVerificationStep ignores
        // steps once verification status is no longer "running".
        for (const bufferedStep of pending.steps) {
          updateCompletedRunMessage(runId, (message) => ({
            ...message,
            verification: applyVerificationStep(message.verification, bufferedStep),
          }));
        }
        if (pending.outcome) {
          const outcome = pending.outcome;
          updateCompletedRunMessage(runId, (message) => ({
            ...message,
            verification: completeVerification(message.verification, outcome),
          }));
          lifecycle.forgetCompleted(runId);
        }
      };
      try {
        await Promise.all([
          listenStream<LlmRetryResetPayload>("llm-retry-reset", ({ payload }) => {
            if (isStale(payload.runId)) return;
            const sessionId = sessionForRun(payload.runId);
            flushPendingForSession(sessionId);
            const reset = (turn: CurrentTurn): CurrentTurn => {
              let remaining = payload.text.length;
              const failedReasoning = new Set(payload.reasoningIds);
              const blocks = turn.blocks.flatMap((block): TurnBlock[] => {
                if (block.kind === "reasoning" && failedReasoning.has(block.id)) return [];
                if (block.kind !== "text") return [block];
                const text = block.text.slice(0, remaining);
                remaining = Math.max(0, remaining - block.text.length);
                return text ? [{ ...block, text }] : [];
              });
              return { ...turn, blocks };
            };
            if (isBackground(payload.runId)) updateBackgroundTurn(sessionId, reset);
            else updateCurrentTurn(reset);
          }),
          listenStream<LlmTokenPayload>("llm-token", (event) => {
            const payload = event.payload;
            const token = typeof payload === "string" ? payload : payload?.token;
            const runId = typeof payload === "string" ? null : payload?.runId;
            if (isStale(runId)) return;
            if (!token) return;
            // Buffer under the run's own session — never a shared buffer —
            // so a token can never be attributed to the wrong session. The
            // scheduled flush routes to the visible turn only while that
            // session is still focused.
            const sessionId = sessionForRun(runId);
            const prev = pendingBySessionRef.current.get(sessionId) ?? "";
            pendingBySessionRef.current.set(sessionId, prev + token);
            scheduleSessionFlush(sessionId);
            if (sessionId !== getFocusedSession()) {
              emitStatus(sessionId, "thinking");
            }
          }),
          listenStream<LlmDonePayload>("llm-done", (event) => {
            const payload = event.payload;
            const runId = typeof payload === "string" ? null : (payload?.runId ?? null);
            const finalized = finalizeRun(runId, {
              kind: "done",
              response: typeof payload === "string" ? payload : payload?.response,
            });
            if (finalized && runId) {
              flushBufferedVerification(runId);
            }
          }),
          listenStream<LlmErrorPayload>("llm-error", (event) => {
            const err = event.payload;
            finalizeRun(err?.runId ?? null, {
              kind: "error",
              code: err?.code,
              message: err?.message,
            });
          }),
          listenStream<LlmCancelledPayload>("llm-cancelled", (event) => {
            const runId = event.payload?.runId;
            if (typeof runId !== "string") return;
            finalizeRun(runId, { kind: "cancelled" });
          }),
          listenStream<LlmToolCallPayload>("llm-tool-call", (event) => {
            const payload = event.payload;
            if (isStale(payload?.runId)) return;
            if (isBackground(payload?.runId)) {
              const sessionId = sessionForRun(payload?.runId);
              flushPendingForSession(sessionId);
              updateBackgroundTurn(sessionId, (turn) => ({
                ...turn,
                blocks: [
                  ...turn.blocks,
                  {
                    kind: "tool",
                    id: payload.id,
                    name: payload.name,
                    arguments: payload.arguments,
                    status: "calling" as const,
                  },
                ],
              }));
              emitStatus(sessionId, "acting");
              return;
            }
            // Flush buffered text before appending a tool block so the
            // visible timeline keeps text before tool calls.
            flushPendingForSession(sessionForRun(payload?.runId));
            updateCurrentTurn((turn) => ({
              ...turn,
              blocks: [
                ...turn.blocks,
                {
                  kind: "tool",
                  id: payload.id,
                  name: payload.name,
                  arguments: payload.arguments,
                  status: "calling" as const,
                },
              ],
            }));
            emitStatus(getFocusedSession(), "acting");
          }),
          listenStream<LlmToolResultPayload>("llm-tool-result", (event) => {
            const payload = event.payload;
            if (isStale(payload?.runId)) return;
            if (isBackground(payload?.runId)) {
              const sessionId = sessionForRun(payload?.runId);
              flushPendingForSession(sessionId);
              updateBackgroundTurn(sessionId, (turn) => {
                const idx = turn.blocks.findIndex(
                  (b): b is TurnBlock & { kind: "tool" } => b.kind === "tool" && b.id === payload.id
                );
                if (idx >= 0) {
                  const blocks = [...turn.blocks];
                  const existing = blocks[idx];
                  if (existing.kind === "tool") {
                    blocks[idx] = {
                      ...existing,
                      result: payload.result,
                      status: "completed",
                    };
                  }
                  return { ...turn, blocks };
                }
                return {
                  ...turn,
                  blocks: [
                    ...turn.blocks,
                    {
                      kind: "tool",
                      id: payload.id,
                      name: payload.name,
                      result: payload.result,
                      status: "completed" as const,
                    },
                  ],
                };
              });
              emitStatus(sessionId, "acting");
              return;
            }
            // Flush buffered text before pairing a tool result so a late
            // text token cannot interleave between a tool call and result.
            flushPendingForSession(sessionForRun(payload?.runId));
            updateCurrentTurn((turn) => {
              const idx = turn.blocks.findIndex(
                (b): b is TurnBlock & { kind: "tool" } => b.kind === "tool" && b.id === payload.id
              );
              if (idx >= 0) {
                const blocks = [...turn.blocks];
                const existing = blocks[idx];
                if (existing.kind === "tool") {
                  blocks[idx] = {
                    ...existing,
                    result: payload.result,
                    status: "completed",
                  };
                }
                return { ...turn, blocks };
              }
              console.warn(
                `[useChatStream] Received llm-tool-result for id "${payload.id}" with no matching llm-tool-call; appending as completed.`,
                { name: payload.name }
              );
              return {
                ...turn,
                blocks: [
                  ...turn.blocks,
                  {
                    kind: "tool",
                    id: payload.id,
                    name: payload.name,
                    result: payload.result,
                    status: "completed" as const,
                  },
                ],
              };
            });
            emitStatus(getFocusedSession(), "acting");
          }),
          listenStream<LlmReasoningPayload>("llm-reasoning", (event) => {
            const { runId, id, text, phase } = event.payload;
            if (isStale(runId)) return;
            if (isBackground(runId)) {
              const sessionId = sessionForRun(runId);
              flushPendingForSession(sessionId);
              updateBackgroundTurn(sessionId, (turn) => {
                const idx = turn.blocks.findIndex(
                  (b): b is Extract<TurnBlock, { kind: "reasoning" }> =>
                    b.kind === "reasoning" && b.id === id
                );
                if (phase === "complete") {
                  if (idx >= 0) {
                    const blocks = [...turn.blocks];
                    blocks[idx] = { kind: "reasoning", id, text, phase: "complete" };
                    return { ...turn, blocks };
                  }
                  return {
                    ...turn,
                    blocks: [...turn.blocks, { kind: "reasoning", id, text, phase: "complete" }],
                  };
                }
                if (idx >= 0) {
                  const blocks = [...turn.blocks];
                  const existing = blocks[idx];
                  if (existing.kind === "reasoning") {
                    blocks[idx] = {
                      ...existing,
                      text: existing.text + text,
                      phase: "delta",
                    };
                  }
                  return { ...turn, blocks };
                }
                return {
                  ...turn,
                  blocks: [...turn.blocks, { kind: "reasoning", id, text, phase: "delta" }],
                };
              });
              return;
            }
            // Flush buffered text before appending/mutating a reasoning
            // block so reasoning does not appear before trailing text.
            flushPendingForSession(sessionForRun(runId));
            updateCurrentTurn((turn) => {
              const idx = turn.blocks.findIndex(
                (b): b is Extract<TurnBlock, { kind: "reasoning" }> =>
                  b.kind === "reasoning" && b.id === id
              );
              if (phase === "complete") {
                // A complete event replaces accumulated deltas with the
                // provider's authoritative text for the same id. A new
                // burst with the same id always starts here, so a
                // previously-completed block is overwritten.
                if (idx >= 0) {
                  const blocks = [...turn.blocks];
                  blocks[idx] = { kind: "reasoning", id, text, phase: "complete" };
                  return { ...turn, blocks };
                }
                return {
                  ...turn,
                  blocks: [...turn.blocks, { kind: "reasoning", id, text, phase: "complete" }],
                };
              }
              if (idx >= 0) {
                const blocks = [...turn.blocks];
                const existing = blocks[idx];
                if (existing.kind === "reasoning") {
                  blocks[idx] = {
                    ...existing,
                    text: existing.text + text,
                    phase: "delta",
                  };
                }
                return { ...turn, blocks };
              }
              return {
                ...turn,
                blocks: [...turn.blocks, { kind: "reasoning", id, text, phase: "delta" }],
              };
            });
          }),
          listenStream<LlmSubagentPayload>("llm-subagent-event", ({ payload }) => {
            const step = payload?.step;
            if (!step) return;
            const { agent, parentId, runId } = payload;
            if (parentId == null) {
              if (agent === "verification" && typeof runId === "string") {
                if (lifecycle.completedTarget(runId)) {
                  updateCompletedRunMessage(runId, (message) => ({
                    ...message,
                    verification: applyVerificationStep(message.verification, step),
                  }));
                } else if (lifecycle.isActive(runId)) {
                  const entry = pendingVerificationRef.current.get(runId) ?? { steps: [] };
                  if (entry.steps.length < 100) {
                    entry.steps.push(step);
                  }
                  pendingVerificationRef.current.set(runId, entry);
                }
              }
              return;
            }
            if (isStale(runId)) return;
            const sessionId = sessionForRun(runId);
            if (step.type === "text") {
              const bySession: PendingSubagentText =
                pendingSubagentTextRef.current.get(sessionId) ?? new Map();
              const prev = bySession.get(parentId)?.text ?? "";
              bySession.set(parentId, { agent, text: prev + step.text });
              pendingSubagentTextRef.current.set(sessionId, bySession);
              scheduleSessionFlush(sessionId);
              return;
            }
            // Buffered report text must land before a reset or a later step.
            flushPendingForSession(sessionId);
            const apply = (turn: CurrentTurn) =>
              applySubagentStepToTurn(turn, parentId, agent, step);
            if (isBackground(runId)) {
              if (!backgroundTurnsRef.current.has(sessionId)) return;
              updateBackgroundTurn(sessionId, apply);
              return;
            }
            if (!currentTurnRef.current) return;
            updateCurrentTurn(apply);
          }),
          track(
            listen<LlmVerificationPayload>("llm-verification", ({ payload }) => {
              if (!payload?.status || typeof payload.runId !== "string") return;
              const runId = payload.runId;
              if (lifecycle.completedTarget(runId)) {
                updateCompletedRunMessage(runId, (message) => ({
                  ...message,
                  verification: completeVerification(message.verification, payload),
                }));
                lifecycle.forgetCompleted(runId);
              } else if (lifecycle.isActive(runId)) {
                const entry = pendingVerificationRef.current.get(runId) ?? { steps: [] };
                entry.outcome = payload;
                pendingVerificationRef.current.set(runId, entry);
              }
            })
          ),
          listenStream<ModelVariantWarningPayload>("llm-model-variant-warning", (event) => {
            optionsRef.current.onErrorToast?.(
              event.payload.message || "Model variant was not available; using Default."
            );
            optionsRef.current.onModelVariantWarning?.(event.payload);
          }),
          track(
            listen<ApprovalRequest>("approval-requested", (event) => {
              // Route the card to the run's owning session; payloads without
              // run_id fall back to the focused session (legacy emitters).
              // Unknown run_ids are stale (post-cancel/completion late events)
              // and are dropped instead of misrouting to focused.
              const runId = event.payload.run_id ?? null;
              if (isStale(runId)) return;
              if (isBackground(runId)) {
                const sid = sessionForRun(runId);
                // Flush buffered text before appending an approval block so
                // the approval card appears after trailing text.
                flushPendingForSession(sid);
                updateBackgroundTurn(sid, (turn) => appendApproval(turn, event.payload));
                return;
              }
              flushPendingForSession(sessionForRun(runId));
              updateCurrentTurn((turn) => appendApproval(turn, event.payload));
            })
          ),
          track(
            listen<ApprovalResolution>("approval-resolved", (event) => {
              const runId = event.payload.run_id ?? null;
              if (isStale(runId)) return;
              const status = event.payload.outcome;
              const approvalId = event.payload.id;
              if (isBackground(runId)) {
                const sid = sessionForRun(runId);
                // Flush buffered text before mutating approval block status.
                flushPendingForSession(sid);
                // No-op when there is no stashed card: avoids resurrecting a
                // completed turn with an empty ghost via lazy creation.
                if (!hasApproval(backgroundTurnsRef.current.get(sid) ?? null, approvalId)) {
                  return;
                }
                updateBackgroundTurn(sid, (turn) => markApprovalResolved(turn, approvalId, status));
                return;
              }
              flushPendingForSession(sessionForRun(runId));
              // No-op when the focused turn has no such card: avoids creating
              // an empty turn on a stale/duplicate resolution.
              if (!hasApproval(currentTurnRef.current, approvalId)) {
                return;
              }
              updateCurrentTurn((turn) => markApprovalResolved(turn, approvalId, status));
            })
          ),
        ]);
      } catch (error) {
        cancelled = true;
        streamHandlers.clear();
        unlisteners.forEach((unlisten) => {
          unlisten();
        });
        throw error;
      }

      cleanup = () => {
        streamHandlers.clear();
        pendingVerificationRef.current.clear();
        unlisteners.forEach((unlisten) => {
          unlisten();
        });
      };

      if (cancelled) {
        cleanup();
        return;
      }
    })();

    return () => {
      cancelled = true;
      // Cancel any pending frame flush so unmount cannot leak buffered text
      // into a later mount or a stale run.
      for (const handle of pendingFrameBySessionRef.current.values()) {
        cancelFrameHandle(handle);
      }
      pendingFrameBySessionRef.current.clear();
      pendingBySessionRef.current.clear();
      pendingSubagentTextRef.current.clear();
      streamHandlersRef.current.clear();
      pendingVerificationRef.current.clear();
      cleanup?.();
    };
  }, [
    updateCurrentTurn,
    finalizeRun,
    flushPendingForSession,
    updateBackgroundTurn,
    emitStatus,
    sessionForRun,
    getFocusedSession,
    lifecycle,
  ]);

  const startStream = useCallback(
    async (opts: StartStreamOptions) => {
      const runId = crypto.randomUUID();
      // Route events by the frontend Session.id so local-only sessions map
      // to a real session instead of null.
      const runSessionId = opts.runSessionId ?? opts.sessionId ?? null;
      lifecycle.start(runId, runSessionId);
      // Starting a new turn for the focused session clears any stashed
      // background turn for that session so a stale live view cannot resurface.
      if (runSessionId === getFocusedSession()) {
        backgroundTurnsRef.current.delete(runSessionId);
        clearPendingForSession(runSessionId);
        optionsRef.current.onLiveTurnForSession?.(runSessionId, null);
      }
      // Stream events arrive on this invocation's Channel in send order; dispatch
      // straight to the handlers instead of re-emitting onto the global event bus
      // (which spawns independent async tasks and can reorder terminal events).
      // Global listeners stay registered for app.emit events and dev fixtures.
      const onEvent = new Channel<{ name: string; payload: unknown }>();
      onEvent.onmessage = (message) => {
        streamHandlersRef.current.get(message.name)?.({ payload: message.payload });
      };
      try {
        await invoke<string>("complete_streaming", {
          provider: opts.provider,
          prompt: opts.prompt,
          ...(opts.image ? { image: opts.image } : {}),
          model: opts.model,
          variant: opts.variant ?? null,
          sessionId: opts.sessionId ?? null,
          invokedSkill: opts.invokedSkill ?? null,
          agentId: opts.agentId ?? null,
          delegatedAgent: opts.delegatedAgent ?? null,
          runId,
          onEvent,
        });
      } catch (error) {
        // Transport failures produce no terminal event, so ownership must end
        // here rather than orphaning the run. Backend LlmErrorDto rejections
        // are paired with llm-error; that event is the terminal transition.
        if (!isBackendStreamError(error)) lifecycle.terminate(runId);
        throw error;
      }
      return runId;
    },
    [clearPendingForSession, getFocusedSession, lifecycle]
  );

  const cancelStreamForSession = useCallback(
    async (targetSessionId: string | null) => {
      const sid = targetSessionId ?? optionsRef.current.sessionId ?? null;
      const targetRun = lifecycle.latestRunForSession(sid);
      // No active run and no live turn: no-op (preserve legacy behavior).
      if (!targetRun && !hasLiveTurnForSession(sid)) return;

      if (!targetRun) {
        // Rare legacy edge: a visible/stashed turn exists without a run id
        // (runId-less legacy traffic). There is no lifecycle key for the
        // llm-cancelled event to target, so keep the old local finalizer.
        if (sid) {
          try {
            await invoke<void>("cancel_streaming", { sessionId: sid });
          } catch {
            // best-effort; local finalization below is the fallback
          }
        }
        if (hasLiveTurnForSession(sid)) {
          finalizeSessionTurn(sid, { kind: "cancelled" }, null);
        }
        return;
      }

      try {
        await invoke<void>("cancel_streaming", { sessionId: sid, runId: targetRun });
        // Success is deliberately thin: the backend's run-keyed llm-cancelled
        // event performs finalization, wherever focus moves meanwhile.
      } catch {
        // If the cancel command never reached the backend there will be no
        // llm-cancelled event. The owner absorbs a duplicate if one raced in.
        finalizeRun(targetRun, { kind: "cancelled" });
      }
    },
    [finalizeRun, finalizeSessionTurn, hasLiveTurnForSession, lifecycle]
  );

  const cancelStream = useCallback(async () => {
    await cancelStreamForSession(optionsRef.current.sessionId ?? null);
  }, [cancelStreamForSession]);

  const resolveApproval = useCallback(async (id: string, decision: ApprovalDecision) => {
    // Default to invoking the Tauri command if the consumer did not supply
    // a custom resolver. This keeps the hook self-contained for simple
    // chat views while letting callers swap in test fakes.
    if (optionsRef.current.onResolveApproval) {
      await optionsRef.current.onResolveApproval(id, decision);
      return;
    }
    await invoke("resolve_approval_request", { id, decision });
  }, []);

  const resetStream = useCallback(() => {
    const focused = getFocusedSession();
    clearPendingForSession(focused);
    currentTurnRef.current = null;
    setFocusedTurn(null);
    backgroundTurnsRef.current.delete(focused);
    optionsRef.current.onLiveTurnForSession?.(focused, null);
  }, [clearPendingForSession, getFocusedSession]);

  return {
    currentTurn: focusedTurn?.sessionId === focusedSessionId ? focusedTurn.turn : null,
    startStream,
    resetStream,
    cancelStream,
    cancelStreamForSession,
    resolveApproval,
  };
}
