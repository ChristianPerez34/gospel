import {
  ChevronDown,
  ChevronRight,
  Cpu,
  Folder,
  Layers,
  LayoutDashboard,
  PanelLeft,
  Settings2,
  Shield,
  Sparkles,
  Zap,
} from "lucide-react";
import { type RefObject, useEffect, useRef, useState } from "react";
import { formatCount, normalizeSingleLineText, pluralizeCount } from "../lib/format";
import { needsYouLabel } from "../sessionActivity";
import type { AgentStatus, AutonomyMode, Workspace, WorkspaceGitContext } from "../types";
import { GitContextBadge } from "./GitContextBadge";
import { StatusIndicator } from "./StatusIndicator";

interface TopBarProps {
  workspace: Workspace;
  workspaceLoading?: boolean;
  gitContext?: WorkspaceGitContext | null;
  sessionTitle: string;
  model: string;
  status: AgentStatus;
  autonomyMode?: AutonomyMode;
  onToggleAutonomy?: () => void;
  allowedRuleCount?: number;
  onWorkspaceSwitch: () => void;
  onSessionTitleChange: (title: string) => void;
  onToggleSessions: () => void;
  onOpenSettings: () => void;
  sessionsOpen: boolean;
  needsYouCount?: number;
  sessionToggleRef?: RefObject<HTMLButtonElement>;
  overviewOpen?: boolean;
  taskSetupOpen?: boolean;
  onOpenOverview?: () => void;
  runningTaskCount?: number;
  showWorkspaceSwitch?: boolean;
  onOpenCommandPalette?: () => void;
}

function SessionTitleControl({
  globalView,
  taskSetupOpen,
  sessionTitle,
  onSessionTitleChange,
}: {
  globalView: boolean;
  taskSetupOpen: boolean;
  sessionTitle: string;
  onSessionTitleChange: (title: string) => void;
}) {
  const [editing, setEditing] = useState(false);
  const [title, setTitle] = useState(sessionTitle);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    setTitle(sessionTitle);
  }, [sessionTitle]);

  useEffect(() => {
    if (editing) {
      inputRef.current?.focus();
      inputRef.current?.select();
    }
  }, [editing]);

  const handleSubmit = () => {
    const next = title.trim();
    if (next && next !== sessionTitle) onSessionTitleChange(next);
    else setTitle(sessionTitle);
    setEditing(false);
  };

  if (globalView) {
    return <span className="topbar-overview-label">{taskSetupOpen ? "New task" : "Overview"}</span>;
  }

  if (editing) {
    return (
      <input
        ref={inputRef}
        className="topbar-session-title topbar-title-input"
        value={title}
        enterKeyHint="done"
        onChange={(event) => setTitle(event.target.value)}
        onBlur={handleSubmit}
        onKeyDown={(event) => {
          if (event.key === "Enter") handleSubmit();
          if (event.key === "Escape") {
            setTitle(sessionTitle);
            setEditing(false);
          }
        }}
        aria-label="Session title"
      />
    );
  }

  const displayTitle = normalizeSingleLineText(sessionTitle) || "Untitled task";

  return (
    <button
      type="button"
      className="topbar-session-title"
      dir="auto"
      onClick={() => setEditing(true)}
      aria-label="Edit session title"
      title={displayTitle}
    >
      {displayTitle}
    </button>
  );
}

function WorkspaceScopeControl({
  showWorkspaceSwitch,
  overviewOpen,
  workspace,
  workspaceLoading = false,
  onWorkspaceSwitch,
}: {
  showWorkspaceSwitch: boolean;
  overviewOpen: boolean;
  workspace: Workspace;
  workspaceLoading?: boolean;
  onWorkspaceSwitch: () => void;
}) {
  const workspaceLabel =
    workspaceLoading && !workspace.id
      ? "Loading…"
      : normalizeSingleLineText(workspace.name) || "No workspace";
  if (showWorkspaceSwitch) {
    return (
      <button
        type="button"
        className="topbar-workspace-control"
        onClick={onWorkspaceSwitch}
        aria-label={workspaceLoading && !workspace.id ? "Loading workspace" : "Switch workspace"}
        title={workspace.path || "Choose a workspace"}
      >
        <Folder size={14} strokeWidth={1.6} aria-hidden="true" />
        <span
          className={`topbar-workspace-text${workspaceLoading && !workspace.id ? " text-text-muted" : ""}`}
          dir="auto"
        >
          {workspaceLabel}
        </span>
        <ChevronDown size={12} aria-hidden="true" />
      </button>
    );
  }
  if (overviewOpen) {
    return (
      <span className="topbar-scope">
        <LayoutDashboard size={14} strokeWidth={1.6} aria-hidden="true" />
        All workspaces
      </span>
    );
  }
  return (
    <span className="topbar-scope" title={workspace.path}>
      <Folder size={14} strokeWidth={1.6} aria-hidden="true" />
      <span className="topbar-workspace-text" dir="auto">
        {workspaceLabel}
      </span>
    </span>
  );
}

