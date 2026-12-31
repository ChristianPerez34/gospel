import { formatLiveToolActivity } from "./toolActivityCards";
import type { AgentStatus, CurrentTurn, Session } from "./types";

/** What a session is doing, as the user sees it in the task rail. */
export type SessionActivityState = "needs-approval" | "failed" | "new-reply" | "running" | "idle";

export interface SessionActivity {
  state: SessionActivityState;
  /** Waiting on the user: a pending approval, unresolved failure or unread reply. */
  needsYou: boolean;
  /** Epoch ms when the current run started; only set while running. */
  runStartedAt?: number;
}

export type SessionActivityMap = Record<string, SessionActivity>;

export interface SessionActivityInput {
  activeSessionId: string | null;
  currentTurn: CurrentTurn | null;
  liveTurnsBySession: Record<string, CurrentTurn | null>;
  statusBySession: Record<string, AgentStatus>;
  streamingSessionIds: string[];
  unreadSessionIds: string[];
  runStartedAtBySession?: Record<string, number>;
}

/** Display label for a session's model: "gpt-4o" or "gpt-4o · fast". */
export function sessionModelLabel(session: Session): string {
  return session.variant ? `${session.model} · ${session.variant}` : session.model;
}

/** "1 session needs you" / "3 sessions need you". */
export function needsYouLabel(count: number): string {
  return `${count} ${count === 1 ? "session needs" : "sessions need"} you`;
}

export const ACTIVITY_LABELS: Record<SessionActivityState, string> = {
  "needs-approval": "Needs approval",
  failed: "Failed",
  "new-reply": "New reply",
  running: "Running",
  idle: "Idle",
};

const IDLE_ACTIVITY: SessionActivity = { state: "idle", needsYou: false };

export function activityFor(activity: SessionActivityMap, sessionId: string): SessionActivity {
  return activity[sessionId] ?? IDLE_ACTIVITY;
}

/** Show useful work without exposing ephemeral reasoning or raw tool arguments. */
export function sessionActivityPreview(session: Session, turn?: CurrentTurn | null): string {
  const approval = turn?.blocks.find(
    (block) => block.kind === "approval" && block.status === "pending"
  );
  if (approval?.kind === "approval") return approval.title.trim().replace(/\s+/g, " ");
  const tool = turn?.blocks.findLast(
    (block) => block.kind === "tool" && block.status === "calling"
  );
  if (tool?.kind === "tool") return formatLiveToolActivity(tool, false).trim().replace(/\s+/g, " ");
  const text = turn?.blocks.findLast((block) => block.kind === "text" && block.text.trim());
  if (text?.kind === "text") return text.text.trim().replace(/\s+/g, " ");
  if (turn) return "Working on your task…";
  return (
    session.messages[session.messages.length - 1]?.content.trim().replace(/\s+/g, " ") ||
    "Open conversation to continue"
  );
}

function hasPendingApproval(turn: CurrentTurn | null | undefined): boolean {
  return (
    turn?.blocks.some((block) => block.kind === "approval" && block.status === "pending") ?? false
  );
}

function stateFor(
  needsApproval: boolean,
  running: boolean,
  failed: boolean,
  unread: boolean
): SessionActivityState {
  if (needsApproval) return "needs-approval";
  if (running) return "running";
  if (failed) return "failed";
  if (unread) return "new-reply";
  return "idle";
}

export function deriveSessionActivity(
  sessions: Session[],
  input: SessionActivityInput
): SessionActivityMap {
  const streaming = new Set(input.streamingSessionIds);
  const unreadIds = new Set(input.unreadSessionIds);
  const activity: SessionActivityMap = {};
  for (const { id, status } of sessions) {
    // The focused session's live turn is `currentTurn`; its liveTurnsBySession
    // entry can be a stale stash from before it was focused.
    const turn = id === input.activeSessionId ? input.currentTurn : input.liveTurnsBySession[id];
    const needsApproval = hasPendingApproval(turn);
    const running = streaming.has(id);
    const unread = unreadIds.has(id);
    const state = stateFor(
      needsApproval,
      running,
      (input.statusBySession[id] ?? status) === "error",
      unread
    );
    activity[id] = {
      state,
      needsYou: state === "needs-approval" || state === "failed" || state === "new-reply",
      runStartedAt: running ? input.runStartedAtBySession?.[id] : undefined,
    };
  }
  return activity;
}

export interface RailLayout {
  needsYou: Session[];
  running: Session[];
  recent: Session[];
}

function sessionTime(session: Session): number {
  const time = session.timestamp.getTime();
  return Number.isNaN(time) ? -Infinity : time;
}

