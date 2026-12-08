import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { formatCount, pluralizeCount } from "../lib/format";
import type { ActionCardSection, ActionCard as ActionCardType } from "../types";

interface ActivityStepProps {
  card: ActionCardType;
  className?: string;
}

function classNames(...classes: (string | false | null | undefined)[]) {
  return classes.filter(Boolean).join(" ");
}

const TYPE_ICONS: Record<string, string> = {
  file: "F",
  terminal: ">",
  diff: "±",
  search: "S",
};

const TYPE_ACCENT: Record<string, string> = {
  file: "text-accent-structure",
  terminal: "text-accent-data",
  diff: "text-accent-structure",
  search: "text-accent-signal",
};

const MAX_PREVIEW_LINES = 6;

type DiffRowKind = "hunk" | "added" | "removed" | "context" | "other";

interface DiffRow {
  kind: DiffRowKind;
  marker: string;
  text: string;
}

function classifyDiffLine(line: string): DiffRow {
  if (line.startsWith("@@")) {
    return { kind: "hunk", marker: "", text: line };
  }
  if (line.startsWith("+")) {
    return { kind: "added", marker: "+", text: line.slice(1) };
  }
  if (line.startsWith("-")) {
    return { kind: "removed", marker: "-", text: line.slice(1) };
  }
  if (line.startsWith("  ")) {
    return { kind: "context", marker: " ", text: line.slice(2) };
  }
  return { kind: "other", marker: " ", text: line };
}

const DIFF_ROW_STYLES: Record<DiffRowKind, string> = {
  hunk: "text-text-muted",
  added: "text-status-success",
  removed: "text-status-error",
  context: "text-text-secondary",
  other: "text-text-secondary",
};

const DIFF_ROW_LABELS: Record<DiffRowKind, string> = {
  hunk: "Hunk header",
  added: "Added",
  removed: "Removed",
  context: "Context",
  other: "Line",
};

function DiffPreview({ lines }: { lines: string[] }) {
  const rows = lines.map(classifyDiffLine);

  return (
    <pre className="m-0 max-h-[320px] overflow-auto overscroll-contain rounded-sm border border-surface-overlay bg-surface-base p-0 font-mono text-mono">
      <code className="grid">
        {rows.map((row, index) =>
          row.kind === "hunk" ? (
            <div
              className={classNames(
                "whitespace-pre-wrap break-words px-2 py-0.5",
                DIFF_ROW_STYLES.hunk
              )}
              // Diff lines have no stable identity and duplicates are valid.
              // biome-ignore lint/suspicious/noArrayIndexKey: Position is the line identity in a diff.
              key={index}
            >
              {row.text}
            </div>
          ) : (
            <div
              className="grid grid-cols-[1rem_minmax(0,1fr)] gap-2 px-2"
              // biome-ignore lint/suspicious/noArrayIndexKey: Position is the line identity in a diff.
              key={index}
            >
              <span
                className={classNames("select-none text-center", DIFF_ROW_STYLES[row.kind])}
                aria-hidden="true"
              >
                {row.marker}
              </span>
              <span
                className={classNames("whitespace-pre-wrap break-words", DIFF_ROW_STYLES[row.kind])}
              >
                <span className="sr-only">{DIFF_ROW_LABELS[row.kind]}: </span>
                {row.text}
              </span>
            </div>
          )
        )}
      </code>
    </pre>
  );
}

