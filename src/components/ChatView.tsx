import { useCallback, useEffect, useLayoutEffect, useMemo, useRef } from "react";
import { Streamdown } from "streamdown";
import { codePlugin } from "@/lib/markdown";
import {
  subagentCardView,
  summarizeLiveToolActivity,
  toolActivitiesToTimelineSteps,
} from "../toolActivityCards";
import type {
  ActionCard,
  ActionCardSection,
  ApprovalDecision,
  CurrentTurn,
  Message,
  ToolCallActivity,
  TurnBlock,
  VerificationActivity,
} from "../types";
import { ActivityStep } from "./ActivityStep";
import { ApprovalCard } from "./ApprovalCard";
import { linkSafety } from "./ExternalLinkDialog";
import { type MessageActionCallbacks, MessageActions } from "./MessageActions";
import { MessageBlock } from "./MessageBlock";
import { ThinkingIndicator } from "./ThinkingIndicator";

interface ChatViewProps extends MessageActionCallbacks {
  messages: Message[];
  workspacePath: string;
  isThinking: boolean;
  currentTurn?: CurrentTurn | null;
  onResolveApproval?: (id: string, decision: ApprovalDecision) => Promise<void>;
  /** First transcript page still loading; the feed shows skeleton rows. */
  historyLoading?: boolean;
  onRetryHistory?: () => void;
  /** Older transcript pages exist; a top sentinel loads them on scroll-up. */
  hasMoreHistory?: boolean;
  earlierHistoryLoading?: boolean;
  onLoadEarlier?: () => void;
}

interface AgentTurnBlockProps extends MessageActionCallbacks {
  replacesPlaceholder?: boolean;
  message?: Message;
  currentTurn?: CurrentTurn;
  isThinking: boolean;
  onResolveApproval?: (id: string, decision: ApprovalDecision) => Promise<void>;
}

type TextTurnBlock = Extract<TurnBlock, { kind: "text" }>;
type ToolTurnBlock = Extract<TurnBlock, { kind: "tool" }>;
type ApprovalTurnBlock = Extract<TurnBlock, { kind: "approval" }>;
type PendingApprovalTurnBlock = ApprovalTurnBlock & { status: "pending" };
type ReasoningTurnBlock = Extract<TurnBlock, { kind: "reasoning" }>;
type ActivityTurnBlock = ToolTurnBlock | ApprovalTurnBlock;

function isPendingApprovalBlock(block: TurnBlock): block is PendingApprovalTurnBlock {
  return block.kind === "approval" && block.status === "pending";
}

function isRenderedTurnBlock(block: TurnBlock, isLive: boolean): boolean {
  if (block.kind === "reasoning") return isLive;
  if (block.kind === "approval") return isLive && isPendingApprovalBlock(block);
  return true;
}

type TurnSegment =
  | { kind: "text"; block: TextTurnBlock }
  | { kind: "reasoning"; block: ReasoningTurnBlock }
  | { kind: "tools"; blocks: ActivityTurnBlock[] };

const AUTO_FOLLOW_THRESHOLD_PX = 64;

function toolBlockToActivity(block: ToolTurnBlock): ToolCallActivity {
  return {
    id: block.id,
    name: block.name,
    arguments: block.arguments,
    result: block.result,
    status: block.status,
    subagent: block.subagent,
  };
}

/** Collapses consecutive tool and approval blocks into one segment so they
 * share a single connected activity timeline, while preserving
 * text/activity occurrence order. Reasoning blocks stay as their own
 * segments — they share text-block insertion order but render with a
 * distinct subdued style. */
function coalesceBlocks(blocks: TurnBlock[]): TurnSegment[] {
  const segments: TurnSegment[] = [];
  for (const block of blocks) {
    if (block.kind === "tool" || block.kind === "approval") {
      const last = segments[segments.length - 1];
      if (last?.kind === "tools") {
        last.blocks.push(block);
      } else {
        segments.push({ kind: "tools", blocks: [block] });
      }
    } else if (block.kind === "reasoning") {
      segments.push({ kind: "reasoning", block });
    } else {
      segments.push({ kind: "text", block });
    }
  }
  return segments;
}

function isNearBottom(element: HTMLElement) {
  const distanceFromBottom = element.scrollHeight - element.scrollTop - element.clientHeight;
  return distanceFromBottom <= AUTO_FOLLOW_THRESHOLD_PX;
}

/** Placeholder rows matching the feed's column geometry while a session's
 * first transcript page loads. */
