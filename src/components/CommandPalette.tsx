import { type RefObject, useEffect, useMemo, useRef, useState } from "react";
import { useFocusTrap } from "../hooks/useFocusTrap";
import { variantChoices } from "../hooks/useModelSelection";
import { shortcutLabel } from "../hooks/useSessionShortcuts";
import { formatCount, normalizeSingleLineText } from "../lib/format";
import {
  ACTIVITY_LABELS,
  activityFor,
  buildRailLayout,
  needsYouLabel,
  railOrder,
  type SessionActivityMap,
  sessionModelLabel,
} from "../sessionActivity";
import type { ModelOption, Session, Workspace } from "../types";

type CommandGroup =
  | "Workspaces"
  | "Sessions"
  | "Files / context"
  | "Settings"
  | "Variants"
  | "Commands";

interface PaletteResult {
  id: string;
  group: CommandGroup;
  icon: string;
  label: string;
  detail?: string;
  shortcut?: string;
  keywords: string;
  disabled?: boolean;
  action: () => void;
}

interface CommandPaletteProps {
  open: boolean;
  sessions: Session[];
  activeSessionId?: string | null;
  workspace?: Workspace | null;
  models: ModelOption[];
  hiddenModelIds?: ReadonlySet<string>;
  selectedModelId: string;
  selectedVariant?: string | null;
  selectionLocked?: boolean;
  onClose: () => void;
  onSelectSession: (session: Session) => void;
  onNewSession: () => void;
  onOpenSettings: (tab?: "general" | "models") => void;
  onOpenWorkspaceSwitcher: () => void;
  onToggleSessions: () => void;
  onSelectModel: (modelId: string) => void;
  onVariantChange: (variant: string | null) => void;
  restoreFocusRef?: RefObject<HTMLElement>;
  workspaceNames?: Record<string, string>;
  recentWorkspaces?: Workspace[];
  onSelectWorkspace?: (workspace: Workspace) => boolean | undefined;
  onOpenSkillOpt?: () => void;
  onOpenBountyFindings?: () => void;
  /** Ranks sessions that need you and running sessions first, with their state. */
  activityBySession?: SessionActivityMap;
  needsYouCount?: number;
  /** Present only when another session needs you. */
  onJumpToNextNeedsYou?: () => void;
}

function includesQuery(result: PaletteResult, query: string) {
  if (!query) return true;
  const haystack = `${result.label} ${result.detail ?? ""} ${result.keywords}`.toLowerCase();
  return haystack.includes(query.toLowerCase());
}

function groupResults(results: PaletteResult[]) {
  const groups: Array<{ label: CommandGroup; results: PaletteResult[] }> = [];
  for (const label of [
    "Workspaces",
    "Sessions",
    "Files / context",
    "Settings",
    "Variants",
    "Commands",
  ] as CommandGroup[]) {
    const group = results.filter((result) => result.group === label);
    if (group.length > 0) groups.push({ label, results: group });
  }
  return groups;
}