function PreviewText({
  content,
  monospace,
  diff,
}: {
  content: string;
  monospace?: boolean;
  diff?: boolean;
}) {
  const [showAll, setShowAll] = useState(false);
  const lines = content.split("\n");
  const overflowing = lines.length > MAX_PREVIEW_LINES;
  const visibleLines = showAll || !overflowing ? lines : lines.slice(0, MAX_PREVIEW_LINES);
  const hiddenCount = lines.length - MAX_PREVIEW_LINES;

  return (
    <div className="grid min-w-0 gap-1">
      {diff ? (
        <DiffPreview lines={visibleLines} />
      ) : (
        <pre
          className={classNames(
            "m-0 max-h-[320px] overflow-auto overscroll-contain whitespace-pre-wrap [overflow-wrap:anywhere] rounded-sm bg-surface-base p-2 text-text-primary",
            monospace ? "font-mono text-mono" : "font-body text-body-sm"
          )}
        >
          {visibleLines.join("\n")}
        </pre>
      )}
      {overflowing && (
        <Button
          variant="ghost"
          size="xs"
          className="justify-self-start"
          onClick={() => setShowAll((value) => !value)}
          aria-expanded={showAll}
        >
          {showAll ? "Show less" : `Show ${formatCount(hiddenCount)} more lines`}
        </Button>
      )}
    </div>
  );
}

function renderSection(section: ActionCardSection, keyPrefix = "") {
  if (section.type === "fields") {
    return (
      <section className="grid min-w-0 gap-2" key={`${keyPrefix}${section.title}-fields`}>
        {section.title && (
          <h4 className="font-mono text-caption font-semibold uppercase tracking-[0.04em] text-text-muted">
            {section.title}
          </h4>
        )}
        <dl className="grid min-w-0 grid-cols-1 gap-2 sm:grid-cols-2">
          {section.fields.map((item) => (
            <div
              className="min-w-0 rounded-sm bg-surface-overlay p-2"
              key={`${item.label}-${item.value}`}
            >
              <dt className="mb-1 font-mono text-caption uppercase tracking-[0.04em] text-text-muted">
                {item.label}
              </dt>
              <dd className="truncate font-mono text-body-sm text-text-primary" title={item.value}>
                {item.value}
              </dd>
            </div>
          ))}
        </dl>
      </section>
    );
  }

  if (section.type === "rows") {
    return (
      <section className="grid min-w-0 gap-2" key={`${keyPrefix}${section.title}-rows`}>
        {section.title && (
          <h4 className="font-mono text-caption font-semibold uppercase tracking-[0.04em] text-text-muted">
            {section.title}
          </h4>
        )}
        {section.rows.length === 0 ? (
          <p className="m-0 text-body-sm text-text-muted">
            {section.emptyText ?? "No rows returned."}
          </p>
        ) : (
          <ul className="m-0 grid min-w-0 list-none gap-1 p-0">
            {section.rows.map((row, index) => (
              <li
                className="flex min-w-0 items-baseline justify-between gap-3 rounded-sm bg-surface-base px-2 py-1.5 font-mono text-body-sm"
                key={`${row.primary}-${row.meta ?? index}`}
              >
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-text-primary" title={row.primary}>
                    {row.primary}
                  </span>
                  {row.secondary && (
                    <span className="block truncate text-text-muted" title={row.secondary}>
                      {row.secondary}
                    </span>
                  )}
                </span>
                {row.meta && (
                  <span className="max-w-[45%] shrink-0 truncate text-text-muted" title={row.meta}>
                    {row.meta}
                  </span>
                )}
              </li>
            ))}
          </ul>
        )}
      </section>
    );
  }

  return (
    <section className="grid min-w-0 gap-2" key={`${keyPrefix}${section.title}-text`}>
      {section.title && (
        <h4 className="font-mono text-caption font-semibold uppercase tracking-[0.04em] text-text-muted">
          {section.title}
        </h4>
      )}
      <PreviewText
        content={section.content}
        monospace={section.monospace}
        diff={section.title === "Diff" && section.monospace === true}
      />
    </section>
  );
}

/** The newest lines of a streaming report; the start scrolls out of view. */
function LiveReportTail({ text }: { text: string }) {
  const tail = text.trimEnd().split("\n").slice(-MAX_PREVIEW_LINES).join("\n");
  return (
    <pre className="m-0 max-h-[160px] overflow-hidden whitespace-pre-wrap [overflow-wrap:anywhere] rounded-sm bg-surface-base p-2 font-body text-body-sm text-text-secondary">
      {tail}
    </pre>
  );
}

