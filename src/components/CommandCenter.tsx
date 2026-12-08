import { ArrowUpRight, CircleDot, Folder, Plus, Search, SlidersHorizontal } from "lucide-react";
import { useEffect, useState } from "react";
import { formatCount, normalizeSingleLineText, pluralizeCount } from "../lib/format";
import {
  ACTIVITY_LABELS,
  activityFor,
  buildRailLayout,
  formatElapsed,
  formatRelativeTime,
  holdRailLayout,
  type RailLayout,
  railOrder,
  type SessionActivityMap,
  sessionActivityPreview,
  sessionModelLabel,
} from "../sessionActivity";
import type { CurrentTurn, Session, Workspace } from "../types";
import { Button } from "./ui/button";

interface CommandCenterProps {
  sessions: Session[];
  activityBySession: SessionActivityMap;
  liveTurnsBySession: Record<string, CurrentTurn | null>;
  workspaces: Workspace[];
  loading?: boolean;
  onSelect: (session: Session) => void;
  /** Fired on hover/focus intent so a click can resolve instantly. */
  onPrefetchSession?: (session: Session) => void;
  onNewTask: () => void;
  onManageWorkspaces: () => void;
}

type TaskFilter = "all" | "running" | "needs-you";

export function CommandCenter({
  sessions,
  activityBySession,
  liveTurnsBySession,
  workspaces,
  loading = false,
  onSelect,
  onPrefetchSession,
  onNewTask,
  onManageWorkspaces,
}: CommandCenterProps) {
  const [filter, setFilter] = useState<TaskFilter>("all");
  const [workspaceId, setWorkspaceId] = useState("");
  const [search, setSearch] = useState("");
  const [visibleRowLimit, setVisibleRowLimit] = useState(80);
  const [showAllActiveCards, setShowAllActiveCards] = useState(false);
  const [heldLayout, setHeldLayout] = useState<RailLayout | null>(null);
  const [now, setNow] = useState(Date.now);
  const running = sessions.filter(
    (session) => activityFor(activityBySession, session.id).state === "running"
  ).length;
  const needsYou = sessions.filter(
    (session) => activityFor(activityBySession, session.id).needsYou
  ).length;
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), running > 0 ? 1000 : 30_000);
    return () => window.clearInterval(timer);
  }, [running]);

  const projectName = (session: Session) =>
    workspaces.find((workspace) => workspace.id === session.workspaceId)?.name ??
    session.workspaceId ??
    "Unscoped";
  const activeCards = sessions
    .filter((session) => {
      const state = activityFor(activityBySession, session.id).state;
      return state === "running" || state === "needs-approval";
    })
    // Needs-you first, like the list below: human-blocked work leads.
    .sort(
      (a, b) =>
        Number(activityFor(activityBySession, b.id).needsYou) -
        Number(activityFor(activityBySession, a.id).needsYou)
    );
  const query = search.trim().toLowerCase();
  const visible = sessions.filter((session) => {
    const activity = activityFor(activityBySession, session.id);
    return (
      (!workspaceId || session.workspaceId === workspaceId) &&
      (filter === "all" ||
        (filter === "running" ? activity.state === "running" : activity.needsYou)) &&
      (!query ||
        `${session.title} ${projectName(session)} ${sessionModelLabel(session)}`
          .toLowerCase()
          .includes(query))
    );
  });
  const liveLayout = buildRailLayout(visible, activityBySession);
  const ordered = railOrder(heldLayout ? holdRailLayout(heldLayout, liveLayout) : liveLayout);
  const visibleOrdered = ordered.slice(0, visibleRowLimit);
  const remainingRows = ordered.length - visibleOrdered.length;
  const visibleActiveCards = showAllActiveCards ? activeCards : activeCards.slice(0, 12);

  return (
    <main className="command-center" aria-label="Command center">
      <header className="command-center-heading">
        <div>
          <div className="command-center-eyebrow">All workspaces</div>
          <h1>Command center</h1>
          <p>Monitor your tasks across every workspace.</p>
        </div>
        <Button className="command-primary" onClick={onNewTask}>
          <Plus size={15} aria-hidden="true" /> New task
        </Button>
      </header>

      <section className="command-center-pulse" aria-label="Across all workspaces">
        <span className="tabular-nums">
          <span className={`live-dot${running ? " is-running" : ""}`} />{" "}
          {running ? `${formatCount(running)} running` : "No tasks running"}
        </span>
        <span className={`tabular-nums${needsYou ? " attention-text" : ""}`}>
          <CircleDot size={13} aria-hidden="true" />{" "}
          {needsYou
            ? `${formatCount(needsYou)} need${needsYou === 1 ? "s" : ""} you`
            : "You're all caught up"}
        </span>
        <button type="button" onClick={onManageWorkspaces} className="tabular-nums">
          <Folder size={13} aria-hidden="true" /> {pluralizeCount(workspaces.length, "workspace")}
          <ArrowUpRight size={12} aria-hidden="true" />
        </button>
      </section>

      <section className="command-task-section" aria-label="Task overview">
        {activeCards.length > 0 && (
          <div className="running-cards">
            <div className="running-cards-head">
              <h2>Active now</h2>
              <span>needs-you first — click a card to open full detail</span>
            </div>
            <div className="running-card-grid">
              {visibleActiveCards.map((session) => {
                const activity = activityFor(activityBySession, session.id);
                const title = normalizeSingleLineText(session.title) || "Untitled";
                const workspaceName = normalizeSingleLineText(projectName(session)) || "Unscoped";
                const preview = sessionActivityPreview(session, liveTurnsBySession[session.id])
                  .replace(/\s+/g, " ")
                  .slice(0, 140);
                return (
                  <button
                    key={session.id}
                    type="button"
                    className={`running-card is-${activity.state}`}
                    onClick={() => onSelect(session)}
                    onPointerEnter={() => onPrefetchSession?.(session)}
                    onFocus={() => onPrefetchSession?.(session)}
                    aria-label={`Open ${title} in ${workspaceName}, ${ACTIVITY_LABELS[activity.state].toLowerCase()}`}
                  >
                    <span className="running-card-top">
                      <span className={`task-status is-${activity.state}`}>
                        <span className="live-dot" />
                        {ACTIVITY_LABELS[activity.state]}
                      </span>
                      <span className="running-card-age tabular-nums">
                        {activity.state === "running" && activity.runStartedAt !== undefined
                          ? formatElapsed(now - activity.runStartedAt)
                          : formatRelativeTime(session.timestamp, now)}
                      </span>
                    </span>
                    <strong dir="auto">{title}</strong>
                    <span className="running-card-preview" dir="auto">
                      {preview}
                    </span>
                    <span className="running-card-meta">
                      <span dir="auto">
                        {workspaceName} · {sessionModelLabel(session)}
                      </span>
                      <span aria-hidden="true">
                        {activity.needsYou ? "Open to review ↗" : "Open ↗"}
                      </span>
                    </span>
                  </button>
                );
              })}
            </div>
            {activeCards.length > visibleActiveCards.length && (
              <div className="mt-2">
                <button
                  type="button"
                  className="text-caption font-mono text-accent-structure hover:underline"
                  onClick={() => setShowAllActiveCards(true)}
                >
                  Show all {formatCount(activeCards.length)} active cards
                </button>
              </div>
            )}
          </div>
        )}
        {sessions.length > 0 && (
          <>
            <div className="command-task-toolbar">
              <fieldset className="command-filters" aria-label="Filter tasks">
                {(
                  [
                    ["all", "All tasks", sessions.length],
                    ["running", "Running", running],
                    ["needs-you", "Needs you", needsYou],
                  ] as const
                ).map(([value, label, count]) => (
                  <button
                    key={value}
                    type="button"
                    aria-pressed={filter === value}
                    onClick={() => {
                      setFilter(value);
                      setVisibleRowLimit(80);
                    }}
                  >
                    {label}
                    <span>{formatCount(count)}</span>
                  </button>
                ))}
              </fieldset>
              <div className="command-task-tools">
                <label className="command-search">
                  <Search size={14} aria-hidden="true" />
                  <input
                    aria-label="Search all tasks"
                    placeholder="Search tasks…"
                    value={search}
                    enterKeyHint="search"
                    autoCapitalize="none"
                    autoCorrect="off"
                    spellCheck={false}
                    onChange={(event) => {
                      setSearch(event.target.value);
                      setVisibleRowLimit(80);
                    }}
                  />
                </label>
                <label className="command-workspace-filter">
                  <SlidersHorizontal size={13} aria-hidden="true" />
                  <select
                    aria-label="Filter by workspace"
                    value={workspaceId}
                    onChange={(event) => {
                      setWorkspaceId(event.target.value);
                      setVisibleRowLimit(80);
                    }}
                  >
                    <option value="">All workspaces</option>
                    {workspaces.map((workspace) => (
                      <option key={workspace.id} value={workspace.id}>
                        {workspace.name}
                      </option>
                    ))}
                  </select>
                </label>
              </div>
            </div>
            <div className="command-task-columns" aria-hidden="true">
              <span>Task / latest activity</span>
              <span>Workspace</span>
              <span>Status</span>
              <span>Updated</span>
            </div>
            <ul
              className="command-task-list"
              aria-label="All workspace tasks"
              onPointerEnter={() => setHeldLayout(liveLayout)}
              onPointerLeave={() => setHeldLayout(null)}
            >
              {visibleOrdered.map((session) => {
                const activity = activityFor(activityBySession, session.id);
                const title = normalizeSingleLineText(session.title) || "Untitled";
                const workspaceName = normalizeSingleLineText(projectName(session)) || "Unscoped";
                const preview = sessionActivityPreview(session, liveTurnsBySession[session.id]);
                return (
                  <li key={session.id}>
                    <button
                      type="button"
                      className={`command-task-row is-${activity.state}`}
                      onClick={() => onSelect(session)}
                      onPointerEnter={() => onPrefetchSession?.(session)}
                      onFocus={() => onPrefetchSession?.(session)}
                      aria-label={`Open ${title} in ${workspaceName}`}
                    >
                      <span className="command-task-content">
                        <span className="command-task-icon">
                          <CircleDot size={16} aria-hidden="true" />
                        </span>
                        <span className="command-task-copy">
                          <strong dir="auto">{title}</strong>
                          <span className="command-task-preview" dir="auto">
                            {preview.replace(/\s+/g, " ").slice(0, 180)}
                          </span>
                          <span className="command-task-model">{sessionModelLabel(session)}</span>
                        </span>
                      </span>
                      <span className="command-task-project" title={workspaceName}>
                        <Folder size={13} aria-hidden="true" />
                        <span dir="auto">{workspaceName}</span>
                      </span>
                      <span className={`task-status is-${activity.state}`}>
                        <span className="live-dot" />
                        {ACTIVITY_LABELS[activity.state]}
                      </span>
                      <span className="command-task-age">
                        {activity.state === "running" && activity.runStartedAt !== undefined
                          ? formatElapsed(now - activity.runStartedAt)
                          : formatRelativeTime(session.timestamp, now)}
                        <ArrowUpRight size={13} aria-hidden="true" />
                      </span>
                    </button>
                  </li>
                );
              })}
            </ul>
            {remainingRows > 0 && (
              <div className="mt-3 flex justify-center">
                <button
                  type="button"
                  className="rounded-lg border border-surface-overlay bg-surface-elevated px-3.5 py-2 font-mono text-caption text-text-secondary hover:text-text-primary cursor-pointer"
                  onClick={() => setVisibleRowLimit((limit) => limit + 80)}
                >
                  Show {formatCount(Math.min(80, remainingRows))} more ({formatCount(remainingRows)}{" "}
                  remaining)
                </button>
              </div>
            )}
          </>
        )}
        {loading && sessions.length === 0 && (
          <div role="status" aria-busy="true" aria-label="Loading workspace tasks">
            <div className="command-task-toolbar" aria-hidden="true">
              <fieldset className="command-filters opacity-60" disabled>
                <button type="button" aria-pressed="true">
                  All tasks <span>0</span>
                </button>
                <button type="button" aria-pressed="false">
                  Running <span>0</span>
                </button>
                <button type="button" aria-pressed="false">
                  Needs you <span>0</span>
                </button>
              </fieldset>
              <div className="command-task-tools opacity-60">
                <label className="command-search">
                  <Search size={14} aria-hidden="true" />
                  <input disabled placeholder="Search tasks…" value="" readOnly />
                </label>
                <label className="command-workspace-filter">
                  <SlidersHorizontal size={13} aria-hidden="true" />
                  <select disabled value="">
                    <option value="">All workspaces</option>
                  </select>
                </label>
              </div>
            </div>
            <div className="command-task-columns" aria-hidden="true">
              <span>Task / latest activity</span>
              <span>Workspace</span>
              <span>Status</span>
              <span>Updated</span>
            </div>
            <ul className="command-task-list" aria-hidden="true">
              {["sk-1", "sk-2", "sk-3", "sk-4"].map((id) => (
                <li key={id}>
                  <div className="command-task-row is-idle animate-pulse motion-reduce:animate-none">
                    <span className="command-task-content">
                      <span className="command-task-icon">
                        <CircleDot size={16} />
                      </span>
                      <span className="command-task-copy">
                        <span className="block h-4 w-56 max-w-[75%] rounded bg-surface-overlay" />
                        <span className="mt-1.5 block h-3 w-40 max-w-[60%] rounded bg-surface-elevated" />
                        <span className="mt-1.5 block h-3 w-24 rounded bg-surface-elevated" />
                      </span>
                    </span>
                    <span className="command-task-project">
                      <span className="block h-3.5 w-20 rounded bg-surface-elevated" />
                    </span>
                    <span className="h-5 w-14 rounded-full bg-surface-elevated" />
                    <span className="command-task-age">
                      <span className="block h-3.5 w-8 rounded bg-surface-elevated" />
                    </span>
                  </div>
                </li>
              ))}
            </ul>
          </div>
        )}
        {!loading && visible.length === 0 && (
          <div className="command-empty">
            <CircleDot size={28} strokeWidth={1} aria-hidden="true" />
            <h2>{sessions.length === 0 ? "Start your first task" : "No tasks in this view"}</h2>
            <p>
              {sessions.length === 0
                ? "Choose a workspace, describe the work, and follow its progress here."
                : "Try another workspace, status, or search."}
            </p>
            {sessions.length > 0 && (
              <button
                type="button"
                onClick={() => {
                  setSearch("");
                  setFilter("all");
                  setWorkspaceId("");
                }}
              >
                Show all tasks
              </button>
            )}
          </div>
        )}
        {sessions.length > 0 && (
          <footer className="command-task-footer">
            <span>{pluralizeCount(visible.length, "task")} in view</span>
            <span>Sessions keep running when you switch.</span>
          </footer>
        )}
      </section>
    </main>
  );
}