/**
 * Sessions waiting on the user come first (approvals, failures, then replies), then
 * running sessions, then recent sessions, each ordered most recent first and
 * preserving input order on equal timestamps.
 */
export function buildRailLayout(sessions: Session[], activity: SessionActivityMap): RailLayout {
  const approvals: Session[] = [];
  const failures: Session[] = [];
  const otherNeedsYou: Session[] = [];
  const running: Session[] = [];
  const recent: Session[] = [];

  for (const session of [...sessions].sort((a, b) => sessionTime(b) - sessionTime(a) || 0)) {
    const { state, needsYou } = activityFor(activity, session.id);
    if (needsYou) {
      if (state === "needs-approval") approvals.push(session);
      else if (state === "failed") failures.push(session);
      else otherNeedsYou.push(session);
      continue;
    }
    if (state === "running") {
      running.push(session);
      continue;
    }
    recent.push(session);
  }

  return { needsYou: [...approvals, ...failures, ...otherNeedsYou], running, recent };
}

/** Top-to-bottom order of the rail, used for keyboard navigation. */
export function railOrder(layout: RailLayout): Session[] {
  return [...layout.needsYou, ...layout.running, ...layout.recent];
}

/**
 * Keep the held layout's order while it still holds exactly the same sessions,
 * swapping in the latest session data. Any added or removed session releases
 * the hold.
 */
export function holdRailLayout(held: RailLayout, next: RailLayout): RailLayout {
  const latest = new Map(railOrder(next).map((session) => [session.id, session]));
  const heldOrder = railOrder(held);
  if (heldOrder.length !== latest.size || heldOrder.some((session) => !latest.has(session.id))) {
    return next;
  }
  const refresh = (items: Session[]) => items.map((session) => latest.get(session.id) ?? session);
  return {
    needsYou: refresh(held.needsYou),
    running: refresh(held.running),
    recent: refresh(held.recent),
  };
}

/** The session one step away from the current one, wrapping at either end. */
export function stepSession(
  order: Session[],
  currentId: string | null | undefined,
  step: 1 | -1
): Session | null {
  if (order.length === 0) return null;
  const index = order.findIndex((session) => session.id === currentId);
  if (index === -1) return step === 1 ? order[0] : order[order.length - 1];
  return order[(index + step + order.length) % order.length];
}

/** Start at the highest priority, even when the current task is lower in the queue. */
export function nextSessionNeedingYou(
  order: Session[],
  activity: SessionActivityMap,
  currentId: string | null | undefined
): Session | null {
  const pending = order.filter((item) => item.id !== currentId && activity[item.id]?.needsYou);
  return buildRailLayout(pending, activity).needsYou[0] ?? null;
}

const MINUTE = 60 * 1000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const relativeTimeFormatter = new Intl.RelativeTimeFormat("en", {
  numeric: "auto",
  style: "narrow",
});

/** Compact age for a rail row: "now", "5m", "3h", "2d", then a short date. */
export function formatRelativeTime(timestamp: Date, now: number): string {
  const time = timestamp.getTime();
  if (Number.isNaN(time) || time <= 0) return "";
  const diff = now - time;
  if (diff < 0) {
    const ahead = -diff;
    if (ahead < MINUTE) return "now";
    if (ahead < HOUR) return relativeTimeFormatter.format(Math.ceil(ahead / MINUTE), "minute");
    if (ahead < DAY) return relativeTimeFormatter.format(Math.ceil(ahead / HOUR), "hour");
    if (ahead < 7 * DAY) return relativeTimeFormatter.format(Math.ceil(ahead / DAY), "day");
  } else {
    if (diff < MINUTE) return "now";
    if (diff < HOUR) return `${Math.floor(diff / MINUTE)}m`;
    if (diff < DAY) return `${Math.floor(diff / HOUR)}h`;
    if (diff < 7 * DAY) return `${Math.floor(diff / DAY)}d`;
  }
  const sameYear = timestamp.getFullYear() === new Date(now).getFullYear();
  const includeYear = !sameYear && Math.abs(diff) > 180 * DAY;
  return timestamp.toLocaleDateString([], {
    month: "short",
    day: "numeric",
    ...(includeYear ? { year: "numeric" } : {}),
  });
}

/** Elapsed run time: "12s", "1m 12s", "1h 5m". */
export function formatElapsed(ms: number): string {
  const totalSeconds = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;
  if (hours > 0) return `${hours}h ${minutes}m`;
  if (minutes > 0) return `${minutes}m ${seconds}s`;
  return `${seconds}s`;
}