function HistorySkeleton() {
  return (
    <div className="flex flex-col gap-6" data-testid="chat-history-skeleton" aria-hidden="true">
      <div className="flex flex-col gap-2 max-w-[680px] w-full">
        <div className="flex items-center gap-2">
          <span className="w-[22px] h-[22px] rounded-full bg-surface-overlay shrink-0" />
          <span className="h-3.5 w-16 rounded bg-surface-overlay" />
        </div>
        <div className="ml-[30px] h-12 rounded-lg bg-surface-elevated border border-surface-overlay w-[72%]" />
      </div>
      <div className="flex flex-col gap-2 max-w-[680px] w-full">
        <div className="flex items-center gap-2">
          <span className="w-[22px] h-[22px] rounded-[6px] bg-surface-overlay shrink-0" />
          <span className="h-3.5 w-20 rounded bg-surface-overlay" />
        </div>
        <div className="ml-[30px] h-24 rounded-lg bg-surface-base border border-surface-overlay w-[88%]" />
      </div>
    </div>
  );
}

/** Top-of-feed affordance: auto-loads earlier transcript pages as it nears
 * the viewport, and doubles as an explicit button. */
function EarlierHistorySentinel({
  loading,
  onVisible,
}: {
  loading?: boolean;
  onVisible?: () => void;
}) {
  const sentinelRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    const element = sentinelRef.current;
    if (!element || !onVisible || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) onVisible();
      },
      // Preload before the edge so history lands before the eye does.
      {
        root: element.closest<HTMLElement>(".chat-view"),
        rootMargin: "240px 0px 0px 0px",
      }
    );
    observer.observe(element);
    return () => observer.disconnect();
  }, [onVisible]);

  return (
    <button
      type="button"
      ref={sentinelRef}
      className="chat-earlier"
      onClick={onVisible}
      disabled={loading}
      data-testid="chat-earlier-sentinel"
    >
      {loading ? "Loading earlier messages…" : "Earlier messages"}
    </button>
  );
}

function ErrorBlock({ message }: { message: string }) {
  return (
    <div
      className="agent-error-card ml-16 min-w-0 max-w-[680px] rounded-lg border border-status-error bg-surface-elevated px-3 py-3 [overflow-wrap:anywhere]"
      role="alert"
    >
      <div className="flex min-w-0 items-start gap-2 text-body-sm text-text-primary">
        <span className="mt-1.5 h-2 w-2 shrink-0 rounded-full bg-status-error" aria-hidden="true" />
        <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{message}</span>
      </div>
    </div>
  );
}

function RunningPill({ toolBlocks }: { toolBlocks: ToolTurnBlock[] }) {
  const activities = useMemo(() => toolBlocks.map(toolBlockToActivity), [toolBlocks]);
  const hasRunningTool = activities.some((activity) => activity.status === "calling");
  const liveStatus = hasRunningTool ? summarizeLiveToolActivity(activities, false) : null;

  if (!liveStatus) return null;

  return (
    <div className="running-pill sticky top-2 z-10 inline-flex max-w-full self-start rounded-full border border-surface-overlay bg-surface-base px-2 py-1 text-caption text-text-muted">
      <span
        className="mr-2 mt-[5px] h-1.5 w-1.5 shrink-0 rounded-full bg-accent-action"
        aria-hidden="true"
      />
      <span className="truncate font-mono">{liveStatus}</span>
    </div>
  );
}

function ToolTimeline({
  blocks,
  onResolveApproval,
}: {
  blocks: ActivityTurnBlock[];
  onResolveApproval?: (id: string, decision: ApprovalDecision) => Promise<void>;
}) {
  const toolBlocks = useMemo(
    () => blocks.filter((b): b is ToolTurnBlock => b.kind === "tool"),
    [blocks]
  );
  // Resolved cards are dropped: the matching tool call already shows the
  // action and its outcome, so keeping both reads as a duplicate.
  const pendingApprovalBlocks = useMemo(() => blocks.filter(isPendingApprovalBlock), [blocks]);
  const steps = useMemo(
    () => toolActivitiesToTimelineSteps(toolBlocks.map(toolBlockToActivity)),
    [toolBlocks]
  );

  if (steps.length === 0 && pendingApprovalBlocks.length === 0) return null;

  return (
    <div
      className="tool-timeline ml-16 w-[calc(100%-3.25rem)] max-w-[960px]"
      data-testid="inline-tool-activity-list"
    >
      <ol className="m-0 flex list-none flex-col gap-2 p-0">
        {steps.map((step) => (
          <ActivityStep card={step} key={step.id} />
        ))}
        {pendingApprovalBlocks.map((block) => (
          <ApprovalCard key={block.id} block={block} onResolve={onResolveApproval} />
        ))}
      </ol>
    </div>
  );
}

