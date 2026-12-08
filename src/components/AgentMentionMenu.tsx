import { useEffect, useRef } from "react";
import type { AgentSummary } from "../types";

export interface ActiveMention {
  start: number;
  end: number;
  query: string;
}

const SOURCE_LABELS: Record<AgentSummary["source"], string> = {
  Workspace: "Workspace",
  Global: "Global",
  BuiltIn: "Built-in",
};

/**
 * Finds an active `@mention` token at `caretIndex` when preceded by the
 * start of input or whitespace (so email addresses like `user@example.com` do
 * not open the menu). When the caret is inside an existing mention token, `end`
 * extends through the rest of the token so completion replaces it cleanly.
 */
export function findActiveMention(text: string, caretIndex: number): ActiveMention | null {
  const clampedCaret = Math.max(0, Math.min(caretIndex, text.length));
  const prefix = text.slice(0, clampedCaret);
  const match = prefix.match(/(?:^|\s)(@([a-zA-Z0-9-]*))$/);
  if (!match) return null;
  const token = match[1];
  const query = match[2];
  const trailingMatch = text.slice(clampedCaret).match(/^[a-zA-Z0-9-]*/);
  const trailingLength = trailingMatch ? trailingMatch[0].length : 0;
  return {
    start: prefix.length - token.length,
    end: clampedCaret + trailingLength,
    query,
  };
}

/** Replaces the active `@query` span with `@agentName ` and returns the new text and caret offset. */
export function replaceActiveMention(
  text: string,
  mention: ActiveMention,
  agentName: string
): { value: string; caretIndex: number } {
  const inserted = `@${agentName} `;
  const value = `${text.slice(0, mention.start)}${inserted}${text.slice(mention.end)}`;
  return {
    value,
    caretIndex: mention.start + inserted.length,
  };
}

/** Filters and ranks agents by prefix match, name substring, then description match. */
export function filterAgents(agents: AgentSummary[], query: string): AgentSummary[] {
  const normalized = query.trim().toLowerCase();
  if (!normalized) return agents;

  const prefixMatches: AgentSummary[] = [];
  const nameMatches: AgentSummary[] = [];
  const descriptionMatches: AgentSummary[] = [];

  for (const agent of agents) {
    const nameLower = agent.name.toLowerCase();
    const detailLower =
      `${agent.description} ${agent.orchestration ? "orchestrator" : ""}`.toLowerCase();
    if (nameLower.startsWith(normalized)) {
      prefixMatches.push(agent);
    } else if (nameLower.includes(normalized)) {
      nameMatches.push(agent);
    } else if (detailLower.includes(normalized)) {
      descriptionMatches.push(agent);
    }
  }

  return [...prefixMatches, ...nameMatches, ...descriptionMatches];
}

/** Extracts `{ name, task }` when sending a message with a known `@agent` mention. */
export function extractDelegatedAgent(
  text: string,
  agents: AgentSummary[],
  pickedAgentName?: string | null
): { name: string; task: string } | undefined {
  const firstLine = text.split("\n")[0] ?? text;
  const rest = text.split("\n").slice(1).join("\n").trim();
  const leadingMatch = firstLine.match(/^@([a-zA-Z0-9-]+)(?:\s+([\s\S]*))?$/);
  if (leadingMatch) {
    const agent = agents.find((item) => item.name === leadingMatch[1]);
    if (!agent) return undefined;
    const task = [leadingMatch[2]?.trim(), rest].filter(Boolean).join("\n");
    return { name: agent.name, task };
  }

  if (!pickedAgentName) return undefined;
  const pickedAgent = agents.find((item) => item.name === pickedAgentName);
  if (!pickedAgent) return undefined;

  const escapedName = pickedAgent.name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const tokenRegex = new RegExp(`(^|\\s)@${escapedName}(?=\\s|$|[.,!?;:])`);
  if (!tokenRegex.test(text)) return undefined;

  const task = text
    .replace(tokenRegex, "$1")
    .replace(/[ \t]{2,}/g, " ")
    .replace(/\n[ \t]+/g, "\n")
    .trim();
  return { name: pickedAgent.name, task };
}