export function TopBar({
  workspace,
  workspaceLoading = false,
  gitContext,
  sessionTitle,
  model,
  status,
  autonomyMode = "ask",
  onToggleAutonomy,
  allowedRuleCount = 0,
  onWorkspaceSwitch,
  onSessionTitleChange,
  onToggleSessions,
  onOpenSettings,
  sessionsOpen,
  needsYouCount = 0,
  sessionToggleRef,
  overviewOpen = false,
  taskSetupOpen = false,
  onOpenOverview,
  runningTaskCount = 0,
  showWorkspaceSwitch = true,
  onOpenCommandPalette,
}: TopBarProps) {
  const needsYouText = needsYouLabel(needsYouCount);
  const taskButtonLabel = needsYouCount > 0 ? `Toggle tasks, ${needsYouText}` : "Toggle tasks";
  const globalView = overviewOpen || taskSetupOpen;
  return (
    <header className="app-topbar inset-topbar" data-navigation-open={sessionsOpen}>
      <div className="inset-topbar-left">
        <button
          type="button"
          ref={sessionToggleRef}
          className="shell-icon-button topbar-navigation-toggle"
          onClick={onToggleSessions}
          aria-label={taskButtonLabel}
          aria-pressed={sessionsOpen}
          title={sessionsOpen ? "Hide task navigation" : "Show task navigation"}
        >
          <PanelLeft size={16} strokeWidth={1.6} aria-hidden="true" />
          {needsYouCount > 0 && (
            <span className="task-rail-toggle-count" aria-hidden="true">
              {needsYouCount > 9 ? "9+" : needsYouCount}
            </span>
          )}
        </button>

        {onOpenOverview && (
          <div className={`inset-brand-slot${sessionsOpen ? " is-rail-open" : ""}`}>
            <button
              type="button"
              className="gospel-brand"
              onClick={onOpenOverview}
              aria-label="Gospel command center"
            >
              <span className="gospel-mark">
                <Layers size={15} strokeWidth={1.7} aria-hidden="true" />
              </span>
              <span className="gospel-brand-text">gospel</span>
            </button>
          </div>
        )}

        <div className="topbar-primary">
          <WorkspaceScopeControl
            showWorkspaceSwitch={showWorkspaceSwitch}
            overviewOpen={overviewOpen}
            workspace={workspace}
            workspaceLoading={workspaceLoading}
            onWorkspaceSwitch={onWorkspaceSwitch}
          />
          <ChevronRight
            className="topbar-breadcrumb-divider rtl:rotate-180"
            size={13}
            aria-hidden="true"
          />
          <SessionTitleControl
            globalView={globalView}
            taskSetupOpen={taskSetupOpen}
            sessionTitle={sessionTitle}
            onSessionTitleChange={onSessionTitleChange}
          />
          {!globalView && gitContext && <GitContextBadge gitContext={gitContext} />}
        </div>
      </div>

      <div className="topbar-actions inset-topbar-right">
        {globalView ? (
          runningTaskCount > 0 && (
            <span className="topbar-global-status">
              <span className="live-dot is-running" />
              {formatCount(runningTaskCount)} running
            </span>
          )
        ) : (
          <>
            <span className="topbar-model-badge" title={model}>
              <Cpu size={13} strokeWidth={1.6} aria-hidden="true" />
              <span>{model}</span>
            </span>
            {onToggleAutonomy && (
              <button
                type="button"
                className={`topbar-autonomy-badge transition-transform duration-150 ease-out active:scale-[0.97] ${
                  autonomyMode === "auto" ? "is-autonomous" : ""
                }`}
                onClick={onToggleAutonomy}
                data-testid="topbar-autonomy-toggle"
                title={
                  autonomyMode === "auto"
                    ? "Autonomous execution active: All shell, git, GitHub CLI, and skill script commands execute without approval, including destructive and restricted commands and commands outside the workspace. Commands matching your deny rules still ask. Enabling Auto also approves commands already waiting in any task. (Click to switch to Ask mode)"
                    : `Ask mode active: Approvals required for mutating commands; restricted commands are blocked${
                        allowedRuleCount > 0
                          ? ` (${pluralizeCount(allowedRuleCount, "always-allowed rule")})`
                          : ""
                      } (Click to switch to Autonomous mode)`
                }
                aria-label={`Command autonomy: ${autonomyMode === "auto" ? "Autonomous; all commands execute without approval" : "Ask mode"}`}
              >
                {autonomyMode === "auto" ? (
                  <>
                    <Zap
                      size={12}
                      strokeWidth={2}
                      className="text-status-warning"
                      aria-hidden="true"
                    />
                    <span>Auto</span>
                  </>
                ) : (
                  <>
                    <Shield
                      size={12}
                      strokeWidth={1.8}
                      className="text-text-muted"
                      aria-hidden="true"
                    />
                    <span>Ask</span>
                  </>
                )}
              </button>
            )}
            <StatusIndicator status={status} />
          </>
        )}
        {onOpenCommandPalette && (
          <button
            type="button"
            className="inset-cmd-trigger"
            onClick={onOpenCommandPalette}
            title="Command palette (⌘K)"
            aria-label="Command palette (⌘K)"
          >
            <Sparkles size={12} aria-hidden="true" />
            <span>Commands</span>
            <kbd>⌘K</kbd>
          </button>
        )}
        <button
          type="button"
          className="shell-icon-button"
          aria-label="Settings"
          title="Settings"
          onClick={() => onOpenSettings()}
        >
          <Settings2 size={16} strokeWidth={1.6} aria-hidden="true" />
        </button>
      </div>
    </header>
  );
}