const VERIFICATION_LABELS: Record<VerificationActivity["status"], string> = {
  running: "Checking…",
  pass: "Passed",
  concerns: "Concerns found",
  fail: "Problems found",
  unavailable: "Unavailable",
};

function verificationCard(messageId: string, verification: VerificationActivity): ActionCard {
  const sections: ActionCardSection[] = [];
  if (verification.summary) {
    sections.push({ type: "text", title: "Summary", content: verification.summary });
  }
  if (verification.concerns.length > 0) {
    sections.push({
      type: "text",
      title: "Concerns",
      content: verification.concerns.map((concern) => `• ${concern}`).join("\n"),
    });
  }
  return {
    id: `verification-${messageId}`,
    type: "search",
    summary: "Verify response",
    target: VERIFICATION_LABELS[verification.status],
    status: verification.status === "running" ? "calling" : "completed",
    sections,
    subagent: subagentCardView(verification.activity),
  };
}

/** The background check of a finished reply, live while it runs. */
function VerificationRow({ message }: { message: Message }) {
  if (!message.verification) return null;
  const card = verificationCard(message.id, message.verification);
  return (
    <div
      className="tool-timeline ml-16 w-[calc(100%-3.25rem)] max-w-[960px]"
      data-testid="verification-activity"
    >
      <ol className="m-0 flex list-none flex-col gap-2 p-0">
        <ActivityStep card={card} />
      </ol>
    </div>
  );
}

function AgentTextBlock({
  block,
  live,
  onMount,
}: {
  block: TextTurnBlock;
  live: boolean;
  onMount: (node: HTMLDivElement | null) => void;
}) {
  if (!block.text) return null;

  return (
    <div
      ref={live && block.text.trimStart() ? onMount : undefined}
      className="agent-text-block ml-16 w-[calc(100%-3.25rem)] min-w-0 max-w-[680px] rounded-lg border border-surface-overlay bg-surface-base px-3 py-3 text-body leading-relaxed text-text-primary [overflow-wrap:anywhere] prose"
    >
      <Streamdown animated={live} plugins={{ code: codePlugin }} linkSafety={linkSafety}>
        {block.text}
      </Streamdown>
    </div>
  );
}

function ReasoningBlock({ block }: { block: ReasoningTurnBlock }) {
  if (!block.text) return null;
  return (
    <div
      className="agent-reasoning-block ml-16 w-[calc(100%-3.25rem)] min-w-0 max-w-[680px] rounded-md border border-dashed border-surface-overlay bg-surface-base/40 px-3 py-2 text-caption text-text-muted font-mono whitespace-pre-wrap [overflow-wrap:anywhere]"
      data-testid={`agent-reasoning-${block.id}`}
      data-phase={block.phase}
      aria-live="polite"
    >
      {block.text}
    </div>
  );
}

function AgentHeader({ timestamp, thinking = false }: { timestamp: Date; thinking?: boolean }) {
  const timeStr = timestamp.toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
  });

  return (
    <div className="flex items-center gap-2">
      <div
        className={`agent-avatar w-[22px] h-[22px] rounded-full flex items-center justify-center font-body text-caption font-semibold shrink-0 bg-accent-action text-text-inverse ${
          thinking ? "agent-avatar--thinking" : ""
        }`}
        aria-hidden="true"
      >
        G
      </div>
      <span className="text-body-sm font-medium text-text-secondary">Gospel</span>
      <time className="font-mono text-caption text-text-muted tracking-[0.02em]">{timeStr}</time>
    </div>
  );
}