interface AgentMentionMenuProps {
  agents: AgentSummary[];
  filteredAgents: AgentSummary[];
  query: string;
  visible: boolean;
  activeIndex: number;
  onActiveIndexChange: (index: number) => void;
  onSelect: (name: string) => void;
  onReload?: () => void;
}

export function AgentMentionMenu({
  agents,
  filteredAgents,
  query,
  visible,
  activeIndex,
  onActiveIndexChange,
  onSelect,
  onReload,
}: AgentMentionMenuProps) {
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const clampedIndex = Math.min(activeIndex, Math.max(filteredAgents.length - 1, 0));

  useEffect(() => {
    if (!visible) return;
    optionRefs.current[clampedIndex]?.scrollIntoView?.({ block: "nearest" });
  }, [visible, clampedIndex]);

  if (!visible) return null;

  if (agents.length === 0) {
    return (
      <div className="model-menu origin-bottom-left rtl:origin-bottom-right absolute bottom-full start-0 mb-2 w-[480px] max-w-[calc(100vw-2rem)] rounded-lg border border-surface-overlay bg-surface-elevated p-3 z-[--z-palette]">
        <div className="text-body-sm text-text-muted">
          No agents available. Add an <code className="text-text-secondary">AGENT.md</code> to{" "}
          <code className="text-text-secondary">
            &lt;workspace&gt;/.agents/agents/&lt;name&gt;/
          </code>{" "}
          to add custom agents.
        </div>
        {onReload && (
          <button
            className="mt-2 min-h-9 text-caption text-accent-structure hover:underline"
            onClick={onReload}
            type="button"
          >
            Reload agents
          </button>
        )}
      </div>
    );
  }

  return (
    <div className="model-menu origin-bottom-left rtl:origin-bottom-right absolute bottom-full start-0 mb-2 flex max-h-72 w-[480px] max-w-[calc(100vw-2rem)] flex-col overflow-hidden rounded-lg border border-surface-overlay bg-surface-elevated z-[--z-palette]">
      <div className="flex items-center justify-between gap-2 border-b border-surface-overlay px-3 py-1.5">
        <span className="text-[10px] font-medium uppercase tracking-[0.12em] text-text-muted">
          Available agents
        </span>
        <div className="flex items-center gap-2 text-[11px] text-text-muted">
          <span className="hidden sm:inline font-mono">↑↓ · Tab/Enter · Esc</span>
          {onReload && (
            <button
              type="button"
              className="text-accent-structure hover:underline"
              onClick={onReload}
            >
              Reload
            </button>
          )}
        </div>
      </div>

      {filteredAgents.length === 0 ? (
        <div className="p-3 text-body-sm text-text-muted">
          No matching agents for <span className="font-mono">@{query}</span>.
        </div>
      ) : (
        <div className="flex flex-1 flex-col overflow-y-auto overscroll-contain">
          {filteredAgents.map((agent, index) => {
            const isHighlighted = index === clampedIndex;
            return (
              <button
                key={agent.name}
                ref={(el) => {
                  optionRefs.current[index] = el;
                }}
                type="button"
                aria-current={isHighlighted ? "true" : undefined}
                className={`flex w-full flex-col items-start gap-0.5 px-3 py-2 text-left transition-[background-color,transform] duration-150 ease-out-quart active:scale-[0.99] ${
                  isHighlighted ? "bg-surface-overlay" : "hover:bg-surface-overlay/60"
                }`}
                onMouseEnter={() => onActiveIndexChange(index)}
                onClick={() => onSelect(agent.name)}
              >
                <span className="flex w-full min-w-0 items-center justify-between gap-2">
                  <span className="min-w-0 truncate font-mono text-caption text-text-primary">
                    @{agent.name}
                  </span>
                  <span className="flex shrink-0 items-center gap-1.5 text-[10px] font-mono text-text-muted">
                    {agent.orchestration && (
                      <span className="rounded bg-surface-base px-1.5 py-0.5 text-accent-structure">
                        Orchestrator
                      </span>
                    )}
                    <span>{SOURCE_LABELS[agent.source]}</span>
                  </span>
                </span>
                <span className="max-w-full text-caption text-text-muted line-clamp-2 [overflow-wrap:anywhere]">
                  {agent.description}
                </span>
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}