export function CommandPalette({
  open,
  sessions,
  activeSessionId,
  workspace,
  models,
  hiddenModelIds,
  selectedModelId,
  selectedVariant = null,
  selectionLocked = false,
  onClose,
  onSelectSession,
  onNewSession,
  onOpenSettings,
  onOpenWorkspaceSwitcher,
  onToggleSessions,
  onSelectModel,
  onVariantChange,
  restoreFocusRef,
  workspaceNames,
  recentWorkspaces = [],
  onSelectWorkspace,
  onOpenSkillOpt,
  onOpenBountyFindings,
  activityBySession,
  needsYouCount = 0,
  onJumpToNextNeedsYou,
}: CommandPaletteProps) {
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const dialogRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);

  const allResults = useMemo<PaletteResult[]>(() => {
    const closeAfter = (action: () => void) => () => {
      action();
      onClose();
    };

    const rankedSessions = activityBySession
      ? railOrder(buildRailLayout(sessions, activityBySession))
      : sessions;
    const sessionResults = rankedSessions
      .slice(0, query ? rankedSessions.length : 5)
      .map((session) => {
        const modelLabel = sessionModelLabel(session);
        const workspaceName = session.workspaceId
          ? workspaceNames?.[session.workspaceId] || workspace?.name
          : workspace?.name;
        const activity = activityBySession ? activityFor(activityBySession, session.id) : null;
        const stateLabel =
          activity && activity.state !== "idle" ? ACTIVITY_LABELS[activity.state] : "";
        const detail = [
          stateLabel,
          modelLabel,
          workspaceName,
          session.timestamp.toLocaleString([], {
            month: "short",
            day: "numeric",
            hour: "2-digit",
            minute: "2-digit",
          }),
        ]
          .filter(Boolean)
          .join(" · ");

        return {
          id: `session-${session.id}`,
          group: "Sessions" as const,
          icon: session.id === activeSessionId ? "A" : "S",
          label: normalizeSingleLineText(session.title) || "Untitled session",
          detail,
          keywords: `session conversation ${session.model} ${session.variant ?? ""} ${workspaceName ? workspaceName.toLowerCase() : ""} ${stateLabel.toLowerCase()}${activity?.needsYou ? " needs you" : ""}`,
          action: closeAfter(() => onSelectSession(session)),
        };
      });

    const recentWorkspaceResults: PaletteResult[] = recentWorkspaces.map((ws) => {
      const isActive = ws.id === workspace?.id;
      return {
        id: `workspace-${ws.id}`,
        group: "Workspaces" as const,
        icon: "W",
        label: normalizeSingleLineText(ws.name) || "Untitled workspace",
        detail: ws.path,
        shortcut: isActive ? "Active" : undefined,
        keywords: `workspace folder ${ws.name} ${ws.path}`,
        action: isActive
          ? onClose
          : () => {
              if (onSelectWorkspace?.(ws) === false) return;
              onClose();
            },
      };
    });

    const workspaceResults: PaletteResult[] = workspace
      ? [
          {
            id: `workspace-context-${workspace.id}`,
            group: "Files / context",
            icon: "W",
            label: workspace.name,
            detail: workspace.path,
            shortcut: "Open",
            keywords: "workspace file context switch directory",
            action: closeAfter(onOpenWorkspaceSwitcher),
          },
        ]
      : [];

    const settingsResults: PaletteResult[] = [
      {
        id: "settings-general",
        group: "Settings",
        icon: "G",
        label: "General settings",
        detail: "Theme, shell, shortcuts",
        keywords: "settings preferences theme light dark system",
        action: closeAfter(() => onOpenSettings("general")),
      },
      {
        id: "settings-models",
        group: "Settings",
        icon: "M",
        label: "Model settings",
        detail: "Providers, credentials, availability",
        keywords: "settings models provider api key",
        action: closeAfter(() => onOpenSettings("models")),
      },
    ];

    const currentModel = models.find((model) => model.id === selectedModelId);
    const { currentVariant, variants } = variantChoices(currentModel, selectedVariant);
    const variantResults: PaletteResult[] = variants.map((variant) => ({
      id: `variant-${variant.id ?? "default"}`,
      group: "Variants" as const,
      disabled: selectionLocked || currentModel?.configured === false,
      icon: selectedVariant === variant.id ? "A" : "V",
      label: variant.name,
      detail: variant.id ? variant.description : currentModel?.provider,
      keywords: `variant model ${currentModel?.model ?? ""} ${variant.name} ${variant.id ?? "default"} ${variant.description}`,
      action: closeAfter(() => onVariantChange(variant.id)),
    }));

    const modelResults: PaletteResult[] = models
      .filter((model) => !hiddenModelIds?.has(model.id))
      .map((model) => {
        const isActive = model.id === selectedModelId;
        const activeVariant = isActive && currentVariant ? ` · ${currentVariant.name}` : "";
        return {
          id: `model-${model.id}`,
          disabled: selectionLocked || model.configured === false,
          group: "Commands" as const,
          icon: isActive ? "A" : "M",
          label: `Use ${model.name}`,
          detail: `${model.provider}${activeVariant}`,
          keywords: `model provider ${model.name} ${model.model} ${model.provider} ${
            model.variants
              ?.filter((variant) => !variant.deprecated)
              .map((variant) => `${variant.id} ${variant.name} ${variant.description}`)
              .join(" ") ?? ""
          }`,
          action: closeAfter(() => onSelectModel(model.id)),
        };
      });

    const commandResults: PaletteResult[] = [
      {
        id: "new-session",
        group: "Commands",
        icon: "+",
        label: "New session",
        detail: "Start a clean chat thread",
        shortcut: shortcutLabel("N"),
        keywords: "new session chat",
        action: closeAfter(onNewSession),
      },
      ...(onJumpToNextNeedsYou
        ? [
            {
              id: "jump-needs-you",
              group: "Commands" as const,
              icon: "!",
              label: "Jump to next session that needs you",
              detail: needsYouLabel(needsYouCount),
              shortcut: shortcutLabel("J"),
              keywords: "jump next session needs you attention approval reply unread",
              action: closeAfter(onJumpToNextNeedsYou),
            },
          ]
        : []),
      {
        id: "toggle-sessions",
        group: "Commands",
        icon: "D",
        label: "Toggle session drawer",
        detail: "Show or hide recent sessions",
        keywords: "drawer sessions history",
        action: closeAfter(onToggleSessions),
      },
      {
        id: "switch-workspace",
        group: "Commands",
        icon: "W",
        label: "Switch workspace",
        detail: "Open the workspace switcher",
        keywords: "workspace switch directory",
        action: closeAfter(onOpenWorkspaceSwitcher),
      },
      ...(onOpenSkillOpt
        ? [
            {
              id: "optimize-skill",
              group: "Commands" as const,
              icon: "S",
              label: "Optimize skill",
              detail: "Harvest sessions and stage a gated skill edit",
              keywords: "optimize skill skillopt stage adopt tdd",
              action: closeAfter(onOpenSkillOpt),
            },
          ]
        : []),
      ...(onOpenBountyFindings
        ? [
            {
              id: "bounty-findings",
              group: "Commands" as const,
              icon: "B",
              label: "Bounty findings",
              detail: "Signals and triage from the latest bounty sweep",
              keywords: "bounty findings signals triage sweep security",
              action: closeAfter(onOpenBountyFindings),
            },
          ]
        : []),
      ...modelResults,
    ];

    return [
      ...recentWorkspaceResults,
      ...sessionResults,
      ...workspaceResults,
      ...settingsResults,
      ...variantResults,
      ...commandResults,
    ];
  }, [
    activeSessionId,
    activityBySession,
    hiddenModelIds,
    models,
    needsYouCount,
    onClose,
    onJumpToNextNeedsYou,
    onNewSession,
    onOpenSettings,
    onOpenWorkspaceSwitcher,
    onSelectModel,
    onSelectSession,
    onSelectWorkspace,
    onVariantChange,
    onToggleSessions,
    onOpenSkillOpt,
    onOpenBountyFindings,
    query,
    recentWorkspaces,
    selectedModelId,
    selectedVariant,
    selectionLocked,
    sessions,
    workspace,
    workspaceNames,
  ]);

  const filteredResults = useMemo(
    () => allResults.filter((result) => includesQuery(result, query)),
    [allResults, query]
  );
  const renderedResults = useMemo(() => filteredResults.slice(0, 60), [filteredResults]);
  const groupedResults = useMemo(() => groupResults(renderedResults), [renderedResults]);

  useFocusTrap({
    active: open,
    containerRef: dialogRef,
    initialFocusRef: inputRef,
    restoreFocusRef,
    onEscape: onClose,
  });

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setActiveIndex(0);
  }, [open]);

  // Search changes intentionally reset keyboard selection.
  // biome-ignore lint/correctness/useExhaustiveDependencies: The query is an event trigger.
  useEffect(() => {
    setActiveIndex(0);
  }, [query]);

  if (!open) return null;

  const runActive = () => {
    const result = renderedResults[activeIndex];
    if (!result || result.disabled) return;
    result.action();
  };

  let resultIndex = 0;

  return (
    <>
      <div className="command-palette-scrim" onClick={onClose} aria-hidden="true" />
      <div
        className="command-palette"
        role="dialog"
        aria-modal="true"
        aria-label="Command palette"
        ref={dialogRef}
        tabIndex={-1}
        onKeyDown={(event) => {
          if (event.key === "ArrowDown") {
            event.preventDefault();
            setActiveIndex((current) =>
              Math.min(current + 1, Math.max(renderedResults.length - 1, 0))
            );
            return;
          }
          if (event.key === "ArrowUp") {
            event.preventDefault();
            setActiveIndex((current) => Math.max(current - 1, 0));
            return;
          }
          if (event.key === "Enter") {
            event.preventDefault();
            runActive();
          }
        }}
      >
        <div className="border-b border-surface-overlay p-3 bg-surface-elevated">
          <input
            ref={inputRef}
            className="h-11 w-full rounded-lg bg-surface-base px-3 font-body text-body text-text-primary outline-none placeholder:text-text-muted border border-surface-overlay"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder="Search workspaces, sessions, settings, models, commands"
            aria-label="Search commands"
            enterKeyHint="search"
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
          />
        </div>

        <div className="command-palette-list bg-surface-elevated">
          {groupedResults.length === 0 && (
            <div className="px-3 py-6 text-center text-body-sm text-text-muted">
              No matching commands.
            </div>
          )}

          {groupedResults.map((group) => (
            <section className="mb-2 last:mb-0" key={group.label}>
              <h2 className="m-0 px-3 py-2 font-mono text-caption font-semibold uppercase tracking-[0.04em] text-text-muted">
                {group.label}
              </h2>
              <div className="grid gap-1">
                {group.results.map((result) => {
                  const index = resultIndex++;
                  const isActive = index === activeIndex;
                  return (
                    <button
                      key={result.id}
                      type="button"
                      disabled={result.disabled}
                      className={`command-palette-result disabled:opacity-50 ${isActive ? "is-active" : ""}`}
                      onClick={result.action}
                      onMouseEnter={() => setActiveIndex(index)}
                      aria-current={isActive ? "true" : undefined}
                    >
                      <span
                        className="command-palette-icon rounded-lg bg-surface-base"
                        aria-hidden="true"
                      >
                        {result.icon}
                      </span>
                      <span className="min-w-0">
                        <span
                          className="block truncate text-body-sm font-medium text-text-primary"
                          dir="auto"
                        >
                          {result.label}
                        </span>
                        {result.detail && (
                          <span
                            className="block truncate font-mono text-caption text-text-muted"
                            dir="auto"
                          >
                            {result.detail}
                          </span>
                        )}
                      </span>
                      {result.shortcut && (
                        <span className="rounded-lg bg-surface-base px-1.5 py-0.5 font-mono text-caption text-text-muted">
                          {result.shortcut}
                        </span>
                      )}
                    </button>
                  );
                })}
              </div>
            </section>
          ))}
          {filteredResults.length > renderedResults.length && (
            <div className="px-3 py-2 text-center font-mono text-caption text-text-muted">
              Showing {formatCount(renderedResults.length)} of {formatCount(filteredResults.length)}{" "}
              matches — type to filter
            </div>
          )}
        </div>
      </div>
    </>
  );
}