function AgentTurnBlock({
  message,
  currentTurn,
  isThinking,
  onResolveApproval,
  onRetry,
  onFork,
  actionsDisabled,
  replacesPlaceholder,
}: AgentTurnBlockProps) {
  const turnId = currentTurn?.id ?? message?.id ?? "agent-turn";
  const fallbackTimestampRef = useRef<Date | null>(null);
  if (!fallbackTimestampRef.current) {
    fallbackTimestampRef.current = new Date();
  }
  const timestamp = currentTurn?.createdAt ?? message?.timestamp ?? fallbackTimestampRef.current;
  const liveBlocks =
    currentTurn?.blocks ??
    message?.blocks ??
    (message?.content
      ? [{ kind: "text" as const, id: `${turnId}-legacy-text`, text: message.content }]
      : []);
  const isLive = Boolean(currentTurn);
  // Reasoning is ephemeral and approval cards are live-only prompts while
  // pending: drop resolved approvals before segment coalescing and strip any
  // leftover reasoning or approval blocks from finalized messages.
  const blocks = liveBlocks.filter((block) => isRenderedTurnBlock(block, isLive));
  const showThinkingIndicator = blocks.length === 0 && isThinking;
  // Consume the reveal on the first committed text node, even if the stream later clears it.
  const revealPending = useRef(isLive && (showThinkingIndicator || replacesPlaceholder));
  const revealFirstText = useCallback((node: HTMLDivElement | null) => {
    if (!node || !revealPending.current) return;
    revealPending.current = false;
    node.classList.add("response-enter");
  }, []);
  const toolBlocks = blocks.filter((block): block is ToolTurnBlock => block.kind === "tool");
  const showActions = Boolean(message && !currentTurn);
  const segments = useMemo(() => coalesceBlocks(blocks), [blocks]);

  return (
    <div className="agent-turn group flex flex-col gap-2" data-testid={`agent-turn-${turnId}`}>
      <AgentHeader timestamp={timestamp} thinking={showThinkingIndicator} />
      {isLive && toolBlocks.some((block) => block.status === "calling") && (
        <div className="running-pill-wrap ml-16 flex w-[calc(100%-3.25rem)] max-w-[960px] flex-col">
          <RunningPill toolBlocks={toolBlocks} />
        </div>
      )}
      {showThinkingIndicator ? (
        <ThinkingIndicator />
      ) : (
        <div className="contents">
          {segments.map((segment) =>
            segment.kind === "text" ? (
              <AgentTextBlock
                block={segment.block}
                live={isLive}
                onMount={revealFirstText}
                key={segment.block.id}
              />
            ) : segment.kind === "reasoning" ? (
              <ReasoningBlock block={segment.block} key={segment.block.id} />
            ) : (
              <ToolTimeline
                blocks={segment.blocks}
                key={`tools-${segment.blocks[0].id}`}
                onResolveApproval={onResolveApproval}
              />
            )
          )}
        </div>
      )}
      {message && !currentTurn && <VerificationRow message={message} />}
      {message?.error && <ErrorBlock message={message.error} />}
      {showActions && message && (
        <MessageActions
          message={message}
          className="ml-16"
          onRetry={onRetry}
          onFork={onFork}
          actionsDisabled={actionsDisabled}
        />
      )}
    </div>
  );
}