function RawPayload({ payload }: { payload: string }) {
  const [showRaw, setShowRaw] = useState(false);

  return (
    <section className="grid gap-2">
      <Button
        variant="ghost"
        size="xs"
        className="justify-self-start"
        onClick={() => setShowRaw((value) => !value)}
        aria-expanded={showRaw}
      >
        {showRaw ? "Hide raw JSON" : "Show raw JSON"}
      </Button>
      {showRaw && (
        <pre className="m-0 max-h-[260px] overflow-auto overscroll-contain whitespace-pre-wrap break-words rounded-sm bg-surface-base p-2 font-mono text-mono text-text-primary">
          {payload}
        </pre>
      )}
    </section>
  );
}

/**
 * A single node on the tool-activity timeline. The header is the collapsed
 * state (status dot + type glyph + label + target); clicking expands the
 * detail inline below. Merged consecutive calls render each pass in sequence.
 */
export function ActivityStep({ card, className }: ActivityStepProps) {
  const [expanded, setExpanded] = useState(card.expanded ?? false);
  const bodyRef = useRef<HTMLDivElement>(null);

  const accentClass = TYPE_ACCENT[card.type] || TYPE_ACCENT.file;
  const isRunning = card.status === "calling";
  const isDenied = card.status === "denied";
  const isCancelled = card.status === "cancelled";
  const groupCount = card.groupCount ?? 0;
  const subagent = card.subagent;
  const subagentStepCount = subagent?.stepCount ?? 0;
  const liveReport = isRunning && subagent?.text.trim() ? subagent.text : "";
  const hasBody =
    (card.passes?.length ?? 0) > 0 ||
    (card.sections?.length ?? 0) > 0 ||
    Boolean(card.rawPayload) ||
    subagentStepCount > 0 ||
    Boolean(liveReport);
  const chevronClass = expanded ? "rotate-180" : "";
  const ariaLabelParts = [card.summary, card.target].filter(Boolean);
  if (groupCount > 1) {
    ariaLabelParts.push(expanded ? `${groupCount} passes - expanded` : `${groupCount} passes`);
  }
  if (subagentStepCount > 0) {
    ariaLabelParts.push(`${subagentStepCount} agent ${subagentStepCount === 1 ? "step" : "steps"}`);
  }
  ariaLabelParts.push(
    isRunning ? "Running" : isDenied ? "Denied" : isCancelled ? "Cancelled" : "Done"
  );
  const ariaLabel = ariaLabelParts.join(" ");

  useEffect(() => {
    if (hasBody && bodyRef.current) bodyRef.current.inert = !expanded;
  }, [expanded, hasBody]);

  return (
    <li className={classNames("activity-step relative", className)} data-type={card.type}>
      <button
        type="button"
        className="activity-step-trigger grid min-h-9 w-full grid-cols-[auto_auto_minmax(0,1fr)_auto] items-center gap-2 rounded-sm py-1.5 pl-3 pr-2 text-left text-body-sm text-text-secondary transition-[background-color,transform] duration-150 ease-out-quart enabled:active:scale-[0.99] hover:bg-surface-overlay focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-accent-action disabled:cursor-default motion-reduce:transition-none"
        onClick={() => setExpanded((value) => !value)}
        aria-expanded={expanded}
        aria-label={ariaLabel}
        disabled={!hasBody}
      >
        <span
          className={classNames(
            "activity-step-dot h-2 w-2 shrink-0 rounded-full",
            isRunning
              ? "bg-accent-action animate-pulse motion-reduce:animate-none"
              : isDenied
                ? "bg-status-error"
                : "bg-text-muted"
          )}
          aria-hidden="true"
        />
        <span
          className={`flex h-5 w-4 shrink-0 items-center justify-center font-mono text-caption font-semibold ${accentClass}`}
          aria-hidden="true"
        >
          {TYPE_ICONS[card.type] || TYPE_ICONS.file}
        </span>
        <span className="flex min-w-0 flex-1 items-baseline gap-2">
          <span
            className="min-w-0 max-w-[65%] truncate font-mono text-body-sm font-medium text-text-primary"
            data-testid="tool-row-label"
          >
            {card.summary}
          </span>
          {card.target && (
            <span
              className="min-w-0 flex-1 truncate font-mono text-caption text-text-muted"
              title={card.target}
            >
              {card.target}
            </span>
          )}
          {isDenied && <span className="shrink-0 text-caption text-status-error">Denied</span>}
          {isCancelled && <span className="shrink-0 text-caption text-text-muted">Cancelled</span>}
          {groupCount > 1 && (
            <span className="shrink-0 rounded-sm bg-surface-overlay px-1 font-mono text-caption text-text-muted">
              {formatCount(groupCount)}×
            </span>
          )}
          {subagentStepCount > 0 && (
            <span className="shrink-0 font-mono text-caption text-text-muted">
              {pluralizeCount(subagentStepCount, "step")}
            </span>
          )}
        </span>
        {hasBody && (
          <svg
            className={`shrink-0 text-text-muted transition-transform duration-150 ease-out-quart motion-reduce:transition-none ${chevronClass}`}
            width="12"
            height="12"
            viewBox="0 0 12 12"
            fill="none"
            aria-hidden="true"
          >
            <path
              d="M4 4.5L6 6.5L8 4.5"
              stroke="currentColor"
              strokeWidth="1.5"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
        )}
      </button>
      {isRunning && subagent?.liveLabel && (
        <p
          className="activity-step-live m-0 truncate pb-1 pl-[52px] pr-2 font-mono text-caption text-text-secondary"
          data-testid="subagent-live-label"
          title={subagent.liveLabel}
        >
          <span aria-hidden="true">↳ </span>
          {subagent.liveLabel}
        </p>
      )}
      {hasBody && (
        <div
          ref={bodyRef}
          className="activity-step-disclosure"
          data-open={expanded ? "true" : "false"}
          aria-hidden={!expanded}
        >
          <div className="activity-step-disclosure-clip">
            <div className="activity-step-body ms-6 grid min-w-0 max-h-[520px] gap-3 overflow-y-auto overscroll-contain rounded-sm p-3">
              {subagent && subagent.steps.length > 0 && (
                <section className="grid gap-2" data-testid="subagent-steps">
                  <h4 className="font-mono text-caption font-semibold uppercase tracking-[0.04em] text-text-muted">
                    Agent activity
                  </h4>
                  <ol className="m-0 flex list-none flex-col gap-1 p-0">
                    {subagent.steps.map((step) => (
                      <ActivityStep card={step} key={step.id} />
                    ))}
                  </ol>
                </section>
              )}
              {liveReport && (
                <section className="grid gap-2">
                  <h4 className="font-mono text-caption font-semibold uppercase tracking-[0.04em] text-text-muted">
                    Report so far
                  </h4>
                  <LiveReportTail text={liveReport} />
                </section>
              )}
              {card.passes
                ? card.passes.map((pass, index) => (
                    <div
                      className="grid min-w-0 gap-2 border-s border-surface-overlay ps-3"
                      key={pass.id}
                    >
                      <h4 className="font-mono text-caption font-semibold uppercase tracking-[0.04em] text-text-muted">
                        Pass {index + 1}
                        {pass.detail ? ` · ${pass.detail}` : ""}
                      </h4>
                      {pass.sections?.map((section) => renderSection(section, `${pass.id}-`))}
                      {pass.rawPayload && <RawPayload payload={pass.rawPayload} />}
                    </div>
                  ))
                : card.sections?.map((section) => renderSection(section))}
              {!card.passes && card.rawPayload && <RawPayload payload={card.rawPayload} />}
            </div>
          </div>
        </div>
      )}
    </li>
  );
}
