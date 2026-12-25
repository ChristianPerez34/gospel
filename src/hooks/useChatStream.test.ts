import { invoke } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { act, renderHook } from "@testing-library/react";
import { useLayoutEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { captureEvents } from "../test/events";
import type { ApprovalRequest, CurrentTurn, Message, TurnBlock } from "../types";
import { setFrameSchedulerForTest, useChatStream } from "./useChatStream";

let triggerEvent: ReturnType<typeof captureEvents>["triggerEvent"];
let unlisteners: ReturnType<typeof captureEvents>["unlisteners"];

interface RenderChatStreamOptions {
  onMessages?: React.Dispatch<React.SetStateAction<Message[]>>;
  onMessagesForSession?: (
    sessionId: string | null,
    updater: (prev: Message[]) => Message[]
  ) => void;
  onLiveTurnForSession?: (sessionId: string | null, turn: CurrentTurn | null) => void;
  onStatusForSession?: (sessionId: string | null, status: string) => void;
  onStatusChange?: (status: string) => void;
  onErrorToast?: (message: string, action?: { label: string; onClick: () => void }) => void;
  onSuccessToast?: (message: string) => void;
  onOpenSettings?: () => void;
  onResolveApproval?: (id: string, decision: string) => Promise<unknown>;
  sessionId?: string | null;
}

function renderChatStream(options: RenderChatStreamOptions = {}) {
  return renderHook(() => useChatStream(options));
}

function latestCompleteStreamingRunId(): string {
  const call = [...vi.mocked(invoke).mock.calls]
    .reverse()
    .find(([command]) => command === "complete_streaming");
  const runId = (call?.[1] as { runId?: string } | undefined)?.runId;
  if (!runId) throw new Error("complete_streaming was not invoked with a runId");
  return runId;
}

async function startBgRun(result: { current: { startStream: (o: never) => Promise<unknown> } }) {
  await act(async () => {
    await result.current.startStream({
      provider: "openai",
      prompt: "hi",
      model: "gpt-4o",
      sessionId: "session-b",
    } as never);
  });
  return latestCompleteStreamingRunId();
}

function livePublishes(mock: { mock: { calls: unknown[][] } }) {
  return mock.mock.calls.filter((call) => (call as unknown[])[1] != null);
}

const BASE_APPROVAL_REQUEST: ApprovalRequest = {
  id: "approval-1",
  kind: "command",
  tool_name: "shell",
  title: "Run command",
  summary: "Runs `ls`",
  reason: "Mutating shell command",
  risk: "mutating",
  workspace_scoped: true,
  expires_at_ms: 1_800_000_060_000,
};

function turnText(turn: { blocks?: TurnBlock[] } | null | undefined): string {
  return (turn?.blocks ?? [])
    .filter((b) => b.kind === "text")
    .map((b) => (b as { text: string }).text)
    .join("");
}

function lastLiveTurn(
  onLiveTurnForSession: ReturnType<typeof vi.fn>,
  sessionId: string
): CurrentTurn | null {
  const calls = onLiveTurnForSession.mock.calls.filter(([sid]) => sid === sessionId);
  return calls.length > 0 ? (calls[calls.length - 1][1] as CurrentTurn | null) : null;
}

function streamedRunIds(): string[] {
  return vi
    .mocked(invoke)
    .mock.calls.filter(([cmd]) => cmd === "complete_streaming")
    .map(([, args]) => (args as { runId: string }).runId);
}

describe("useChatStream", () => {
  beforeEach(() => {
    ({ triggerEvent, unlisteners } = captureEvents());
    vi.mocked(invoke).mockImplementation(async (cmd: string) => {
      if (cmd === "complete_streaming") return "run-active";
      return undefined as unknown;
    });
  });

  afterEach(() => {
    vi.clearAllMocks();
  });

  describe("token and done listeners", () => {
    it("discards a failed attempt's text and reasoning while preserving completed tools", async () => {
      const { result } = renderChatStream();
      await act(async () => {});
      await act(async () => {
        triggerEvent("llm-token", "Kept 🧪");
        triggerEvent("llm-tool-call", { id: "call-1", name: "read_file", arguments: {} });
        triggerEvent("llm-tool-result", { id: "call-1", name: "read_file", result: "Done" });
        triggerEvent("llm-reasoning", { id: "failed-r1", text: "Discard", phase: "delta" });
        triggerEvent("llm-token", "Broken partial");
        triggerEvent("llm-retry-reset", { text: "Kept 🧪", reasoningIds: ["failed-r1"] });
        triggerEvent("llm-token", "Recovered");
      });
      expect(turnText(result.current.currentTurn)).toBe("Kept 🧪Recovered");
      expect(result.current.currentTurn!.blocks.some((block) => block.kind === "reasoning")).toBe(
        false
      );
      expect(
        result.current.currentTurn!.blocks.some(
          (block) => block.kind === "tool" && block.id === "call-1"
        )
      ).toBe(true);
    });

    it("ignores stale retry resets", async () => {
      const { result } = renderChatStream();
      await act(async () => {});
      await act(async () => {
        triggerEvent("llm-token", "Current output");
        triggerEvent("llm-retry-reset", { runId: "old-run", text: "", reasoningIds: [] });
      });
      expect(turnText(result.current.currentTurn)).toBe("Current output");
    });

    it("resets a background attempt without changing the focused session", async () => {
      const onLiveTurnForSession = vi.fn();
      const { result } = renderChatStream({ sessionId: "session-a", onLiveTurnForSession });
      await act(async () => {});
      const runId = await startBgRun(result);
      await act(async () => {
        triggerEvent("llm-tool-call", { id: "focused-tool", name: "read_file", arguments: {} });
        triggerEvent("llm-token", { runId, token: "Kept partial" });
        triggerEvent("llm-retry-reset", { runId, text: "Kept ", reasoningIds: [] });
        triggerEvent("llm-token", { runId, token: "recovered" });
        triggerEvent("llm-tool-call", { runId, id: "bg-tool", name: "read_file", arguments: {} });
      });
      expect(turnText(lastLiveTurn(onLiveTurnForSession, "session-b"))).toBe("Kept recovered");
      expect(
        result.current.currentTurn?.blocks.some(
          (block) => block.kind === "tool" && block.id === "focused-tool"
        )
      ).toBe(true);
      expect(turnText(result.current.currentTurn)).toBe("");
    });

    it("llm-token appends a token to currentTurn.blocks", async () => {
      const { result } = renderChatStream();
      await act(async () => {});

      await act(async () => {
        triggerEvent<string>("llm-token", "Hello");
      });

      expect(result.current.currentTurn).not.toBeNull();
      const turn = result.current.currentTurn!;
      expect(turn.blocks).toHaveLength(1);
      expect(turn.blocks[0]).toMatchObject({ kind: "text", text: "Hello" });
    });

    it("llm-token with no current turn lazily creates one", async () => {
      const { result } = renderChatStream();
      await act(async () => {});

      expect(result.current.currentTurn).toBeNull();

      await act(async () => {
        triggerEvent<string>("llm-token", "lazy");
      });

      expect(result.current.currentTurn).not.toBeNull();
      const turn = result.current.currentTurn!;
      expect(turn.id).toMatch(/^turn-/);
      expect(turn.createdAt).toBeInstanceOf(Date);
      expect(turn.blocks).toHaveLength(1);
    });

    it("llm-done finalizes the turn, strips reasoning blocks, calls onMessages", async () => {
      const onMessages = vi.fn();
      const onStatusChange = vi.fn();
      const { result } = renderChatStream({ onMessages, onStatusChange });
      await act(async () => {});

      await act(async () => {
        triggerEvent("llm-token", "visible-text");
      });
      await act(async () => {
        triggerEvent("llm-reasoning", { id: "r1", text: "secret thoughts", phase: "delta" });
      });

      expect(result.current.currentTurn!.blocks.some((b) => b.kind === "reasoning")).toBe(true);

      await act(async () => {
        triggerEvent<string>("llm-done", "final-answer");
      });

      expect(result.current.currentTurn).toBeNull();
      expect(onStatusChange).toHaveBeenCalledWith("connected");

      expect(onMessages).toHaveBeenCalledTimes(1);
      const setter = onMessages.mock.calls[0][0] as (prev: Message[]) => Message[];
      const next = setter([]);
      expect(next).toHaveLength(1);
      const message = next[0];
      expect(message.role).toBe("agent");
      expect(message.content).toBe("final-answer");
      expect(message.blocks).toBeDefined();
      expect(message.blocks!.some((b) => b.kind === "reasoning")).toBe(false);
      expect(message.blocks!.some((b) => b.kind === "text")).toBe(true);
    });

    it("llm-done with object payload prefers response field over streamed text", async () => {
      const onMessages = vi.fn();
      renderChatStream({ onMessages });
      await act(async () => {});

      await act(async () => {
        triggerEvent("llm-token", "streamed-text");
      });

      await act(async () => {
        triggerEvent("llm-done", {
          response: "backend-text",
          prompt_tokens: 10,
          response_tokens: 5,
          tool_calls: 0,
        });
      });

      expect(onMessages).toHaveBeenCalledTimes(1);
      const setter = onMessages.mock.calls[0][0] as (prev: Message[]) => Message[];
      const message = setter([])[0];
      expect(message.content).toBe("backend-text");
    });

    it("llm-error finalizes the turn with an error state", async () => {
      const onMessages = vi.fn();
      const onStatusChange = vi.fn();
      const onErrorToast = vi.fn();
      const { result } = renderChatStream({ onMessages, onStatusChange, onErrorToast });
      await act(async () => {});

      await act(async () => {
        triggerEvent("llm-token", "partial");
      });

      await act(async () => {
        triggerEvent<{ code: string; message: string }>("llm-error", {
          code: "RUNTIME",
          message: "boom",
        });
      });

      expect(result.current.currentTurn).toBeNull();
      expect(onStatusChange).toHaveBeenCalledWith("error");

      const setter = onMessages.mock.calls[0][0] as (prev: Message[]) => Message[];
      const message = setter([])[0];
      expect(message.role).toBe("agent");
      expect(message.error).toBe("boom");

      expect(onErrorToast).toHaveBeenCalledTimes(1);
      const [toastMessage, toastAction] = onErrorToast.mock.calls[0];
      expect(toastMessage).toBe("boom");
      expect(toastAction).toMatchObject({ label: "Retry" });
    });

    it("llm-error with no run_id lands on the single in-flight background session", async () => {
      const onMessagesForSession = vi.fn();
      const onStatusForSession = vi.fn();
      const onErrorToast = vi.fn();
      const { result } = renderChatStream({
        sessionId: "session-a",
        onMessagesForSession,
        onStatusForSession,
        onErrorToast,
      });
      await act(async () => {});
      const runId = await startBgRun(result);

      // The background session has a live turn, and the focused session has
      // an unrelated in-progress turn of its own.
      await act(async () => {
        triggerEvent("llm-tool-call", {
          runId,
          id: "bg-tool",
          name: "shell",
          arguments: "ls",
        });
      });
      await act(async () => {
        triggerEvent("llm-tool-call", { id: "fg-tool", name: "shell", arguments: "pwd" });
      });
      expect(result.current.currentTurn).not.toBeNull();

      await act(async () => {
        triggerEvent<{ code: string; message: string }>("llm-error", {
          code: "RUNTIME",
          message: "boom",
        });
      });

      const routed = onMessagesForSession.mock.calls.find(([sid]) => sid === "session-b");
      expect(routed).toBeDefined();
      const message = (routed![1] as (prev: Message[]) => Message[])([])[0];
      expect(message.error).toBe("boom");
      // The in-progress focused turn survives a failure that belongs elsewhere.
      expect(result.current.currentTurn).not.toBeNull();
      expect(onStatusForSession).toHaveBeenCalledWith("session-b", "error");
      expect(onErrorToast).toHaveBeenCalledTimes(1);
    });

    it("entitlement failures toast Open Settings instead of Retry", async () => {
      const onErrorToast = vi.fn();
      const onOpenSettings = vi.fn();
      renderChatStream({ onErrorToast, onOpenSettings });
      await act(async () => {});

      await act(async () => {
        triggerEvent<{ code: string; message: string }>("llm-error", {
          code: "ENTITLEMENT_FAILED",
          message: "Signing in again will not fix this.",
        });
      });

      expect(onErrorToast).toHaveBeenCalledWith(
        "Signing in again will not fix this.",
        expect.objectContaining({ label: "Open Settings" })
      );
    });

    it("auth-expired failures toast Sign in again", async () => {
      const onErrorToast = vi.fn();
      renderChatStream({ onErrorToast });
      await act(async () => {});

      await act(async () => {
        triggerEvent<{ code: string; message: string }>("llm-error", {
          code: "AUTH_EXPIRED",
          message: "Sign in again.",
        });
      });

      expect(onErrorToast).toHaveBeenCalledWith(
        "Sign in again.",
        expect.objectContaining({ label: "Sign in again" })
      );
    });
  });

  describe("tool and approval lifecycle", () => {
    it("llm-tool-call adds a pending tool block; matching llm-tool-result resolves it", async () => {
      const { result } = renderChatStream();
      await act(async () => {});

      await act(async () => {
        triggerEvent("llm-tool-call", { id: "t1", name: "shell", arguments: "ls" });
      });

      const turnAfterCall = result.current.currentTurn!;
      expect(turnAfterCall.blocks).toHaveLength(1);
      expect(turnAfterCall.blocks[0]).toMatchObject({
        kind: "tool",
        id: "t1",
        name: "shell",
        status: "calling",
      });

      await act(async () => {
        triggerEvent("llm-tool-result", { id: "t1", name: "shell", result: "output" });
      });

      const turnAfterResult = result.current.currentTurn!;
      expect(turnAfterResult.blocks).toHaveLength(1);
      expect(turnAfterResult.blocks[0]).toMatchObject({
        kind: "tool",
        id: "t1",
        status: "completed",
        result: "output",
      });
    });

    it("llm-tool-result with an unknown id logs a warning and appends as completed", async () => {
      const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
      const { result } = renderChatStream();
      await act(async () => {});

      await act(async () => {
        triggerEvent("llm-tool-result", { id: "orphan", name: "x", result: "r" });
      });

      expect(warnSpy).toHaveBeenCalled();
      const warnArgs = warnSpy.mock.calls[0];
      expect(String(warnArgs[0])).toContain("appending as completed");

      const turn = result.current.currentTurn!;
      const block = turn.blocks.find((b) => b.kind === "tool" && b.id === "orphan");
      expect(block).toBeDefined();
      expect(block).toMatchObject({
        kind: "tool",
        id: "orphan",
        status: "completed",
        result: "r",
      });

      warnSpy.mockRestore();
    });

    it("approval-requested emits the request; approval-resolved transitions the card", async () => {
      const onResolveApproval = vi.fn().mockResolvedValue(undefined);
      const { result } = renderChatStream({ onResolveApproval });
      await act(async () => {});

      await act(async () => {
        triggerEvent("approval-requested", BASE_APPROVAL_REQUEST);
      });

      const pendingTurn = result.current.currentTurn!;
      const approvalBlock = pendingTurn.blocks.find((b) => b.kind === "approval");
      expect(approvalBlock).toBeDefined();
      expect(approvalBlock).toMatchObject({
        kind: "approval",
        id: "approval-1",
        status: "pending",
        toolName: "shell",
        approvalKind: "command",
        expiresAtMs: BASE_APPROVAL_REQUEST.expires_at_ms,
      });

      await act(async () => {
        await result.current.resolveApproval("approval-1", "approve");
      });
      expect(onResolveApproval).toHaveBeenCalledWith("approval-1", "approve");

      await act(async () => {
        triggerEvent("approval-resolved", { id: "approval-1", outcome: "approved" });
      });

      const resolvedTurn = result.current.currentTurn!;
      const resolvedBlock = resolvedTurn.blocks.find(
        (b) => b.kind === "approval" && b.id === "approval-1"
      );
      expect(resolvedBlock).toMatchObject({
        kind: "approval",
        id: "approval-1",
        status: "approved",
      });
    });

    it("preserves workspace scope on command approval cards", async () => {
      const { result } = renderChatStream();
      await act(async () => {});

      await act(async () => {
        triggerEvent("approval-requested", {
          ...BASE_APPROVAL_REQUEST,
          id: "approval-escape",
          workspace_scoped: false,
        });
      });

      const approvalBlock = result.current.currentTurn!.blocks.find(
        (block) => block.kind === "approval" && block.id === "approval-escape"
      );
      expect(approvalBlock).toMatchObject({ workspaceScoped: false });
    });

    it("resolveApproval invokes the resolver on every call (not call-site idempotent); card transitions once per approval-resolved event", async () => {
      const onResolveApproval = vi.fn().mockResolvedValue(undefined);
      const { result } = renderChatStream({ onResolveApproval });
      await act(async () => {});

      await act(async () => {
        triggerEvent("approval-requested", BASE_APPROVAL_REQUEST);
      });

      await act(async () => {
        await result.current.resolveApproval("approval-1", "approve");
        await result.current.resolveApproval("approval-1", "approve");
      });

      expect(onResolveApproval).toHaveBeenCalledTimes(2);

      await act(async () => {
        triggerEvent("approval-resolved", { id: "approval-1", outcome: "approved" });
      });

      const turn = result.current.currentTurn!;
      const approvalBlocks = turn.blocks.filter(
        (b) => b.kind === "approval" && b.id === "approval-1"
      );
      expect(approvalBlocks).toHaveLength(1);
      expect(approvalBlocks[0]).toMatchObject({ status: "approved" });
    });

    it("resolves with always_allow decision and handles auto_approved outcome", async () => {
      const onResolveApproval = vi.fn().mockResolvedValue(undefined);
      const { result } = renderChatStream({ onResolveApproval });
      await act(async () => {});

      await act(async () => {
        triggerEvent("approval-requested", BASE_APPROVAL_REQUEST);
      });

      await act(async () => {
        await result.current.resolveApproval("approval-1", "always_allow");
      });
      expect(onResolveApproval).toHaveBeenCalledWith("approval-1", "always_allow");

      await act(async () => {
        triggerEvent("approval-resolved", { id: "approval-1", outcome: "auto_approved" });
      });

      const turn = result.current.currentTurn!;
      const block = turn.blocks.find((b) => b.kind === "approval" && b.id === "approval-1");
      expect(block).toMatchObject({
        kind: "approval",
        id: "approval-1",
        status: "auto_approved",
      });
    });

    it("approval-requested with a background run_id stashes the card under that session, not currentTurn", async () => {
      const onLiveTurnForSession = vi.fn();
      const { result } = renderChatStream({
        sessionId: "session-a",
        onLiveTurnForSession,
      });
      await act(async () => {});

      // Start a run owned by a different (background) session.
      const runId = await startBgRun(result);

      await act(async () => {
        triggerEvent("approval-requested", {
          ...BASE_APPROVAL_REQUEST,
          run_id: runId,
        });
      });

      // The focused session's live turn stays empty; the card landed on the
      // owning session's stashed turn instead.
      expect(result.current.currentTurn).toBeNull();
      const backgroundCall = onLiveTurnForSession.mock.calls.find(
        ([sessionId]) => sessionId === "session-b"
      );
      expect(backgroundCall).toBeDefined();
      const stashedTurn = backgroundCall![1] as CurrentTurn;
      const approvalBlock = stashedTurn.blocks.find((b) => b.kind === "approval");
      expect(approvalBlock).toMatchObject({
        kind: "approval",
        id: "approval-1",
        status: "pending",
        toolName: "shell",
        approvalKind: "command",
      });
    });

    it("approval-resolved for a background run updates the stashed card", async () => {
      const onLiveTurnForSession = vi.fn();
      const { result } = renderChatStream({
        sessionId: "session-a",
        onLiveTurnForSession,
      });
      await act(async () => {});

      const runId = await startBgRun(result);

      await act(async () => {
        triggerEvent("approval-requested", {
          ...BASE_APPROVAL_REQUEST,
          run_id: runId,
        });
      });
      await act(async () => {
        triggerEvent("approval-resolved", {
          id: "approval-1",
          outcome: "approved",
          run_id: runId,
        });
      });

      expect(result.current.currentTurn).toBeNull();
      const sessionCalls = onLiveTurnForSession.mock.calls.filter(
        ([sessionId]) => sessionId === "session-b"
      );
      expect(sessionCalls.length).toBeGreaterThanOrEqual(2);
      const lastTurn = sessionCalls[sessionCalls.length - 1][1] as CurrentTurn;
      const block = lastTurn.blocks.find((b) => b.kind === "approval" && b.id === "approval-1");
      expect(block).toMatchObject({
        kind: "approval",
        id: "approval-1",
        status: "approved",
      });
    });

    it("approval-requested with no run_id falls back to the focused session", async () => {
      const onLiveTurnForSession = vi.fn();
      const { result } = renderChatStream({
        sessionId: "session-a",
        onLiveTurnForSession,
      });
      await act(async () => {});

      // A background run exists, but a legacy payload with no run_id still
      // routes to the focused session (status quo for runId-less emitters).
      await startBgRun(result);

      await act(async () => {
        triggerEvent("approval-requested", BASE_APPROVAL_REQUEST);
      });

      const turn = result.current.currentTurn!;
      const approvalBlock = turn.blocks.find((b) => b.kind === "approval");
      expect(approvalBlock).toMatchObject({
        kind: "approval",
        id: "approval-1",
        status: "pending",
      });
      // Nothing was stashed for the background session.
      expect(
        livePublishes(onLiveTurnForSession).filter(([sessionId]) => sessionId === "session-b")
      ).toHaveLength(0);
    });

    it("approval-requested with an unknown run_id is dropped as stale", async () => {
      const onLiveTurnForSession = vi.fn();
      const { result } = renderChatStream({
        sessionId: "session-a",
        onLiveTurnForSession,
      });
      await act(async () => {});

      await startBgRun(result);

      await act(async () => {
        triggerEvent("approval-requested", {
          ...BASE_APPROVAL_REQUEST,
          run_id: "run-stale",
        });
      });

      expect(result.current.currentTurn).toBeNull();
      expect(livePublishes(onLiveTurnForSession)).toHaveLength(0);
    });

    it("approval-resolved with no matching card creates no turn (no ghost)", async () => {
      const onLiveTurnForSession = vi.fn();
      const { result } = renderChatStream({
        sessionId: "session-a",
        onLiveTurnForSession,
      });
      await act(async () => {});

      const runId = await startBgRun(result);

      // Resolved for an unknown approval id on an active background run:
      // no stashed card exists, so nothing is published and no ghost turn
      // is created.
      await act(async () => {
        triggerEvent("approval-resolved", {
          id: "approval-unknown",
          outcome: "approved",
          run_id: runId,
        });
      });

      expect(result.current.currentTurn).toBeNull();
      expect(livePublishes(onLiveTurnForSession)).toHaveLength(0);
    });

    it("approval with run_id renders foreground when no session is focused", async () => {
      const onLiveTurnForSession = vi.fn();
      const { result } = renderChatStream({ onLiveTurnForSession });
      await act(async () => {});

      await act(async () => {
        result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: "session-b",
        });
      });
      const runId = latestCompleteStreamingRunId();

      await act(async () => {
        triggerEvent("approval-requested", {
          ...BASE_APPROVAL_REQUEST,
          run_id: runId,
        });
      });

      // Matches llm-token behavior with focused == null: foreground.
      expect(result.current.currentTurn).not.toBeNull();
      expect(result.current.currentTurn!.blocks.find((b) => b.kind === "approval")).toMatchObject({
        id: "approval-1",
        status: "pending",
      });
      expect(livePublishes(onLiveTurnForSession)).toHaveLength(0);
    });
  });

  describe("listener lifecycle", () => {
    it("unmounting the hook calls each listener's unlisten", async () => {
      const { unmount } = renderChatStream();
      await act(async () => {});

      expect(unlisteners).toHaveLength(13);

      act(() => {
        unmount();
      });

      for (const unlisten of unlisteners) expect(unlisten).toHaveBeenCalledTimes(1);
    });

    it("accepts events for the active run before complete_streaming resolves", async () => {
      const onMessages = vi.fn();
      const onStatusChange = vi.fn();
      let resolveStreaming: ((runId: string) => void) | undefined;
      vi.mocked(invoke).mockImplementation((cmd: string) => {
        if (cmd === "complete_streaming") {
          return new Promise<string>((resolve) => {
            resolveStreaming = resolve;
          });
        }
        return Promise.resolve(undefined as unknown);
      });

      // The hook's sessionId prop mirrors the focused session; the run's own
      // session is focused so its tokens stream into the visible turn.
      const { result } = renderChatStream({
        onMessages,
        onStatusChange,
        sessionId: "s-pending",
      });
      await act(async () => {});

      let streamingPromise: Promise<string> | undefined;
      act(() => {
        streamingPromise = result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: "s-pending",
        });
      });

      const runId = latestCompleteStreamingRunId();
      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId,
          token: "arrived while invoke is pending",
        });
      });

      expect(result.current.currentTurn?.blocks[0]).toMatchObject({
        kind: "text",
        text: "arrived while invoke is pending",
      });

      await act(async () => {
        triggerEvent("llm-done", {
          runId,
          response: "completed while invoke is pending",
        });
      });

      expect(result.current.currentTurn).toBeNull();
      expect(onStatusChange).toHaveBeenCalledWith("connected");
      const setter = onMessages.mock.calls[0][0] as (prev: Message[]) => Message[];
      expect(setter([])[0]?.content).toBe("completed while invoke is pending");

      await act(async () => {
        resolveStreaming?.(runId);
        await streamingPromise;
      });
    });

    it("late llm-token with a non-matching run_id is ignored (per-run isolation)", async () => {
      // Focused on the run's session so its tokens stream into the visible
      // turn; an unknown run_id must not leak in.
      const { result } = renderChatStream({ sessionId: "s-1" });
      await act(async () => {});

      // Start a run: the active run id is registered. Simulate tokens from the
      // active run to build up a turn.
      await act(async () => {
        result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: "s-1",
        });
      });
      const runId = latestCompleteStreamingRunId();
      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId,
          token: "first",
        });
      });
      expect(result.current.currentTurn).not.toBeNull();
      expect(result.current.currentTurn!.blocks).toHaveLength(1);

      // A late token from a *previous* run (different run_id) must be ignored,
      // not appended to the active turn.
      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId: "run-stale",
          token: "stale",
        });
      });

      expect(result.current.currentTurn).not.toBeNull();
      const turn = result.current.currentTurn!;
      expect(turn.blocks).toHaveLength(1);
      expect(turn.blocks[0]).toMatchObject({ kind: "text", text: "first" });
    });
  });

  describe("cancelStream", () => {
    it("cancelStream invokes cancel_streaming and finalizes the current turn as cancelled", async () => {
      const onMessages = vi.fn();
      const onStatusChange = vi.fn();
      let resolveStreaming: ((runId: string) => void) | undefined;
      vi.mocked(invoke).mockImplementation((cmd: string) => {
        if (cmd === "complete_streaming") {
          return new Promise<string>((resolve) => {
            resolveStreaming = resolve;
          });
        }
        return Promise.resolve(undefined as unknown);
      });
      const { result } = renderChatStream({
        onMessages,
        onStatusChange,
        sessionId: "s-cancel",
      });
      await act(async () => {});

      let streamingPromise: Promise<string> | undefined;
      act(() => {
        streamingPromise = result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: "s-cancel",
        });
      });
      const runId = latestCompleteStreamingRunId();
      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId,
          token: "partial",
        });
      });
      expect(result.current.currentTurn).not.toBeNull();

      await act(async () => {
        await result.current.cancelStream();
        triggerEvent("llm-cancelled", { runId });
      });

      expect(invoke).toHaveBeenCalledWith("cancel_streaming", {
        sessionId: "s-cancel",
        runId,
      });
      expect(onStatusChange).toHaveBeenCalledWith("connected");
      expect(result.current.currentTurn).toBeNull();
      expect(onMessages).toHaveBeenCalledTimes(1);
      const setter = onMessages.mock.calls[0][0] as (prev: Message[]) => Message[];
      const message = setter([])[0];
      expect(message.role).toBe("agent");
      expect(message.content).toBe("partial");

      // Subsequent tokens do not create a new turn (run id is now null but the
      // stale guard drops events whose runId doesn't match null active).
      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId,
          token: "after-cancel",
        });
      });
      expect(result.current.currentTurn).toBeNull();

      await act(async () => {
        resolveStreaming?.(runId);
        await streamingPromise;
      });
    });

    it.each([
      { label: "focused", background: false },
      { label: "background", background: true },
    ])("drops pending approvals while preserving tool blocks when llm-error aborts a $label run", async ({
      background,
    }) => {
      const onMessagesForSession = vi.fn();
      const sessionId = background ? "session-b" : "session-a";
      const { result } = renderChatStream({ sessionId: "session-a", onMessagesForSession });
      await act(async () => {});
      await act(async () => {
        await result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId,
        });
      });
      const runId = latestCompleteStreamingRunId();

      await act(async () => {
        triggerEvent("llm-tool-call", { runId, id: "done", name: "read_file" });
        triggerEvent("llm-tool-result", { runId, id: "done", name: "read_file", result: "ok" });
        triggerEvent("llm-tool-call", { runId, id: "running", name: "run_shell_command" });
        triggerEvent("approval-requested", { ...BASE_APPROVAL_REQUEST, run_id: runId });
        triggerEvent("llm-error", { runId, code: "RUNTIME", message: "boom" });
      });

      const update = onMessagesForSession.mock.calls.find(([id]) => id === sessionId)![1] as (
        prev: Message[]
      ) => Message[];
      const blocks = update([])[0].blocks!;
      expect(blocks.find((block) => block.id === "done")).toMatchObject({
        status: "completed",
        result: "ok",
      });
      expect(blocks.find((block) => block.id === "running")).toMatchObject({ status: "cancelled" });
      expect(blocks.find((block) => block.id === "approval-1")).toBeUndefined();
    });

    it.each([
      { label: "focused pending", background: false, approved: false },
      { label: "focused approved", background: false, approved: true },
      { label: "background pending", background: true, approved: false },
      { label: "background approved", background: true, approved: true },
    ])("settles tools and approvals when cancelling a $label run", async ({
      background,
      approved,
    }) => {
      const onMessagesForSession = vi.fn();
      const sessionId = background ? "session-b" : "session-a";
      const { result } = renderChatStream({ sessionId: "session-a", onMessagesForSession });
      await act(async () => {});
      await act(async () => {
        await result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId,
        });
      });
      const runId = latestCompleteStreamingRunId();

      await act(async () => {
        triggerEvent("llm-tool-call", { runId, id: "done", name: "read_file" });
        triggerEvent("llm-tool-result", { runId, id: "done", name: "read_file", result: "ok" });
        triggerEvent("llm-tool-call", { runId, id: "running", name: "run_shell_command" });
        triggerEvent("approval-requested", { ...BASE_APPROVAL_REQUEST, run_id: runId });
        if (approved) {
          triggerEvent("approval-resolved", {
            id: "approval-1",
            outcome: "approved",
            run_id: runId,
          });
        }
      });
      await act(async () => {
        await result.current.cancelStreamForSession(sessionId);
        triggerEvent("llm-cancelled", { runId });
        triggerEvent("approval-resolved", { id: "approval-1", outcome: "denied", run_id: runId });
      });

      const update = onMessagesForSession.mock.calls.find(([id]) => id === sessionId)![1] as (
        prev: Message[]
      ) => Message[];
      const blocks = update([])[0].blocks!;
      expect(blocks.find((block) => block.id === "done")).toMatchObject({
        status: "completed",
        result: "ok",
      });
      expect(blocks.find((block) => block.id === "running")).toMatchObject({ status: "cancelled" });
      const approval = blocks.find((block) => block.id === "approval-1");
      if (approved) expect(approval).toMatchObject({ status: "approved" });
      else expect(approval).toBeUndefined();
    });

    it.each(["cancel", "error"])("settles nested subagent steps on %s", async (ending) => {
      const onMessagesForSession = vi.fn();
      const { result } = renderChatStream({ sessionId: "s-1", onMessagesForSession });
      await act(async () => {});
      await act(async () => {
        await result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: "s-1",
        });
      });
      const runId = latestCompleteStreamingRunId();
      await act(async () => {
        triggerEvent("llm-tool-call", { runId, id: "parent", name: "delegate_exploration" });
        triggerEvent("llm-subagent-event", {
          runId,
          parentId: "parent",
          agent: "exploration",
          step: { type: "toolCall", id: "child", name: "read_file", arguments: {} },
        });
      });
      await act(async () => {
        if (ending === "cancel") {
          await result.current.cancelStream();
          triggerEvent("llm-cancelled", { runId });
        } else {
          triggerEvent("llm-error", { runId, code: "RUNTIME", message: "boom" });
        }
      });
      const update = onMessagesForSession.mock.calls.find(([id]) => id === "s-1")![1] as (
        prev: Message[]
      ) => Message[];
      const parent = update([])[0].blocks!.find((block) => block.id === "parent");
      expect(parent).toMatchObject({
        status: "cancelled",
        subagent: { steps: [{ id: "child", status: "cancelled" }] },
      });
    });

    it("cancelStream without an active run is a no-op", async () => {
      const onMessages = vi.fn();
      const { result } = renderChatStream({ onMessages, sessionId: "s-2" });
      await act(async () => {});

      await act(async () => {
        await result.current.cancelStream();
      });

      expect(onMessages).not.toHaveBeenCalled();
      expect(result.current.currentTurn).toBeNull();
    });

    it("does not finalize by itself; llm-cancelled finalizes the targeted run", async () => {
      const onMessages = vi.fn();
      const { result } = renderChatStream({ onMessages, sessionId: "s-thin" });
      await act(async () => {});
      await act(async () => {
        await result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: "s-thin",
        });
      });
      const runId = latestCompleteStreamingRunId();
      await act(async () => {
        triggerEvent("llm-token", { runId, token: "partial" });
        triggerEvent("llm-tool-call", { runId, id: "tool", name: "read_file" });
      });

      await act(async () => {
        await result.current.cancelStream();
      });

      expect(invoke).toHaveBeenCalledWith("cancel_streaming", {
        sessionId: "s-thin",
        runId,
      });
      expect(onMessages).not.toHaveBeenCalled();
      expect(result.current.currentTurn).not.toBeNull();

      await act(async () => {
        triggerEvent("llm-cancelled", { runId });
      });

      expect(result.current.currentTurn).toBeNull();
      expect(onMessages).toHaveBeenCalledTimes(1);
      const setter = onMessages.mock.calls[0][0] as (prev: Message[]) => Message[];
      expect(setter([])[0].content).toBe("partial");
    });

    it("finalizes a cancel by runId when focus changes while cancel_streaming is pending", async () => {
      const onMessagesForSession = vi.fn();
      const onLiveTurnForSession = vi.fn();
      let resolveCancel: (() => void) | undefined;
      vi.mocked(invoke).mockImplementation((cmd: string) => {
        if (cmd === "complete_streaming") return Promise.resolve("run-active");
        if (cmd === "cancel_streaming") {
          return new Promise<void>((resolve) => {
            resolveCancel = resolve;
          });
        }
        return Promise.resolve(undefined as unknown);
      });
      const { result, rerender } = renderHook(
        ({ sessionId }: { sessionId: string }) =>
          useChatStream({ sessionId, onMessagesForSession, onLiveTurnForSession }),
        { initialProps: { sessionId: "sess-a" } }
      );
      await act(async () => {});
      await act(async () => {
        await result.current.startStream({
          provider: "openai",
          prompt: "a",
          model: "gpt-4o",
          sessionId: "sess-a",
        });
        await result.current.startStream({
          provider: "openai",
          prompt: "b",
          model: "gpt-4o",
          sessionId: "sess-b",
        });
      });
      const [runA, runB] = streamedRunIds();
      await act(async () => {
        triggerEvent("llm-token", { runId: runA, token: "alpha" });
        triggerEvent("llm-tool-call", { runId: runA, id: "a-tool", name: "read_file" });
        triggerEvent("llm-token", { runId: runB, token: "beta" });
        triggerEvent("llm-tool-call", { runId: runB, id: "b-tool", name: "read_file" });
      });
      expect(turnText(result.current.currentTurn)).toBe("alpha");

      let cancelPromise: Promise<void> | undefined;
      act(() => {
        cancelPromise = result.current.cancelStreamForSession("sess-a");
      });
      await act(async () => {
        rerender({ sessionId: "sess-b" });
      });
      expect(turnText(result.current.currentTurn)).toBe("beta");

      await act(async () => {
        resolveCancel?.();
        await cancelPromise;
        triggerEvent("llm-cancelled", { runId: runA });
      });

      const routed = onMessagesForSession.mock.calls.find(([sid]) => sid === "sess-a");
      expect(routed).toBeDefined();
      const message = (routed![1] as (prev: Message[]) => Message[])([])[0];
      expect(message.content).toBe("alpha");
      expect(turnText(result.current.currentTurn)).toBe("beta");
    });

    it("finalizes a preempted background run from llm-cancelled exactly once", async () => {
      const onMessagesForSession = vi.fn();
      const onLiveTurnForSession = vi.fn();
      const onStatusForSession = vi.fn();
      const onErrorToast = vi.fn();
      const { result } = renderChatStream({
        sessionId: "session-a",
        onMessagesForSession,
        onLiveTurnForSession,
        onStatusForSession,
        onErrorToast,
      });
      await act(async () => {});
      const runId = await startBgRun(result);
      await act(async () => {
        triggerEvent("llm-token", { runId, token: "background partial" });
        triggerEvent("llm-tool-call", { runId, id: "bg-tool", name: "read_file" });
      });

      await act(async () => {
        triggerEvent("llm-cancelled", { runId });
        triggerEvent("llm-cancelled", { runId });
      });

      const routed = onMessagesForSession.mock.calls.filter(([sid]) => sid === "session-b");
      expect(routed).toHaveLength(1);
      const message = (routed[0][1] as (prev: Message[]) => Message[])([])[0];
      expect(message.content).toBe("background partial");
      expect(onStatusForSession).toHaveBeenCalledWith("session-b", "connected");
      expect(onErrorToast).not.toHaveBeenCalled();
      expect(lastLiveTurn(onLiveTurnForSession, "session-b")).toBeNull();

      await act(async () => {
        triggerEvent("llm-token", { runId, token: "late" });
      });
      expect(lastLiveTurn(onLiveTurnForSession, "session-b")).toBeNull();
    });

    it("allows exactly one terminal message across done, error, and cancel for one run", async () => {
      const onMessagesForSession = vi.fn();
      const { result } = renderChatStream({ sessionId: "s-1", onMessagesForSession });
      await act(async () => {});
      await act(async () => {
        await result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: "s-1",
        });
      });
      const doneRun = latestCompleteStreamingRunId();
      await act(async () => {
        triggerEvent("llm-token", { runId: doneRun, token: "done partial" });
        triggerEvent("llm-done", { runId: doneRun, response: "done" });
        triggerEvent("llm-error", { runId: doneRun, code: "RUNTIME", message: "late error" });
        triggerEvent("llm-done", { runId: doneRun, response: "late done" });
      });
      expect(onMessagesForSession).toHaveBeenCalledTimes(1);

      await act(async () => {
        await result.current.startStream({
          provider: "openai",
          prompt: "again",
          model: "gpt-4o",
          sessionId: "s-1",
        });
      });
      const cancelledRun = latestCompleteStreamingRunId();
      await act(async () => {
        triggerEvent("llm-token", { runId: cancelledRun, token: "cancel partial" });
        triggerEvent("llm-tool-call", { runId: cancelledRun, id: "tool", name: "read_file" });
        await result.current.cancelStream();
        triggerEvent("llm-cancelled", { runId: cancelledRun });
        triggerEvent("llm-done", { runId: cancelledRun, response: "late done" });
      });
      expect(onMessagesForSession).toHaveBeenCalledTimes(2);
      const messages = onMessagesForSession.mock.calls.map(
        ([, updater]) => (updater as (prev: Message[]) => Message[])([])[0]
      );
      expect(messages[0].content).toBe("done");
      expect(messages[1].content).toBe("cancel partial");
    });

    it("drops events for a run whose complete_streaming invoke rejected with a transport error", async () => {
      vi.mocked(invoke).mockImplementation((cmd: string) => {
        if (cmd === "complete_streaming") return Promise.reject(new Error("network down"));
        return Promise.resolve(undefined as unknown);
      });
      const { result } = renderChatStream({ sessionId: "s-transport" });
      await act(async () => {});

      await act(async () => {
        await expect(
          result.current.startStream({
            provider: "openai",
            prompt: "hi",
            model: "gpt-4o",
            sessionId: "s-transport",
          })
        ).rejects.toThrow("network down");
      });
      const runId = latestCompleteStreamingRunId();

      await act(async () => {
        triggerEvent("llm-token", { runId, token: "orphaned late token" });
      });

      expect(result.current.currentTurn).toBeNull();
    });

    it("lets a structured backend rejection remain owned until llm-error finalizes it", async () => {
      const backendError = { code: "PROVIDER_ERROR", message: "Completion failed: backend down" };
      const onMessages = vi.fn();
      vi.mocked(invoke).mockImplementation((cmd: string) => {
        if (cmd === "complete_streaming") return Promise.reject(backendError);
        return Promise.resolve(undefined as unknown);
      });
      const { result } = renderChatStream({ onMessages, sessionId: "s-backend-error" });
      await act(async () => {});

      await act(async () => {
        await expect(
          result.current.startStream({
            provider: "openai",
            prompt: "hi",
            model: "gpt-4o",
            sessionId: "s-backend-error",
          })
        ).rejects.toBe(backendError);
      });
      const runId = latestCompleteStreamingRunId();

      await act(async () => {
        triggerEvent("llm-error", { runId, ...backendError });
        triggerEvent("llm-error", { runId, ...backendError });
      });

      expect(onMessages).toHaveBeenCalledTimes(1);
      const setter = onMessages.mock.calls[0][0] as (prev: Message[]) => Message[];
      expect(setter([])[0].error).toBe(backendError.message);
      expect(result.current.currentTurn).toBeNull();
    });

    it("finalizes locally when the cancel invoke rejects before llm-cancelled can arrive", async () => {
      const onMessages = vi.fn();
      vi.mocked(invoke).mockImplementation((cmd: string) => {
        if (cmd === "complete_streaming") return Promise.resolve("run-active");
        if (cmd === "cancel_streaming") return Promise.reject(new Error("ipc down"));
        return Promise.resolve(undefined as unknown);
      });
      const { result } = renderChatStream({ onMessages, sessionId: "s-cancel-reject" });
      await act(async () => {});
      await act(async () => {
        await result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: "s-cancel-reject",
        });
      });
      const runId = latestCompleteStreamingRunId();
      await act(async () => {
        triggerEvent("llm-token", { runId, token: "partial" });
        triggerEvent("llm-tool-call", { runId, id: "tool", name: "read_file" });
      });

      await act(async () => {
        await result.current.cancelStream();
      });

      expect(onMessages).toHaveBeenCalledTimes(1);
      const setter = onMessages.mock.calls[0][0] as (prev: Message[]) => Message[];
      expect(setter([])[0].content).toBe("partial");
    });

    it("keeps a local fallback for a legacy live turn with no active run id", async () => {
      const onMessages = vi.fn();
      const { result } = renderChatStream({ onMessages, sessionId: "s-legacy" });
      await act(async () => {});
      await act(async () => {
        triggerEvent("llm-token", "legacy partial");
      });

      await act(async () => {
        await result.current.cancelStream();
      });

      expect(invoke).toHaveBeenCalledWith("cancel_streaming", { sessionId: "s-legacy" });
      expect(onMessages).toHaveBeenCalledTimes(1);
      const setter = onMessages.mock.calls[0][0] as (prev: Message[]) => Message[];
      expect(setter([])[0].content).toBe("legacy partial");
    });
  });

  describe("buffered text coalescing", () => {
    // A deterministic frame queue: scheduled callbacks are held until
    // `flushFrames()` runs them. Cancelled handles are skipped. This proves
    // coalescing without wall-clock timing.
    let scheduledFrames: Map<number, () => void> = new Map();
    let frameHandles = 0;
    let cancelledHandles: number[] = [];

    beforeEach(() => {
      scheduledFrames = new Map();
      frameHandles = 0;
      cancelledHandles = [];
      setFrameSchedulerForTest({
        schedule: (cb) => {
          const handle = ++frameHandles;
          scheduledFrames.set(handle, () => cb());
          return handle;
        },
        cancel: (handle) => {
          cancelledHandles.push(handle);
          scheduledFrames.delete(handle);
        },
      });
    });

    afterEach(() => {
      setFrameSchedulerForTest(null);
    });

    function flushFrames() {
      const pending = [...scheduledFrames.values()];
      scheduledFrames.clear();
      for (const cb of pending) cb();
    }

    it("multiple tokens in one frame produce a single flush with concatenated text in order", async () => {
      const { result } = renderChatStream();
      await act(async () => {});

      await act(async () => {
        triggerEvent<string>("llm-token", "Hello");
        triggerEvent<string>("llm-token", " ");
        triggerEvent<string>("llm-token", "world");
      });

      // Before the frame flushes, no text block is visible yet.
      expect(result.current.currentTurn).toBeNull();
      expect(scheduledFrames.size).toBe(1);

      await act(async () => {
        flushFrames();
      });

      const turn = result.current.currentTurn!;
      expect(turn.blocks).toHaveLength(1);
      expect(turn.blocks[0]).toMatchObject({ kind: "text", text: "Hello world" });
    });

    it("a tool call flushes buffered text before the tool block", async () => {
      const { result } = renderChatStream();
      await act(async () => {});

      await act(async () => {
        triggerEvent<string>("llm-token", "pre-tool");
        triggerEvent("llm-tool-call", { id: "t1", name: "shell", arguments: "ls" });
      });

      const turn = result.current.currentTurn!;
      expect(turn.blocks).toHaveLength(2);
      expect(turn.blocks[0]).toMatchObject({ kind: "text", text: "pre-tool" });
      expect(turn.blocks[1]).toMatchObject({ kind: "tool", id: "t1" });
      // The pending frame was cancelled by the synchronous flush.
      expect(cancelledHandles.length).toBeGreaterThanOrEqual(1);
    });

    it("llm-done flushes buffered text even when the frame has not run", async () => {
      const onMessages = vi.fn();
      const { result } = renderChatStream({ onMessages });
      await act(async () => {});

      await act(async () => {
        triggerEvent<string>("llm-token", "almost");
        triggerEvent<string>("llm-token", " done");
        triggerEvent<string>("llm-done", "final-answer");
      });

      // done flushed synchronously; no frame should remain pending.
      expect(scheduledFrames.size).toBe(0);
      expect(result.current.currentTurn).toBeNull();

      const setter = onMessages.mock.calls[0][0] as (prev: Message[]) => Message[];
      const message = setter([])[0];
      // Authoritative backend response wins, but buffered text was flushed
      // into the finalized blocks before the message was captured.
      expect(message.content).toBe("final-answer");
      expect(message.blocks?.some((b) => b.kind === "text")).toBe(true);
    });

    it("llm-error flushes buffered text before finalizing", async () => {
      const onMessages = vi.fn();
      const { result } = renderChatStream({ onMessages });
      await act(async () => {});

      await act(async () => {
        triggerEvent<string>("llm-token", "partial");
        triggerEvent<{ code: string; message: string }>("llm-error", {
          code: "RUNTIME",
          message: "boom",
        });
      });

      expect(scheduledFrames.size).toBe(0);
      expect(result.current.currentTurn).toBeNull();

      const setter = onMessages.mock.calls[0][0] as (prev: Message[]) => Message[];
      const message = setter([])[0];
      expect(message.error).toBe("boom");
      expect(message.blocks?.some((b) => b.kind === "text" && b.text === "partial")).toBe(true);
    });

    it("cancelStream flushes buffered text before finalizing as cancelled", async () => {
      const onMessages = vi.fn();
      const { result } = renderChatStream({ onMessages, sessionId: "s-coal" });
      await act(async () => {});

      await act(async () => {
        result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: "s-coal",
        });
      });
      const runId = latestCompleteStreamingRunId();

      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", { runId, token: "buffered" });
        await result.current.cancelStream();
        triggerEvent("llm-cancelled", { runId });
      });

      expect(scheduledFrames.size).toBe(0);
      const setter = onMessages.mock.calls[0][0] as (prev: Message[]) => Message[];
      const message = setter([])[0];
      expect(message.content).toBe("buffered");
    });

    it("a stale token never enters the pending buffer", async () => {
      const { result } = renderChatStream({ sessionId: "s-stale" });
      await act(async () => {});

      await act(async () => {
        result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: "s-stale",
        });
      });
      const runId = latestCompleteStreamingRunId();

      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId: "run-stale",
          token: "ignored",
        });
      });

      // No frame was scheduled because the stale token was rejected before
      // buffering.
      expect(scheduledFrames.size).toBe(0);
      expect(result.current.currentTurn).toBeNull();

      // An accepted token for the active run still works.
      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId,
          token: "accepted",
        });
        flushFrames();
      });
      expect(result.current.currentTurn!.blocks[0]).toMatchObject({
        kind: "text",
        text: "accepted",
      });
    });

    it("reset cancels pending work and a later run starts with an empty buffer", async () => {
      const { result } = renderChatStream({ sessionId: "s-next" });
      await act(async () => {});

      await act(async () => {
        triggerEvent<string>("llm-token", "first run");
      });
      expect(scheduledFrames.size).toBe(1);

      act(() => {
        result.current.resetStream();
      });

      // Reset cancelled the pending frame and cleared the buffer.
      expect(cancelledHandles.length).toBeGreaterThanOrEqual(1);
      expect(scheduledFrames.size).toBe(0);
      expect(result.current.currentTurn).toBeNull();

      // A later run starts clean.
      await act(async () => {
        result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: "s-next",
        });
      });
      const runId = latestCompleteStreamingRunId();
      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId,
          token: "second run",
        });
        flushFrames();
      });
      expect(result.current.currentTurn!.blocks[0]).toMatchObject({
        kind: "text",
        text: "second run",
      });
    });

    it("unmount cancels pending work and cannot leak text into a later mount", async () => {
      const { unmount } = renderChatStream();
      await act(async () => {});

      await act(async () => {
        triggerEvent<string>("llm-token", "about to unmount");
      });
      expect(scheduledFrames.size).toBe(1);

      act(() => {
        unmount();
      });

      expect(cancelledHandles.length).toBeGreaterThanOrEqual(1);
      expect(scheduledFrames.size).toBe(0);
    });

    it("preserves tool-result pairing after buffered text flushes", async () => {
      const { result } = renderChatStream();
      await act(async () => {});

      await act(async () => {
        triggerEvent<string>("llm-token", "text before tool");
        triggerEvent("llm-tool-call", { id: "pair-1", name: "read_file", arguments: {} });
      });
      await act(async () => {
        triggerEvent("llm-tool-result", {
          id: "pair-1",
          name: "read_file",
          result: "contents",
        });
      });

      const turn = result.current.currentTurn!;
      expect(turn.blocks).toHaveLength(2);
      expect(turn.blocks[0]).toMatchObject({ kind: "text", text: "text before tool" });
      const toolBlock = turn.blocks[1];
      expect(toolBlock).toMatchObject({
        kind: "tool",
        id: "pair-1",
        status: "completed",
        result: "contents",
      });
    });
  });

  describe("per-session stream routing", () => {
    it("local-only run streams tokens into the focused currentTurn", async () => {
      const { result } = renderChatStream({ sessionId: "s-1" });
      await act(async () => {});

      // A local-only session has no backend session id; runSessionId carries
      // the frontend Session.id so the run still routes to the focused view.
      await act(async () => {
        result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: null,
          runSessionId: "s-1",
        });
      });
      const runId = latestCompleteStreamingRunId();

      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId,
          token: "local tokens",
        });
      });

      expect(result.current.currentTurn).not.toBeNull();
      expect(result.current.currentTurn!.blocks[0]).toMatchObject({
        kind: "text",
        text: "local tokens",
      });
    });

    it("local-only run completion lands on its own transcript while another session is focused", async () => {
      const onMessagesForSession = vi.fn();
      const onLiveTurnForSession = vi.fn();
      const { result } = renderChatStream({
        sessionId: "s-2",
        onMessagesForSession,
        onLiveTurnForSession,
      });
      await act(async () => {});

      await act(async () => {
        result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: null,
          runSessionId: "s-1",
        });
      });
      const runId = latestCompleteStreamingRunId();

      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId,
          token: "bg text",
        });
      });
      // s-1 is not focused; its tokens stash instead of rendering.
      expect(result.current.currentTurn).toBeNull();

      await act(async () => {
        triggerEvent("llm-done", { runId, response: "bg reply" });
      });

      // The completion is attributed to the run's own session — never the
      // focused session or a null-session fallback.
      expect(onMessagesForSession).toHaveBeenCalledWith("s-1", expect.any(Function));
      expect(onMessagesForSession).not.toHaveBeenCalledWith("s-2", expect.any(Function));
      expect(onMessagesForSession).not.toHaveBeenCalledWith(null, expect.any(Function));
    });

    it("token arriving between focus change and stash effect lands on the new session", async () => {
      const onLiveTurnForSession = vi.fn();
      const { result, rerender } = renderHook(
        ({ sessionId }: { sessionId: string | null }) =>
          useChatStream({ sessionId, onLiveTurnForSession }),
        { initialProps: { sessionId: "sess-a" as string | null } }
      );
      await act(async () => {});

      await act(async () => {
        result.current.startStream({
          provider: "openai",
          prompt: "a",
          model: "gpt-4o",
          sessionId: "sess-a",
        });
        result.current.startStream({
          provider: "openai",
          prompt: "b",
          model: "gpt-4o",
          sessionId: "sess-b",
        });
      });
      const [runA, runB] = streamedRunIds();

      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId: runA,
          token: "a-text",
        });
      });
      expect(turnText(result.current.currentTurn)).toBe("a-text");

      // Switch focus A -> B and emit B's token inside the same commit, before
      // the stash effect runs. The token is keyed to B's session from the
      // start, so it can never be spliced into A's stash.
      await act(async () => {
        rerender({ sessionId: "sess-b" });
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId: runB,
          token: "b-token",
        });
      });

      // B's buffered text surfaced on the restored visible turn; A's stash
      // holds only A's text.
      expect(turnText(result.current.currentTurn)).toBe("b-token");
      expect(turnText(lastLiveTurn(onLiveTurnForSession, "sess-a"))).toBe("a-text");
    });

    it("switching tasks never commits a frame showing the previous task's live turn", async () => {
      const onLiveTurnForSession = vi.fn();
      // Committed-frame recorder: layout effects run at commit, before
      // passive effects, so this captures exactly what each commit could
      // paint — including a stale frame the passive stash effect would only
      // fix afterwards.
      const committedFrames: Array<{ sessionId: string | null; turn: CurrentTurn | null }> = [];
      const { result, rerender } = renderHook(
        ({ sessionId }: { sessionId: string | null }) => {
          const stream = useChatStream({ sessionId, onLiveTurnForSession });
          useLayoutEffect(() => {
            committedFrames.push({ sessionId, turn: stream.currentTurn });
          });
          return stream;
        },
        { initialProps: { sessionId: "sess-a" as string | null } }
      );
      await act(async () => {});

      await act(async () => {
        result.current.startStream({
          provider: "openai",
          prompt: "a",
          model: "gpt-4o",
          sessionId: "sess-a",
        });
      });
      const runA = latestCompleteStreamingRunId();
      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId: runA,
          token: "a-text",
        });
        triggerEvent("llm-tool-call", {
          runId: runA,
          id: "a-tool",
          name: "read_file",
          arguments: {},
        });
      });
      expect(turnText(result.current.currentTurn)).toBe("a-text");
      expect(
        result.current.currentTurn?.blocks.some((b) => b.kind === "tool" && b.id === "a-tool")
      ).toBe(true);

      committedFrames.length = 0;
      await act(async () => {
        rerender({ sessionId: "sess-b" });
      });

      // Regression: a committed frame paired sess-b with sess-a's live turn
      // (its latest text and tool activity — "the last couple of actions").
      // Every committed sess-b frame must already show sess-b's live view.
      const sessBFrames = committedFrames.filter((frame) => frame.sessionId === "sess-b");
      expect(sessBFrames.length).toBeGreaterThan(0);
      for (const frame of sessBFrames) {
        expect(frame.turn).toBeNull();
      }
      expect(result.current.currentTurn).toBeNull();
      // The outgoing task's turn is stashed losslessly for the task rail.
      expect(turnText(lastLiveTurn(onLiveTurnForSession, "sess-a"))).toBe("a-text");
    });

    it("opening a new task never commits a frame showing the previous task's live turn", async () => {
      const committedFrames: Array<{ sessionId: string | null; turn: CurrentTurn | null }> = [];
      const { result, rerender } = renderHook(
        ({ sessionId }: { sessionId: string | null }) => {
          const stream = useChatStream({ sessionId });
          useLayoutEffect(() => {
            committedFrames.push({ sessionId, turn: stream.currentTurn });
          });
          return stream;
        },
        { initialProps: { sessionId: "sess-a" as string | null } }
      );
      await act(async () => {});

      await act(async () => {
        result.current.startStream({
          provider: "openai",
          prompt: "a",
          model: "gpt-4o",
          sessionId: "sess-a",
        });
      });
      const runA = latestCompleteStreamingRunId();
      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId: runA,
          token: "a-text",
        });
        triggerEvent("llm-tool-call", {
          runId: runA,
          id: "a-tool",
          name: "read_file",
          arguments: {},
        });
      });
      expect(turnText(result.current.currentTurn)).toBe("a-text");

      committedFrames.length = 0;
      // handleNewSession switches focus to the draft (null) while the run
      // keeps going in the background.
      await act(async () => {
        rerender({ sessionId: null });
      });

      const draftFrames = committedFrames.filter((frame) => frame.sessionId === null);
      expect(draftFrames.length).toBeGreaterThan(0);
      for (const frame of draftFrames) {
        expect(frame.turn).toBeNull();
      }
      expect(result.current.currentTurn).toBeNull();
    });

    it("two concurrent runs while no session is focused keep separate buffers", async () => {
      const onLiveTurnForSession = vi.fn();
      const { result, rerender } = renderHook(
        ({ sessionId }: { sessionId: string | null }) =>
          useChatStream({ sessionId, onLiveTurnForSession }),
        { initialProps: { sessionId: null as string | null } }
      );
      await act(async () => {});

      await act(async () => {
        result.current.startStream({
          provider: "openai",
          prompt: "a",
          model: "gpt-4o",
          sessionId: "sa",
        });
        result.current.startStream({
          provider: "openai",
          prompt: "b",
          model: "gpt-4o",
          sessionId: "sb",
        });
      });
      const [runA, runB] = streamedRunIds();

      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId: runA,
          token: "a1",
        });
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId: runB,
          token: "b1",
        });
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId: runA,
          token: "-a2",
        });
      });

      // No session focused: each run accumulates under its own session's
      // stash — they do not interleave into one shared foreground buffer.
      expect(result.current.currentTurn).toBeNull();
      expect(turnText(lastLiveTurn(onLiveTurnForSession, "sa"))).toBe("a1-a2");
      expect(turnText(lastLiveTurn(onLiveTurnForSession, "sb"))).toBe("b1");

      // When focus lands on sa, its stash restores; sb stays stashed.
      await act(async () => {
        rerender({ sessionId: "sa" });
      });

      expect(turnText(result.current.currentTurn)).toBe("a1-a2");
      expect(turnText(lastLiveTurn(onLiveTurnForSession, "sb"))).toBe("b1");
    });

    it("runId-less llm-done attributes to the single active run's session even when another is focused", async () => {
      const onMessagesForSession = vi.fn();
      const { result } = renderChatStream({
        sessionId: "s-2",
        onMessagesForSession,
      });
      await act(async () => {});

      await act(async () => {
        result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId: "s-1",
        });
      });
      const runId = latestCompleteStreamingRunId();

      await act(async () => {
        triggerEvent<{ runId: string; token: string }>("llm-token", {
          runId,
          token: "partial ",
        });
      });

      // A completion carrying no runId resolves to the sole in-flight session
      // instead of wiping the focused session's transcript.
      await act(async () => {
        triggerEvent("llm-done", { response: "single run reply" });
      });

      expect(onMessagesForSession).toHaveBeenCalledWith("s-1", expect.any(Function));
      expect(onMessagesForSession).not.toHaveBeenCalledWith("s-2", expect.any(Function));
      expect(onMessagesForSession).not.toHaveBeenCalledWith(null, expect.any(Function));
      // The finalized message includes the run's stashed turn blocks.
      const updater = onMessagesForSession.mock.calls.find(([sid]) => sid === "s-1")![1] as (
        prev: Message[]
      ) => Message[];
      const message = updater([])[0];
      expect(message.content).toBe("single run reply");
      expect(turnText(message)).toBe("partial ");
    });
  });
  describe("sub-agent activity", () => {
    let frames: Array<() => void> = [];

    beforeEach(() => {
      frames = [];
      setFrameSchedulerForTest({
        schedule: (cb) => {
          frames.push(() => cb());
          return frames.length;
        },
        cancel: () => {},
      });
    });

    afterEach(() => {
      setFrameSchedulerForTest(null);
    });

    function flushFrames() {
      const pending = frames;
      frames = [];
      for (const cb of pending) cb();
    }

    function toolBlock(turn: CurrentTurn | null | undefined, id: string) {
      const block = turn?.blocks.find((b) => b.kind === "tool" && b.id === id);
      if (block?.kind !== "tool") throw new Error(`no tool block ${id}`);
      return block;
    }

    async function startFocusedRun(
      result: { current: ReturnType<typeof useChatStream> },
      sessionId: string
    ) {
      await act(async () => {
        await result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId,
        } as never);
      });
      return latestCompleteStreamingRunId();
    }

    it("nests sub-agent steps and streamed report text under the parent tool", async () => {
      const { result } = renderChatStream({ sessionId: "s-1" });
      await act(async () => {});
      const runId = await startFocusedRun(result, "s-1");

      await act(async () => {
        triggerEvent("llm-tool-call", {
          runId,
          id: "explore-1",
          name: "delegate_exploration",
          arguments: { task: "Find callers" },
        });
        flushFrames();
        triggerEvent("llm-subagent-event", {
          runId,
          parentId: "explore-1",
          agent: "exploration",
          step: { type: "toolCall", id: "c1", name: "read_file", arguments: { path: "a.rs" } },
        });
        triggerEvent("llm-subagent-event", {
          runId,
          parentId: "explore-1",
          agent: "exploration",
          step: { type: "text", text: "Found " },
        });
        triggerEvent("llm-subagent-event", {
          runId,
          parentId: "explore-1",
          agent: "exploration",
          step: { type: "text", text: "two" },
        });
        flushFrames();
      });

      let parent = toolBlock(result.current.currentTurn, "explore-1");
      expect(parent.subagent?.steps).toEqual([
        { id: "c1", name: "read_file", arguments: { path: "a.rs" }, status: "calling" },
      ]);
      expect(parent.subagent?.text).toBe("Found two");

      // Buffered text lands before a later step, with no frame in between.
      await act(async () => {
        triggerEvent("llm-subagent-event", {
          runId,
          parentId: "explore-1",
          agent: "exploration",
          step: { type: "text", text: " callers" },
        });
        triggerEvent("llm-subagent-event", {
          runId,
          parentId: "explore-1",
          agent: "exploration",
          step: { type: "textReset", text: "Reset" },
        });
      });
      parent = toolBlock(result.current.currentTurn, "explore-1");
      expect(parent.subagent?.text).toBe("Reset");
    });

    it("drops steps for an unknown parent or another run", async () => {
      const { result } = renderChatStream({ sessionId: "s-1" });
      await act(async () => {});
      const runId = await startFocusedRun(result, "s-1");
      await act(async () => {
        triggerEvent("llm-tool-call", { runId, id: "p", name: "run_review", arguments: {} });
        flushFrames();
        triggerEvent("llm-subagent-event", {
          runId,
          parentId: "missing",
          agent: "review",
          step: { type: "phase", label: "Reviewing" },
        });
        triggerEvent("llm-subagent-event", {
          runId: "run-unknown",
          parentId: "p",
          agent: "review",
          step: { type: "phase", label: "Reviewing" },
        });
        flushFrames();
      });
      expect(toolBlock(result.current.currentTurn, "p").subagent).toBeUndefined();
      expect(result.current.currentTurn?.blocks).toHaveLength(1);
    });

    it("streams sub-agent steps into a background session's live turn", async () => {
      const onLiveTurnForSession = vi.fn();
      const { result } = renderChatStream({ sessionId: "session-a", onLiveTurnForSession });
      await act(async () => {});
      const runId = await startBgRun(result as never);
      await act(async () => {
        triggerEvent("llm-tool-call", {
          runId,
          id: "bg-review",
          name: "run_review",
          arguments: {},
        });
        flushFrames();
        triggerEvent("llm-subagent-event", {
          runId,
          parentId: "bg-review",
          agent: "review",
          step: { type: "phase", label: "Reviewing the diff" },
        });
        flushFrames();
      });
      const live = lastLiveTurn(onLiveTurnForSession, "session-b");
      expect(toolBlock(live, "bg-review").subagent?.phase).toBe("Reviewing the diff");
      expect(result.current.currentTurn).toBeNull();
    });

    it("attaches verification steps and the verdict to the finished reply", async () => {
      let messages: Message[] = [];
      const onMessages = vi.fn((update: React.SetStateAction<Message[]>) => {
        messages = typeof update === "function" ? update(messages) : update;
      });
      const { result } = renderChatStream({ sessionId: "s-1", onMessages });
      await act(async () => {});
      const runId = await startFocusedRun(result, "s-1");

      await act(async () => {
        triggerEvent("llm-done", { runId, response: "Done" });
      });
      expect(messages).toHaveLength(1);

      await act(async () => {
        triggerEvent("llm-subagent-event", {
          runId,
          parentId: null,
          agent: "verification",
          step: { type: "toolCall", id: "v1", name: "read_file", arguments: { path: "a.rs" } },
        });
      });
      expect(messages[0].verification).toMatchObject({
        status: "running",
        activity: { steps: [{ id: "v1", status: "calling" }] },
      });

      await act(async () => {
        triggerEvent("llm-verification", {
          runId,
          status: "pass",
          summary: "Looks right",
          concerns: [],
        });
      });
      expect(messages[0].verification).toMatchObject({
        status: "pass",
        summary: "Looks right",
        activity: { steps: [{ id: "v1", status: "completed" }] },
      });

      // The run is forgotten after its verdict, so stray steps are ignored.
      const settled = messages;
      await act(async () => {
        triggerEvent("llm-subagent-event", {
          runId,
          parentId: null,
          agent: "verification",
          step: { type: "phase", label: "late" },
        });
      });
      expect(messages).toBe(settled);
    });
  });

  describe("Channel stream dispatch", () => {
    let scheduledFrames: Map<number, () => void>;
    let frameHandles: number;

    beforeEach(() => {
      scheduledFrames = new Map();
      frameHandles = 0;
      setFrameSchedulerForTest({
        schedule: (cb) => {
          const h = ++frameHandles;
          scheduledFrames.set(h, () => cb());
          return h;
        },
        cancel: (h) => {
          scheduledFrames.delete(h);
        },
      });
      vi.mocked(emit).mockReset();
      vi.mocked(emit).mockResolvedValue(undefined);
    });

    afterEach(() => {
      setFrameSchedulerForTest(null);
    });

    function flushFrames() {
      const pending = [...scheduledFrames.values()];
      scheduledFrames.clear();
      for (const cb of pending) cb();
    }

    async function startChannelRun(
      result: { current: { startStream: (o: never) => Promise<unknown> } },
      sessionId: string
    ) {
      await act(async () => {
        await result.current.startStream({
          provider: "openai",
          prompt: "hi",
          model: "gpt-4o",
          sessionId,
        } as never);
      });
      const runId = latestCompleteStreamingRunId();
      const call = [...vi.mocked(invoke).mock.calls]
        .reverse()
        .find(([cmd]) => cmd === "complete_streaming");
      const onEvent = (
        call?.[1] as {
          onEvent?: { onmessage: (m: { name: string; payload: unknown }) => void };
        }
      )?.onEvent;
      if (!onEvent || typeof onEvent.onmessage !== "function") {
        throw new Error("complete_streaming was not given a Channel with onmessage");
      }
      return {
        runId,
        deliver(name: string, payload: unknown) {
          onEvent.onmessage({ name, payload });
        },
      };
    }

    it("delivers Channel tokens, tool calls/results, and done in order without global emit", async () => {
      let messages: Message[] = [];
      const onMessages = vi.fn((update: React.SetStateAction<Message[]>) => {
        messages = typeof update === "function" ? update(messages) : update;
      });
      const { result } = renderChatStream({ sessionId: "s-1", onMessages });
      await act(async () => {});
      const { runId, deliver } = await startChannelRun(result, "s-1");

      await act(async () => {
        deliver("llm-token", { runId, token: "Before tool " });
        deliver("llm-tool-call", {
          runId,
          id: "call-1",
          name: "read_file",
          arguments: { path: "a.ts" },
        });
        deliver("llm-tool-result", {
          runId,
          id: "call-1",
          name: "read_file",
          result: "file body",
        });
        deliver("llm-token", { runId, token: "after tool" });
        flushFrames();
        deliver("llm-done", { runId, response: "Before tool after tool" });
      });

      expect(messages).toHaveLength(1);
      expect(messages[0].content).toBe("Before tool after tool");
      expect((messages[0].blocks ?? []).map((b) => b.kind)).toEqual(["text", "tool", "text"]);
      const toolBlock = (messages[0].blocks ?? []).find((b) => b.kind === "tool");
      expect(toolBlock).toMatchObject({ id: "call-1", status: "completed", result: "file body" });
      expect(vi.mocked(emit)).not.toHaveBeenCalled();

      await act(async () => {
        deliver("llm-token", { runId, token: "LATE" });
        flushFrames();
      });
      expect(messages).toHaveLength(1);
      expect(messages[0].content).toBe("Before tool after tool");
    });

    it("applies verification steps and verdict that arrived before Channel done", async () => {
      let messages: Message[] = [];
      const onMessages = vi.fn((update: React.SetStateAction<Message[]>) => {
        messages = typeof update === "function" ? update(messages) : update;
      });
      const { result } = renderChatStream({ sessionId: "s-1", onMessages });
      await act(async () => {});
      const { runId, deliver } = await startChannelRun(result, "s-1");

      await act(async () => {
        triggerEvent("llm-subagent-event", {
          runId,
          parentId: null,
          agent: "verification",
          step: { type: "toolCall", id: "v1", name: "read_file", arguments: { path: "a.rs" } },
        });
        triggerEvent("llm-subagent-event", {
          runId,
          parentId: null,
          agent: "verification",
          step: { type: "toolResult", id: "v1", name: "read_file", result: "ok" },
        });
        triggerEvent("llm-verification", {
          runId,
          status: "pass",
          summary: "Checked",
          concerns: [],
        });
      });
      expect(messages).toHaveLength(0);

      await act(async () => {
        deliver("llm-done", { runId, response: "Answer" });
      });
      expect(messages).toHaveLength(1);
      expect(messages[0].verification).toMatchObject({
        status: "pass",
        summary: "Checked",
        activity: { steps: [{ id: "v1", status: "completed" }] },
      });
      expect(messages[0].verification?.activity.steps.length).toBe(1);
    });

    it("finalizes Channel llm-error directly and never rejects through global emit", async () => {
      let messages: Message[] = [];
      const onMessages = vi.fn((update: React.SetStateAction<Message[]>) => {
        messages = typeof update === "function" ? update(messages) : update;
      });
      const onErrorToast = vi.fn();
      vi.mocked(emit).mockRejectedValue(new Error("event bus unavailable"));
      const { result } = renderChatStream({ sessionId: "s-1", onMessages, onErrorToast });
      await act(async () => {});
      const { runId, deliver } = await startChannelRun(result, "s-1");

      await act(async () => {
        deliver("llm-error", { runId, code: "RUNTIME", message: "Provider failed" });
        await new Promise((r) => setTimeout(r, 0));
      });

      expect(onErrorToast).toHaveBeenCalledTimes(1);
      expect(onErrorToast.mock.calls[0][0]).toBe("Provider failed");
      expect(messages).toHaveLength(1);
      expect(messages[0].error).toBe("Provider failed");
      expect(vi.mocked(emit)).not.toHaveBeenCalled();
    });

    it("makes late Channel messages a no-op after unmount", async () => {
      const onMessages = vi.fn();
      const { result, unmount } = renderChatStream({ sessionId: "s-1", onMessages });
      await act(async () => {});
      const { runId, deliver } = await startChannelRun(result, "s-1");

      act(() => {
        unmount();
      });
      const callsBefore = onMessages.mock.calls.length;
      act(() => {
        deliver("llm-token", { runId, token: "late" });
        deliver("llm-done", { runId, response: "late done" });
      });
      expect(onMessages.mock.calls.length).toBe(callsBefore);
    });
  });
});