export function ChatView({
  messages,
  workspacePath,
  isThinking,
  currentTurn,
  onResolveApproval,
  onRetry,
  onFork,
  actionsDisabled,
  historyLoading = false,
  onRetryHistory,
  hasMoreHistory,
  earlierHistoryLoading = false,
  onLoadEarlier,
}: ChatViewProps) {
  const scrollContainerRef = useRef<HTMLElement | null>(null);
  const shouldFollowRef = useRef(true);
  const isEmpty = messages.length === 0 && !currentTurn && !isThinking && !historyLoading;
  const visibleTurns = useMemo(() => {
    const turns: Array<
      | { type: "message"; message: Message }
      | { type: "currentTurn"; currentTurn: CurrentTurn }
      | { type: "thinking" }
    > = messages.map((message) => ({ type: "message", message }));
    if (currentTurn) {
      turns.push({ type: "currentTurn", currentTurn });
    } else if (isThinking) {
      const lastMessage = messages[messages.length - 1];
      if (lastMessage?.role !== "agent") {
        turns.push({ type: "thinking" });
      }
    }
    return turns;
  }, [messages, currentTurn, isThinking]);
  const hadPlaceholder = useRef(false);
  const hasPlaceholder = visibleTurns.at(-1)?.type === "thinking";
  useLayoutEffect(() => {
    hadPlaceholder.current = hasPlaceholder;
  }, [hasPlaceholder]);
  const firstMessageIdRef = useRef<string | null>(null);
  const lastScrollHeightRef = useRef(0);
  const updateShouldFollow = useCallback(() => {
    const element = scrollContainerRef.current;
    if (!element) return;
    shouldFollowRef.current = isNearBottom(element);
    // Keep the prepend anchor's height baseline fresh between commits.
    lastScrollHeightRef.current = element.scrollHeight;
  }, []);
  const scrollToBottom = useCallback(() => {
    const element = scrollContainerRef.current;
    if (!element) return;
    element.scrollTop = element.scrollHeight;
  }, []);
  const lastUserMessageId = useMemo(() => {
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      if (messages[index].role === "user") return messages[index].id;
    }
    return null;
  }, [messages]);

  // The message ID is an intentional trigger: a new user turn resumes auto-follow.
  // biome-ignore lint/correctness/useExhaustiveDependencies: The dependency triggers the ref reset.
  useLayoutEffect(() => {
    shouldFollowRef.current = true;
  }, [lastUserMessageId]);

  // Scroll anchoring for prepends: when an earlier-history page lands above the
  // previously first message, shift scrollTop by the added height so the viewport
  // holds on the same message instead of jumping.
  useLayoutEffect(() => {
    const element = scrollContainerRef.current;
    const firstId = messages[0]?.id ?? null;
    const previousId = firstMessageIdRef.current;
    if (
      element &&
      previousId &&
      firstId !== previousId &&
      messages.some((m) => m.id === previousId)
    ) {
      element.scrollTop += element.scrollHeight - lastScrollHeightRef.current;
      shouldFollowRef.current = false;
    }
    firstMessageIdRef.current = firstId;
    if (element) lastScrollHeightRef.current = element.scrollHeight;
  }, [messages, visibleTurns]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: New rendered turns trigger scrolling.
  useLayoutEffect(() => {
    if (!shouldFollowRef.current) return;
    scrollToBottom();
  }, [visibleTurns, scrollToBottom]);

  if (isEmpty && !onRetryHistory) {
    return (
      <main className="chat-view chat-empty-state flex-1 overflow-y-auto overflow-x-hidden flex flex-col items-center justify-center">
        <div className="flex flex-col items-center gap-2">
          <p className="text-heading text-text-primary font-medium">What can I help you with?</p>
          <p className="text-body-sm text-text-secondary">
            Send a message to get started. Your other tasks can keep running.
          </p>
          <p
            className="max-w-full px-4 text-center font-mono text-mono text-text-muted [overflow-wrap:anywhere]"
            dir="auto"
          >
            {workspacePath}
          </p>
        </div>
      </main>
    );
  }

  return (
    <main
      ref={scrollContainerRef}
      className="chat-view flex-1 overflow-y-auto overflow-x-hidden flex flex-col relative"
      aria-live="polite"
      onScroll={updateShouldFollow}
    >
      <div className="chat-feed flex-1 flex flex-col gap-5 py-5 px-8 max-w-full">
        {onRetryHistory && (
          <>
            <ErrorBlock message="Could not load messages for this task." />
            <button type="button" className="chat-earlier" onClick={onRetryHistory}>
              Retry loading messages
            </button>
          </>
        )}
        {hasMoreHistory && !historyLoading && !onRetryHistory && (
          <EarlierHistorySentinel loading={earlierHistoryLoading} onVisible={onLoadEarlier} />
        )}
        {historyLoading && <HistorySkeleton />}
        {visibleTurns.map((turn) => {
          if (turn.type === "currentTurn") {
            return (
              <AgentTurnBlock
                key={turn.currentTurn.id}
                currentTurn={turn.currentTurn}
                replacesPlaceholder={hadPlaceholder.current}
                isThinking={isThinking}
                onResolveApproval={onResolveApproval}
              />
            );
          }

          if (turn.type === "thinking") {
            return (
              <AgentTurnBlock
                key="thinking-placeholder"
                message={{
                  id: "thinking-placeholder",
                  role: "agent",
                  content: "",
                  timestamp: new Date(0),
                }}
                isThinking={isThinking}
                onResolveApproval={onResolveApproval}
              />
            );
          }

          const msg = turn.message;
          return msg.role === "agent" ? (
            <AgentTurnBlock
              key={msg.id}
              message={msg}
              isThinking={isThinking}
              onResolveApproval={onResolveApproval}
              onRetry={onRetry}
              onFork={onFork}
              actionsDisabled={actionsDisabled}
            />
          ) : (
            <div key={msg.id} className="flex flex-col gap-1.5">
              <MessageBlock message={msg} />
            </div>
          );
        })}
      </div>
    </main>
  );
}