/** A compact view of other tasks stays visible beside the focused conversation. */
export function LiveTaskMonitor({
  sessions,
  activityBySession,
  liveTurnsBySession,
  workspaces,
  onSelect,
  onPrefetchSession,
  onNewTask,
  onManageWorkspaces,
  activeSessionId,
}: CommandCenterProps & { activeSessionId: string | null }) {
  const [heldLayout, setHeldLayout] = useState<RailLayout | null>(null);
  const [now, setNow] = useState(Date.now);
  const live = sessions.filter(
    (session) =>
      session.id !== activeSessionId &&
      (activityFor(activityBySession, session.id).needsYou ||
        activityFor(activityBySession, session.id).state === "running")
  );
  useEffect(() => {
    if (live.length === 0) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [live.length]);
  const liveLayout = buildRailLayout(live, activityBySession);
  const ordered = railOrder(heldLayout ? holdRailLayout(heldLayout, liveLayout) : liveLayout);
  if (live.length === 0) return null;
  const visibleLive = ordered.slice(0, 20);
  return (
    <aside
      className="live-task-monitor"
      aria-label="Other active tasks"
      onPointerEnter={() => setHeldLayout(liveLayout)}
      onPointerLeave={() => setHeldLayout(null)}
    >
      <header>
        <span className="live-dot" />
        <h2>Happening elsewhere</h2>
        <span>{formatCount(live.length)}</span>
      </header>
      <p>Your other projects are still moving.</p>
      {visibleLive.map((session) => {
        const activity = activityFor(activityBySession, session.id);
        const title = normalizeSingleLineText(session.title) || "Untitled";
        const projectNameText =
          normalizeSingleLineText(
            workspaces.find((workspace) => workspace.id === session.workspaceId)?.name ??
              session.workspaceId ??
              "Unscoped"
          ) || "Unscoped";
        return (
          <button
            type="button"
            key={session.id}
            onClick={() => onSelect(session)}
            onPointerEnter={() => onPrefetchSession?.(session)}
            onFocus={() => onPrefetchSession?.(session)}
            className="live-task-item"
          >
            <span className="live-task-project">
              <Folder size={12} aria-hidden="true" />
              <span className="live-task-project-text" dir="auto">
                {projectNameText}
              </span>
            </span>
            <strong dir="auto">{title}</strong>
            <span className="live-task-statusrow">
              <span className={`task-status is-${activity.state}`}>
                <span className="live-dot" />
                {ACTIVITY_LABELS[activity.state]}
              </span>
              <span className="live-task-age">
                {activity.state === "running" && activity.runStartedAt !== undefined
                  ? formatElapsed(now - activity.runStartedAt)
                  : formatRelativeTime(session.timestamp, now)}
              </span>
            </span>
            <span className="live-task-preview" dir="auto">
              {sessionActivityPreview(session, liveTurnsBySession[session.id])
                .replace(/\s+/g, " ")
                .slice(0, 160)}
            </span>
            <span className="live-task-open">
              Open task <ArrowUpRight size={12} aria-hidden="true" />
            </span>
          </button>
        );
      })}
      {ordered.length > visibleLive.length && (
        <div className="px-1 text-caption font-mono text-text-muted">
          +{formatCount(ordered.length - visibleLive.length)} more in Command center
        </div>
      )}
      <button type="button" className="live-task-new" onClick={onNewTask}>
        <Plus size={14} aria-hidden="true" /> Start another task
      </button>
      <button type="button" className="live-task-new" onClick={onManageWorkspaces}>
        <Folder size={14} aria-hidden="true" /> Manage workspaces
      </button>
    </aside>
  );
}
