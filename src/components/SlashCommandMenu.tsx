import { useMemo } from "react";
import type { SkillSummary } from "../hooks/useSkills";
import { filterSkills } from "../utils/skillSearch";

interface SlashCommandMenuProps {
  skills: SkillSummary[];
  filter: string;
  visible: boolean;
  onSelect: (name: string) => void;
  onReload?: () => void;
}

export function SlashCommandMenu({
  skills,
  filter,
  visible,
  onSelect,
  onReload,
}: SlashCommandMenuProps) {
  const { filtered, suggestion } = useMemo(() => {
    return filterSkills(skills, filter);
  }, [skills, filter]);

  if (!visible) return null;

  if (skills.length === 0) {
    return (
      <div className="absolute bottom-full start-0 mb-1 w-[480px] max-w-[calc(100vw-2rem)] bg-surface-elevated border border-surface-overlay rounded-md shadow-lg z-[--z-palette] p-3">
        <div className="text-text-muted text-body-sm">
          No skills found. Add a SKILL.md to{" "}
          <code className="text-text-secondary">
            &lt;workspace&gt;/.agents/skills/&lt;name&gt;/
          </code>{" "}
          to get started.
        </div>
        {onReload && (
          <button
            className="mt-2 min-h-11 text-accent-structure text-caption hover:underline"
            onClick={onReload}
            type="button"
          >
            Reload skills
          </button>
        )}
      </div>
    );
  }

  if (suggestion) {
    return (
      <div className="absolute bottom-full start-0 mb-1 w-[480px] max-w-[calc(100vw-2rem)] bg-surface-elevated border border-surface-overlay rounded-md shadow-lg z-[--z-palette]">
        <button
          className="flex min-h-11 items-center justify-between gap-2 w-full px-3 text-left hover:bg-surface-overlay transition-[background-color,transform] duration-150 ease-out-quart active:scale-[0.99]"
          onClick={() => onSelect(suggestion)}
          type="button"
        >
          <span className="min-w-0 truncate text-body-sm text-text-primary">
            Did you mean: <span className="font-semibold">/{suggestion}</span>?
          </span>
          <span className="shrink-0 font-mono text-caption text-text-muted">Tab</span>
        </button>
      </div>
    );
  }

  if (filtered.length === 0) return null;

  return (
    <div className="absolute bottom-full start-0 mb-1 w-[480px] max-w-[calc(100vw-2rem)] max-h-[200px] overflow-y-auto overscroll-contain bg-surface-elevated border border-surface-overlay rounded-md shadow-lg z-[--z-palette]">
      {filtered.map((skill) => (
        <button
          key={skill.name}
          className="flex min-h-11 flex-col justify-center w-full min-w-0 px-3 text-left hover:bg-surface-overlay transition-[background-color,transform] duration-150 ease-out-quart active:scale-[0.99]"
          onClick={() => onSelect(skill.name)}
          type="button"
        >
          <span className="max-w-full truncate text-body-sm text-text-primary font-mono">
            /{skill.name}
          </span>
          <span className="max-w-full text-caption text-text-muted line-clamp-1 [overflow-wrap:anywhere]">
            {skill.description}
          </span>
        </button>
      ))}
    </div>
  );
}
