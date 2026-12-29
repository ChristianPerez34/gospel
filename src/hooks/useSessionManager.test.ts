import { invoke } from "@tauri-apps/api/core";
import { act, renderHook } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { deferred } from "../test/deferred";
import { captureEvents } from "../test/events";
import type { Message, ModelOption, Session } from "../types";
import { setFrameSchedulerForTest } from "./useChatStream";
import { getWorkspaceLastModel, saveWorkspaceLastModel } from "./useModelAvailability";
import { type UseSessionManagerParams, useSessionManager } from "./useSessionManager";
import { useWorkspaces, WorkspacesProvider } from "./useWorkspaces";

const SAMPLE_MODELS: ModelOption[] = [
  { id: "openai::gpt-4o", name: "gpt-4o", provider: "openai", model: "gpt-4o", configured: true },
  {
    id: "anthropic::claude-3-5-sonnet",
    name: "claude-3-5-sonnet",
    provider: "anthropic",
    model: "claude-3-5-sonnet",
    configured: true,
  },
];

let triggerEvent: ReturnType<typeof captureEvents>["triggerEvent"];

function makeSession(overrides: Partial<Session> = {}): Session {
  return {
    id: "s-existing",
    title: "Existing session",
    provider: "openai",
    model: "gpt-4o",
    timestamp: new Date("2024-01-01T00:00:00Z"),
    messages: [
      {
        id: "m-existing-1",
        role: "user",
        content: "old prompt",
        timestamp: new Date("2024-01-01T00:00:00Z"),
      },
    ],
    status: "idle",
    ...overrides,
  };
}

type RenderSessionManagerOptions = Partial<
  Omit<UseSessionManagerParams, "sessions" | "onSessionsChange">
> & {
  initialSessions?: Session[];
};

function renderSessionManager(options: RenderSessionManagerOptions = {}) {
  const {
    initialSessions = [],
    models = SAMPLE_MODELS,
    selectedModel = { provider: "openai", model: "gpt-4o" },
    ...rest
  } = options;

  return renderHook(() => {
    const [sessions, setSessions] = useState<Session[]>(initialSessions);
    return useSessionManager({
      models,
      selectedModel,
      sessions,
      onSessionsChange: setSessions,
      ...rest,
    });
  });
}

// Exercise the actual ordering boundary, including requests from outside session selection.
function renderWorkspaceManager(setActive: (id: string) => Promise<boolean>, onError = vi.fn()) {
  let active = "ws-active";
  const list = ["ws-active", "ws-other", "ws-third", "picker"].map((id) => ({ id }));
  vi.mocked(invoke).mockImplementation(async (cmd, args) => {
    if (cmd === "list_workspaces") return list;
    if (cmd === "get_active_workspace") return { id: active };
    if (cmd === "set_active_workspace") {
      const { id } = args as { id: string };
      if (await setActive(id)) active = id;
    }
    if (cmd === "get_session") {
      const id = (args as { sessionId: string }).sessionId;
      if (id === "second" && active !== "ws-third") throw new Error("Wrong workspace");
      return {
        id,
        display_transcript: JSON.stringify([{ role: "user", content: id }]),
        transcript_start: 0,
        transcript_total: 1,
      };
    }
  });
  return renderHook(
    () => {
      const workspace = useWorkspaces();
      const [sessions, onSessionsChange] = useState<Session[]>([]);
      const manager = useSessionManager({
        sessions,
        onSessionsChange,
        models: SAMPLE_MODELS,
        selectedModel: { provider: "openai", model: "gpt-4o" },
        activeWorkspaceId: workspace.activeWorkspace?.id,
        workspaceChanging: workspace.loading,
        onSwitchWorkspace: workspace.switchWorkspace,
        onError,
      });
      return { ...manager, workspace };
    },
    { wrapper: WorkspacesProvider }
  );
}

describe("useSessionManager", () => {
  beforeEach(() => {
    ({ triggerEvent } = captureEvents());
    vi.mocked(invoke).mockImplementation(async (cmd: string) => {
      if (cmd === "list_sessions") return [];
      if (cmd === "complete_streaming") return "run-active";
      return undefined;
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  describe("message actions", () => {
    function conversation() {
      const user: Message = {
        id: "prompt",
        role: "user",
        content: "Try this",
        timestamp: new Date(),
      };
      const answer: Message = {
        id: "answer",
        role: "agent",
        content: "Original",
        timestamp: new Date(),
      };
      return makeSession({ backendCreated: true, workspaceId: "ws-1", messages: [user, answer] });
    }

    function mockAction() {
      vi.mocked(invoke).mockImplementation(async (cmd, args) => {
        if (cmd === "run_session_message_action")
          return {
            id: (args as { request: { fork: boolean } }).request.fork ? "forked" : "s-existing",
            title: "Existing session (fork)",
            provider: "openai",
            model: "gpt-4o",
            workspace_id: "ws-1",
            display_transcript: "[]",
          };
        if (cmd === "complete_streaming") return "run-retry";
        return undefined;
      });
    }

    it("sends absolute transcript coordinates for a latest retry in a paginated history", async () => {
      const entries = Array.from({ length: 21 }, (_, turn) => [
        { role: "user", content: `prompt ${turn}` },
        { role: "assistant", content: `answer ${turn}`, blocks: [] },
      ]).flat();
      const page = {
        id: "s-paged",
        display_transcript: JSON.stringify(entries.slice(2)),
        transcript_start: 2,
        transcript_total: 42,
        user_turn_total: 21,
      };
      vi.mocked(invoke).mockImplementation(async (cmd) => {
        if (cmd === "get_session") return page;
        if (cmd === "run_session_message_action")
          return {
            id: "s-paged",
            title: "Paged",
            provider: "openai",
            model: "gpt-4o",
            workspace_id: "ws-1",
            display_transcript: page.display_transcript,
          };
        if (cmd === "complete_streaming") return "run-retry";
        return undefined;
      });
      const source = makeSession({
        id: "s-paged",
        messages: [],
        backendCreated: true,
        workspaceId: "ws-1",
      });
      const { result } = renderSessionManager({
        initialSessions: [source],
        activeWorkspaceId: "ws-1",
      });
      await act(async () => result.current.handleSessionSelect(source));
      expect(result.current.messages).toHaveLength(40);

      const latest = result.current.messages[result.current.messages.length - 1];
      await act(async () => result.current.retryMessage(latest.id));

      expect(invoke).toHaveBeenCalledWith("run_session_message_action", {
        request: {
          sessionId: source.id,
          promptTranscriptIndex: 40,
          fork: false,
          responseText: "answer 20",
          expectedUserTurns: 21,
          retryPrompt: "prompt 20",
        },
      });
    });

    it("keeps absolute transcript coordinates after earlier history prepends", async () => {
      const entries = Array.from({ length: 21 }, (_, turn) => [
        { role: "user", content: `prompt ${turn}` },
        { role: "assistant", content: `answer ${turn}`, blocks: [] },
      ]).flat();
      vi.mocked(invoke).mockImplementation(async (cmd, args) => {
        if (cmd === "get_session") {
          const before = (args as { before?: number } | undefined)?.before;
          const end = before ?? 42;
          const start = before === undefined ? 2 : 0;
          return {
            id: "s-paged",
            display_transcript: JSON.stringify(entries.slice(start, end)),
            transcript_start: start,
            transcript_total: 42,
            user_turn_total: 21,
          };
        }
        if (cmd === "run_session_message_action")
          return {
            id: "s-paged",
            title: "Paged",
            provider: "openai",
            model: "gpt-4o",
            workspace_id: "ws-1",
            display_transcript: JSON.stringify(entries),
          };
        if (cmd === "complete_streaming") return "run-retry";
        return undefined;
      });
      const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
      const source = makeSession({
        id: "s-paged",
        messages: [],
        backendCreated: true,
        workspaceId: "ws-1",
      });
      const { result } = renderSessionManager({
        initialSessions: [source],
        activeWorkspaceId: "ws-1",
      });
      await act(async () => result.current.handleSessionSelect(source));
      await act(async () => result.current.loadEarlierMessages());
      expect(result.current.messages).toHaveLength(42);

      await act(async () => result.current.retryMessage(result.current.messages[1].id));

      expect(invoke).toHaveBeenCalledWith("run_session_message_action", {
        request: {
          sessionId: source.id,
          promptTranscriptIndex: 0,
          fork: false,
          responseText: "answer 0",
          expectedUserTurns: 21,
          retryPrompt: "prompt 0",
        },
      });
      confirm.mockRestore();
    });

    it("resolves a live row past tool-expanded transcript entries by user ordinal", async () => {
      const entries = [
        { role: "user", content: "first" },
        { role: "assistant", content: "working", blocks: [] },
        { role: "assistant", content: "first answer", blocks: [] },
        { role: "user", content: "second" },
        { role: "assistant", content: "second answer", blocks: [] },
      ];
      vi.mocked(invoke).mockImplementation(async (cmd) => {
        if (cmd === "get_session")
          return {
            id: "s-live",
            display_transcript: JSON.stringify(entries),
            transcript_start: 0,
            transcript_total: entries.length,
            user_turn_total: 2,
          };
        if (cmd === "run_session_message_action")
          return {
            id: "s-live",
            title: "Live",
            provider: "openai",
            model: "gpt-4o",
            workspace_id: "ws-1",
            display_transcript: JSON.stringify(entries.slice(0, 4)),
          };
        if (cmd === "complete_streaming") return "run-retry";
        return undefined;
      });
      const source = makeSession({
        id: "s-live",
        backendCreated: true,
        workspaceId: "ws-1",
        messages: [
          { id: "u1", role: "user", content: "first", timestamp: new Date() },
          {
            id: "a1",
            role: "agent",
            content: "first answer",
            timestamp: new Date(),
            blocks: [
              { kind: "text", id: "t0", text: "working" },
              { kind: "text", id: "t1", text: "first answer" },
            ],
          },
          { id: "u2", role: "user", content: "second", timestamp: new Date() },
          { id: "a2", role: "agent", content: "second answer", timestamp: new Date() },
        ],
      });
      const { result } = renderSessionManager({
        initialSessions: [source],
        activeWorkspaceId: "ws-1",
      });
      await act(async () => result.current.handleSessionSelect(source));

      await act(async () => result.current.retryMessage("a2"));

      expect(invoke).toHaveBeenCalledWith("run_session_message_action", {
        request: {
          sessionId: source.id,
          promptTranscriptIndex: 3,
          fork: false,
          responseText: "second answer",
          expectedUserTurns: 2,
          retryPrompt: "second",
        },
      });
    });

    it("retries a reloaded legacy failure row by transcript coordinate", async () => {
      const entries = [
        { role: "user", content: "first" },
        { role: "assistant", content: "answer", blocks: [] },
        { role: "user", content: "legacy failure" },
        { role: "assistant", content: "Error: down", blocks: [], error: true },
      ];
      vi.mocked(invoke).mockImplementation(async (cmd) => {
        if (cmd === "get_session")
          return {
            id: "s-legacy",
            display_transcript: JSON.stringify(entries),
            transcript_start: 0,
            transcript_total: entries.length,
            user_turn_total: 2,
          };
        if (cmd === "run_session_message_action")
          return {
            id: "s-legacy",
            title: "Legacy",
            provider: "openai",
            model: "gpt-4o",
            workspace_id: "ws-1",
            display_transcript: JSON.stringify(entries),
          };
        if (cmd === "complete_streaming") return "run-retry";
        return undefined;
      });
      const source = makeSession({
        id: "s-legacy",
        messages: [],
        backendCreated: true,
        workspaceId: "ws-1",
      });
      const { result } = renderSessionManager({
        initialSessions: [source],
        activeWorkspaceId: "ws-1",
      });
      await act(async () => result.current.handleSessionSelect(source));

      const failure = result.current.messages[result.current.messages.length - 1];
      expect(failure.error).toBe("Error: down");
      expect(failure.controlledStop).toBeUndefined();
      expect(failure.promptInModelHistory).toBe(false);
      await act(async () => result.current.retryMessage(failure.id));

      expect(invoke).toHaveBeenCalledWith("run_session_message_action", {
        request: {
          sessionId: source.id,
          promptTranscriptIndex: 2,
          fork: false,
          responseText: "Error: down",
          expectedUserTurns: 2,
          retryPrompt: "legacy failure",
        },
      });
    });

    it("rewinds the saved history and retries without duplicating the user message", async () => {
      mockAction();
      const source = conversation();
      const { result } = renderSessionManager({
        initialSessions: [source],
        activeWorkspaceId: "ws-1",
      });
      await act(async () => result.current.handleSessionSelect(source));
      await act(async () => result.current.retryMessage("answer"));
      expect(invoke).toHaveBeenCalledWith("run_session_message_action", {
        request: {
          sessionId: source.id,
          promptTranscriptIndex: 0,
          fork: false,
          responseText: "Original",
          expectedUserTurns: 1,
          retryPrompt: "Try this",
        },
      });
      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({
          sessionId: source.id,
          prompt: "Try this",
          provider: "openai",
          model: "gpt-4o",
        })
      );
      expect(result.current.messages.map((message) => message.id)).toEqual(["prompt"]);
      expect(result.current.isThinking).toBe(true);
      await act(async () => result.current.retryMessage("answer"));
      expect(
        vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "complete_streaming")
      ).toHaveLength(1);
    });

    it("keeps command failures retryable without duplicating error events", async () => {
      mockAction();
      const actionInvoke = vi.mocked(invoke).getMockImplementation()!;
      vi.mocked(invoke).mockImplementation(async (cmd, args) => {
        if (cmd === "complete_streaming") throw new Error("Provider unavailable");
        return actionInvoke(cmd, args);
      });
      const source = conversation();
      const { result } = renderSessionManager({ initialSessions: [source], onError: vi.fn() });
      await act(async () => result.current.handleSessionSelect(source));
      await act(async () => result.current.retryMessage("answer"));
      expect(result.current.status).toBe("error");
      expect(result.current.messages).toHaveLength(2);
      const failed = result.current.messages[1];
      expect(failed.error).toContain("retry failed");
      await act(async () => result.current.retryMessage(failed.id));
      expect(
        vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "complete_streaming")
      ).toHaveLength(2);
      expect(result.current.messages).toHaveLength(2);
    });

    it("lets llm-error own structured backend retry failures without a local duplicate", async () => {
      mockAction();
      const actionInvoke = vi.mocked(invoke).getMockImplementation()!;
      const backendError = { code: "PROVIDER_ERROR", message: "Completion failed: backend down" };
      vi.mocked(invoke).mockImplementation(async (cmd, args) => {
        if (cmd === "complete_streaming") throw backendError;
        return actionInvoke(cmd, args);
      });
      const onError = vi.fn();
      const source = conversation();
      const { result } = renderSessionManager({ initialSessions: [source], onError });
      await act(async () => result.current.handleSessionSelect(source));
      await act(async () => result.current.retryMessage("answer"));
      const streamCall = vi.mocked(invoke).mock.calls.find(([cmd]) => cmd === "complete_streaming");
      const runId = (streamCall?.[1] as { runId?: string } | undefined)?.runId;
      expect(runId).toBeTruthy();

      await act(async () => {
        triggerEvent("llm-error", {
          runId,
          code: backendError.code,
          message: backendError.message,
        });
      });

      const errorRows = result.current.messages.filter((message) => message.error);
      expect(errorRows).toHaveLength(1);
      expect(errorRows[0].error).toBe(backendError.message);
      expect(
        onError.mock.calls.some(([message]) => String(message).includes("Failed to retry"))
      ).toBe(false);
    });

    it("confirms before removing later turns and reuses the selected prompt", async () => {
      mockAction();
      const source = conversation();
      source.messages.push(
        { id: "later-user", role: "user", content: "Later prompt", timestamp: new Date() },
        { id: "later-answer", role: "agent", content: "Later answer", timestamp: new Date() }
      );
      const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
      const { result } = renderSessionManager({ initialSessions: [source] });
      await act(async () => result.current.handleSessionSelect(source));
      await act(async () => result.current.retryMessage("answer"));
      expect(result.current.messages).toHaveLength(4);
      expect(
        vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "run_session_message_action")
      ).toBe(false);
      confirm.mockReturnValue(true);
      await act(async () => result.current.retryMessage("answer"));
      expect(result.current.messages.map((message) => message.id)).toEqual(["prompt"]);
      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({ prompt: "Try this" })
      );
    });

    it("saves and selects a fork without changing the source or starting a run", async () => {
      mockAction();
      const source = conversation();
      const { result } = renderSessionManager({
        initialSessions: [source],
        activeWorkspaceId: "ws-1",
      });
      await act(async () => result.current.handleSessionSelect(source));
      await act(async () => result.current.forkMessage("answer"));
      expect(invoke).toHaveBeenCalledWith("run_session_message_action", {
        request: {
          sessionId: source.id,
          promptTranscriptIndex: 0,
          fork: true,
          responseText: "Original",
          expectedUserTurns: 1,
          retryPrompt: "Try this",
        },
      });
      expect(result.current.activeSessionId).toBe("forked");
      expect(result.current.sessions.find((item) => item.id === "forked")).toMatchObject({
        workspaceId: "ws-1",
        messages: source.messages,
        backendCreated: true,
      });
      expect(result.current.sessions.find((item) => item.id === source.id)?.messages).toEqual(
        source.messages
      );
      expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "complete_streaming")).toBe(
        false
      );
    });

    it("retains the conversation on save failure", async () => {
      const onError = vi.fn();
      const source = conversation();
      const { result } = renderSessionManager({ initialSessions: [source], onError });
      await act(async () => result.current.handleSessionSelect(source));
      vi.mocked(invoke).mockRejectedValue(new Error("Storage unavailable"));
      await act(async () => result.current.retryMessage("answer"));
      expect(result.current.messages).toEqual(source.messages);
      expect(result.current.activeSessionId).toBe(source.id);
      expect(result.current.messageActionsPending).toBe(false);
      expect(onError).toHaveBeenCalledWith(expect.stringContaining("Storage unavailable"));
      expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "complete_streaming")).toBe(
        false
      );
    });

    it("does not rewind when the Session model is unavailable, even with another model available", async () => {
      const source = conversation();
      const onError = vi.fn();
      const { result } = renderSessionManager({
        initialSessions: [source],
        models: SAMPLE_MODELS.slice(1),
        selectedModel: { provider: "anthropic", model: "claude-3-5-sonnet" },
        onError,
      });
      await act(async () => result.current.handleSessionSelect(source));
      expect(result.current.selection.selectedModel?.model).toBe(source.model);
      await act(async () => result.current.retryMessage("answer"));
      expect(
        vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "run_session_message_action")
      ).toBe(false);
      expect(result.current.messages).toEqual(source.messages);
      expect(onError).toHaveBeenCalledWith(
        expect.stringContaining("available model"),
        expect.anything()
      );
    });

    it("serializes a variant then a parent change and keeps actions blocked through both failures", async () => {
      const source = conversation();
      const models = [
        { ...SAMPLE_MODELS[0], variants: [{ id: "high", name: "High", description: "" }] },
        SAMPLE_MODELS[1],
      ];
      const saves: ReturnType<typeof deferred<void>>[] = [];
      vi.mocked(invoke).mockImplementation(async (cmd) => {
        if (cmd === "update_session_model_selection") {
          const save = deferred<void>();
          saves.push(save);
          return save.promise;
        }
      });
      const { result } = renderSessionManager({ initialSessions: [source], models });
      await act(async () => result.current.handleSessionSelect(source));
      act(() => result.current.selection.selectVariant("high"));
      act(() => result.current.selection.selectModel(models[1].id));
      expect(saves).toHaveLength(1);
      expect(result.current.selection.selectedModel).toMatchObject({
        model: models[1].model,
        variant: null,
      });
      await act(async () => saves[0].reject(new Error("save failed")));
      expect(saves).toHaveLength(2);
      expect(result.current.selection.selectedModel?.model).toBe(models[1].model);
      await act(async () => {
        await result.current.handleSend("wait");
        await result.current.retryMessage("answer");
        await result.current.forkMessage("answer");
      });
      expect(vi.mocked(invoke).mock.calls.map(([cmd]) => cmd)).not.toContain("complete_streaming");
      expect(vi.mocked(invoke).mock.calls.map(([cmd]) => cmd)).not.toContain(
        "run_session_message_action"
      );
      await act(async () => saves[1].reject(new Error("save failed")));
      expect(result.current.selection.saving).toBe(false);
      expect(result.current.selection.selectedModel).toEqual({
        provider: "openai",
        model: source.model,
        variant: null,
      });
    });

    it("inherits only confirmed preferences and ignores an older save from a different Session", async () => {
      const store = new Map<string, string>();
      vi.stubGlobal("localStorage", {
        getItem: (key: string) => store.get(key) ?? null,
        setItem: (key: string, value: string) => store.set(key, value),
      });
      const workspaceId = "selection-order";
      const source = { ...conversation(), workspaceId };
      const original = { provider: "openai", model: source.model, variant: null };
      saveWorkspaceLastModel(workspaceId, original);
      const firstSave = deferred<void>();
      vi.mocked(invoke).mockImplementation(async (cmd, args) => {
        if (cmd === "create_session") return { id: "second" };
        if (
          cmd === "update_session_model_selection" &&
          (args as { sessionId: string }).sessionId === source.id
        ) {
          return firstSave.promise;
        }
      });
      const { result } = renderSessionManager({
        initialSessions: [source],
        activeWorkspaceId: workspaceId,
      });
      await act(async () => result.current.handleSessionSelect(source));
      act(() => result.current.selection.selectModel(SAMPLE_MODELS[1].id));
      expect(invoke).toHaveBeenCalledWith(
        "update_session_model_selection",
        expect.objectContaining({ sessionId: source.id })
      );
      await act(async () => {
        await result.current.createTask("New", workspaceId);
      });
      expect(result.current.selection.selectedModel).toEqual(original);
      expect(result.current.selection.saving).toBe(false);
      await act(async () => result.current.selection.selectModel(SAMPLE_MODELS[0].id));
      await act(async () => firstSave.resolve());
      expect(getWorkspaceLastModel(workspaceId)).toEqual(original);
      expect(result.current.sessions.find((row) => row.id === source.id)?.model).toBe(
        SAMPLE_MODELS[1].model
      );
      expect(result.current.selection.selectedModel).toEqual(original);
    });

    it("suppresses duplicate actions while saving and does not steal focus after navigation", async () => {
      let finish: (detail: unknown) => void = () => {};
      vi.mocked(invoke).mockImplementation(async (cmd) => {
        if (cmd === "run_session_message_action")
          return new Promise((resolve) => {
            finish = resolve;
          });
        return undefined;
      });
      const source = conversation();
      const other = makeSession({ id: "other", messages: [] });
      const { result } = renderSessionManager({ initialSessions: [source, other] });
      await act(async () => result.current.handleSessionSelect(source));
      let pending: Promise<void> | undefined;
      act(() => {
        pending = result.current.forkMessage("answer");
      });
      expect(result.current.messageActionsPending).toBe(true);
      await act(async () => result.current.forkMessage("answer"));
      await act(async () => result.current.handleSessionSelect(other));
      await act(async () => {
        finish({ id: "forked", title: "Fork", provider: "openai", model: "gpt-4o" });
        await pending;
      });
      expect(result.current.activeSessionId).toBe("other");
      expect(result.current.sessions.some((item) => item.id === "forked")).toBe(true);
      expect(
        vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "run_session_message_action")
      ).toHaveLength(1);
    });
  });

  describe("session lifecycle", () => {
    it("saves an explicitly named task in its selected workspace before allowing its first turn", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "create_session") return { id: "named-task" };
        return undefined;
      });
      const switchWorkspace = vi.fn(async () => true);
      const { result } = renderSessionManager({
        activeWorkspaceId: "ws-current",
        onSwitchWorkspace: switchWorkspace,
      });
      await act(async () => {
        await result.current.createTask("  Review billing  ", "ws-selected");
      });
      expect(switchWorkspace).toHaveBeenCalledWith("ws-selected");
      expect(invoke).toHaveBeenCalledWith("create_session", {
        title: "Review billing",
        workspaceId: "ws-selected",
        provider: "openai",
        model: "gpt-4o",
        variant: null,
        agentId: null,
      });
      expect(result.current.sessions[0]).toMatchObject({
        id: "named-task",
        title: "Review billing",
        workspaceId: "ws-selected",
        messages: [],
        backendCreated: true,
      });
      expect(result.current.activeSessionId).toBe("named-task");
      expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "complete_streaming")).toBe(
        false
      );
      await act(async () => {
        await result.current.handleSend("Check invoices without changing checkout");
      });
      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({
          sessionId: "named-task",
          prompt: "Check invoices without changing checkout",
        })
      );
      expect(vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "create_session")).toHaveLength(
        1
      );
    });

    it("does not create a task when workspace switching fails or fall back to local storage when saving fails", async () => {
      const { result } = renderSessionManager({
        activeWorkspaceId: "ws-current",
        onSwitchWorkspace: vi.fn(async () => false),
      });
      await expect(result.current.createTask("Task", "ws-other")).rejects.toThrow(
        "Unable to switch"
      );
      expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "create_session")).toBe(false);
      vi.mocked(invoke).mockRejectedValue(new Error("Storage unavailable"));
      await expect(result.current.createTask("Task", "ws-current")).rejects.toThrow(
        "Storage unavailable"
      );
      expect(result.current.sessions).toHaveLength(0);
      expect(result.current.activeSessionId).toBeNull();
    });

    it("uses a model override when creating a task in another workspace", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "create_session") return { id: "other-task" };
        return undefined;
      });
      const { result } = renderSessionManager({
        activeWorkspaceId: "ws-current",
        onSwitchWorkspace: vi.fn(async () => true),
      });
      await act(async () => {
        await result.current.createTask("Task", "ws-other", {
          provider: "anthropic",
          model: "claude-3-5-sonnet",
          variant: null,
        });
      });
      expect(invoke).toHaveBeenCalledWith("create_session", {
        title: "Task",
        workspaceId: "ws-other",
        provider: "anthropic",
        model: "claude-3-5-sonnet",
        variant: null,
        agentId: null,
      });
      expect(result.current.sessions[0]).toMatchObject({
        provider: "anthropic",
        model: "claude-3-5-sonnet",
      });
    });

    it("rejects an unavailable model override even when the active selection is valid", async () => {
      const onSwitchWorkspace = vi.fn(async () => true);
      const { result } = renderSessionManager({
        activeWorkspaceId: "ws-current",
        onSwitchWorkspace,
      });

      await expect(
        result.current.createTask("Task", "ws-other", {
          provider: "openai",
          model: "gpt-99-removed",
          variant: null,
        })
      ).rejects.toThrow("Select an available model before creating a task.");

      expect(onSwitchWorkspace).not.toHaveBeenCalled();
      expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "create_session")).toBe(false);
    });

    it("creates a new session, sets activeSessionId, and adds the user message when sending without an active session", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hello");
      });

      expect(result.current.activeSessionId).not.toBeNull();
      expect(result.current.sessions).toHaveLength(1);
      const created = result.current.sessions[0]!;
      expect(created.title).toBe("hello");
      expect(created.provider).toBe("openai");
      expect(created.model).toBe("gpt-4o");
      expect(created.status).toBe("active");

      const userMessage = result.current.messages.find((m) => m.role === "user");
      expect(userMessage?.content).toBe("hello");
    });

    it("passes the active workspace id when creating a backend session", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "create_session") return { id: "backend-session" };
        return undefined;
      });

      const { result } = renderSessionManager({
        activeWorkspaceId: "ws-active",
      });

      await act(async () => {
        await result.current.handleSend("hello");
      });

      expect(invoke).toHaveBeenCalledWith("create_session", {
        title: "hello",
        provider: "openai",
        model: "gpt-4o",
        variant: null,
        workspaceId: "ws-active",
        agentId: null,
      });
      expect(result.current.activeSessionId).toBe("backend-session");
      expect(result.current.sessions[0]).toMatchObject({
        id: "backend-session",
        backendCreated: true,
        workspaceId: "ws-active",
      });
    });

    it("uses the first 50 chars of the message as the session title and truncates with ellipsis", async () => {
      const { result } = renderSessionManager();

      const longPrompt = "x".repeat(80);
      await act(async () => {
        await result.current.handleSend(longPrompt);
      });

      const created = result.current.sessions[0]!;
      expect(created.title.length).toBeLessThanOrEqual(53);
      expect(created.title.endsWith("...")).toBe(true);
    });

    it("does not create a new session when one is already active and reuses the existing one", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("first");
      });

      const firstSessionId = result.current.activeSessionId;
      expect(firstSessionId).not.toBeNull();

      await act(async () => {
        await result.current.handleSend("second");
      });

      expect(result.current.sessions).toHaveLength(1);
      expect(result.current.activeSessionId).toBe(firstSessionId);
      const userMessages = result.current.messages.filter((m) => m.role === "user");
      expect(userMessages).toHaveLength(2);
      expect(userMessages.map((m) => m.content)).toEqual(["first", "second"]);
    });

    it("handleSessionSelect switches activeSessionId and loads that session's messages", async () => {
      const { result } = renderSessionManager();

      const target = makeSession({
        id: "s-target",
        title: "Target session",
        messages: [
          {
            id: "m-target-1",
            role: "agent",
            content: "prior agent reply",
            timestamp: new Date("2024-01-02T00:00:00Z"),
          },
        ],
      });

      act(() => {
        result.current.handleSessionSelect(target);
      });

      expect(result.current.activeSessionId).toBe("s-target");
      expect(result.current.messages).toEqual(target.messages);
    });

    it("switches workspace before loading a backend session from another workspace", async () => {
      const onSwitchWorkspace = vi.fn().mockResolvedValue(true);
      const onError = vi.fn();

      vi.mocked(invoke).mockImplementation(async (...callArgs: Parameters<typeof invoke>) => {
        const [cmd] = callArgs;
        if (cmd === "get_session") {
          return {
            id: "s-target",
            display_transcript: JSON.stringify([
              { role: "user", content: "older in other workspace" },
              {
                role: "agent",
                content: "reply",
                blocks: [
                  { kind: "text", id: "text-0", text: "reply" },
                  {
                    kind: "tool",
                    id: "tool-1",
                    name: "read_file",
                    arguments: { path: "src/lib.rs" },
                    result: "file contents",
                    status: "completed",
                  },
                ],
              },
            ]),
            transcript_start: 0,
            transcript_total: 2,
          };
        }

        return undefined;
      });

      const { result } = renderSessionManager({
        activeWorkspaceId: "ws-active",
        onSwitchWorkspace,
        onError,
      });

      const target = makeSession({
        id: "s-target",
        title: "Target session",
        workspaceId: "ws-other",
        messages: [],
        backendCreated: true,
      });

      await act(async () => {
        await result.current.handleSessionSelect(target);
      });

      expect(onSwitchWorkspace).toHaveBeenCalledWith("ws-other");
      expect(invoke).toHaveBeenCalledWith("get_session", { sessionId: "s-target", tail: 40 });
      expect(result.current.activeSessionId).toBe("s-target");
      expect(result.current.messages.map((m) => m.content)).toEqual([
        "older in other workspace",
        "reply",
      ]);
      expect(result.current.messages[1]?.blocks).toMatchObject([
        { kind: "text", text: "reply" },
        {
          kind: "tool",
          id: "tool-1",
          name: "read_file",
          status: "completed",
        },
      ]);
      expect(onError).not.toHaveBeenCalled();
    });

    it("waits to fetch other-workspace history and skips prefetch until the switch succeeds", async () => {
      let finishSwitch: ((value: boolean) => void) | undefined;
      let switched = false;
      const onSwitchWorkspace = vi.fn(
        () =>
          new Promise<boolean>((resolve) => {
            finishSwitch = (value) => {
              switched = value;
              resolve(value);
            };
          })
      );
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "get_session") {
          if (!switched) throw new Error("Wrong active workspace");
          return {
            id: "s-other",
            display_transcript: JSON.stringify([{ role: "user", content: "restored" }]),
            transcript_start: 0,
            transcript_total: 1,
          };
        }
        return undefined;
      });
      const target = makeSession({
        id: "s-other",
        workspaceId: "ws-other",
        messages: [],
        backendCreated: true,
      });
      const { result } = renderSessionManager({
        activeWorkspaceId: "ws-active",
        onSwitchWorkspace,
      });

      act(() => result.current.prefetchSession(target));
      expect(invoke).not.toHaveBeenCalledWith("get_session", expect.anything());
      act(() => {
        void result.current.handleSessionSelect(target);
      });
      expect(result.current.activeSessionId).toBe("s-other");
      expect(result.current.historyLoading).toBe(true);
      expect(invoke).not.toHaveBeenCalledWith("get_session", expect.anything());
      await act(async () => {
        finishSwitch?.(true);
      });
      expect(invoke).toHaveBeenCalledWith("get_session", { sessionId: "s-other", tail: 40 });
      expect(result.current.messages.map((message) => message.content)).toEqual(["restored"]);
    });

    it("waits for an existing switch when selecting another session in the same workspace", async () => {
      let finishSwitch: ((value: boolean) => void) | undefined;
      const onSwitchWorkspace = vi.fn(
        () =>
          new Promise<boolean>((resolve) => {
            finishSwitch = resolve;
          })
      );
      const { result } = renderSessionManager({
        activeWorkspaceId: "ws-active",
        onSwitchWorkspace,
      });
      const first = makeSession({
        id: "first",
        workspaceId: "ws-other",
        messages: [],
        backendCreated: true,
      });
      const second = makeSession({
        id: "second",
        workspaceId: "ws-other",
        messages: [],
        backendCreated: true,
      });
      vi.mocked(invoke).mockImplementation(async (cmd: string) =>
        cmd === "get_session"
          ? {
              id: "second",
              display_transcript: JSON.stringify([{ role: "user", content: "second" }]),
              transcript_start: 0,
              transcript_total: 1,
            }
          : undefined
      );

      act(() => {
        void result.current.handleSessionSelect(first);
      });
      act(() => {
        void result.current.handleSessionSelect(second);
      });
      expect(invoke).not.toHaveBeenCalledWith("get_session", expect.anything());
      await act(async () => {
        finishSwitch?.(true);
      });
      expect(onSwitchWorkspace).toHaveBeenCalledTimes(1);
      expect(result.current.activeSessionId).toBe("second");
      expect(result.current.messages.map((message) => message.content)).toEqual(["second"]);
    });

    it("reports an error when workspace switch fails", async () => {
      const onSwitchWorkspace = vi.fn().mockResolvedValue(false);
      const onError = vi.fn();

      const { result } = renderSessionManager({
        activeWorkspaceId: "ws-active",
        onSwitchWorkspace,
        onError,
      });

      const target = makeSession({
        id: "s-other",
        title: "Blocked",
        workspaceId: "ws-other",
        messages: [],
        backendCreated: true,
      });

      await act(async () => {
        await result.current.handleSessionSelect(target);
      });

      expect(onSwitchWorkspace).toHaveBeenCalledWith("ws-other");
      expect(onError).toHaveBeenCalledWith("Unable to switch workspace for this session.");
      expect(result.current.activeSessionId).toBeNull();
      expect(result.current.messages).toEqual([]);
    });

    it("finishes queued model saves before a picker changes the active workspace", async () => {
      const switchWorkspace = vi.fn(async () => true);
      const { result } = renderWorkspaceManager(switchWorkspace);
      await act(async () => {});
      const source = makeSession({ workspaceId: "ws-active", backendCreated: true, messages: [] });
      await act(async () => result.current.handleSessionSelect(source));
      const first = deferred<void>();
      const second = deferred<void>();
      vi.mocked(invoke)
        .mockImplementationOnce(() => first.promise)
        .mockImplementationOnce(() => second.promise);
      act(() => result.current.selection.selectModel(SAMPLE_MODELS[1].id));
      act(() => result.current.selection.selectModel(SAMPLE_MODELS[0].id));
      expect(result.current.selection.saving).toBe(true);
      let switching!: Promise<boolean>;
      act(() => {
        switching = result.current.workspace.switchWorkspace("picker");
      });
      await act(async () => first.resolve());
      expect(switchWorkspace).not.toHaveBeenCalled();
      expect(
        vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "update_session_model_selection")
      ).toHaveLength(2);
      await act(async () => {
        second.resolve();
        await switching;
      });
      expect(switchWorkspace).toHaveBeenCalledWith("picker");
    });

    it("keeps the latest selection when a prior workspace switch completes late", async () => {
      const resolvers: Record<string, (value: boolean) => void> = {};
      let backendWorkspace = "ws-active";
      const onSwitchWorkspace = vi.fn(
        (workspaceId: string) =>
          new Promise<boolean>((resolve) => {
            resolvers[workspaceId] = (value) => {
              if (value) backendWorkspace = workspaceId;
              resolve(value);
            };
          })
      );
      const { result } = renderWorkspaceManager(onSwitchWorkspace);
      await act(async () => {});
      const first = makeSession({
        id: "first",
        workspaceId: "ws-other",
        messages: [],
        backendCreated: true,
      });
      const second = makeSession({
        id: "second",
        workspaceId: "ws-third",
        messages: [],
        backendCreated: true,
      });
      act(() => {
        void result.current.handleSessionSelect(first);
      });
      act(() => {
        void result.current.handleSessionSelect(second);
      });
      expect(onSwitchWorkspace).toHaveBeenCalledTimes(1);
      await act(async () => {
        resolvers["ws-other"]?.(true);
      });
      expect(onSwitchWorkspace).toHaveBeenCalledWith("ws-third");
      await act(async () => {
        resolvers["ws-third"]?.(true);
      });
      expect(backendWorkspace).toBe("ws-third");
      expect(result.current.activeSessionId).toBe("second");
      expect(result.current.messages.map((message) => message.content)).toEqual(["second"]);
    });

    it("keeps a later picker choice ahead of both pending session selections", async () => {
      let release!: (value: boolean) => void;
      const setActive = vi.fn(async (id: string) => {
        if (id === "ws-other")
          return new Promise<boolean>((resolve) => {
            release = resolve;
          });
        return true;
      });
      const { result } = renderWorkspaceManager(setActive);
      await act(async () => {});
      await act(async () => {
        const first = result.current.handleSessionSelect(
          makeSession({ id: "first", workspaceId: "ws-other" })
        );
        const second = result.current.handleSessionSelect(
          makeSession({ id: "second", workspaceId: "ws-third", backendCreated: true, messages: [] })
        );
        const picker = result.current.workspace.switchWorkspace("picker");
        release(true);
        await Promise.all([first, second, picker]);
      });
      expect(setActive.mock.calls.flat()).toEqual(["ws-other", "ws-third", "picker"]);
      expect(result.current.workspace.activeWorkspace?.id).toBe("picker");
      expect(result.current.activeSessionId).toBeNull();
      expect(result.current.historyLoading).toBe(false);
      expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "get_session")).toBe(false);
    });

    it("rechecks the pending workspace before skipping a switch", async () => {
      let resolveFirstSwitch: ((value: boolean) => void) | undefined;
      const onSwitchWorkspace = vi.fn().mockImplementation((targetId: string) => {
        if (targetId === "ws-other") {
          return new Promise<boolean>((resolve) => {
            resolveFirstSwitch = resolve;
          });
        }
        return Promise.resolve(true);
      });
      const onError = vi.fn();

      const { result } = renderWorkspaceManager(onSwitchWorkspace, onError);
      await act(async () => {});

      const sessionOther = makeSession({
        id: "s-other",
        title: "Other WS Session",
        workspaceId: "ws-other",
        messages: [],
        backendCreated: true,
      });

      const sessionActive = makeSession({
        id: "s-active",
        title: "Active WS Session",
        workspaceId: "ws-active",
        messages: [],
        backendCreated: true,
      });

      // 1. Select session in ws-other: triggers switch to ws-other (which stays pending)
      act(() => {
        void result.current.handleSessionSelect(sessionOther);
      });
      expect(onSwitchWorkspace).toHaveBeenCalledWith("ws-other");

      // 2. Selecting ws-active while the first switch is pending queues the
      // switch back, so an older request cannot override the newest selection.
      act(() => {
        void result.current.handleSessionSelect(sessionActive);
      });
      expect(result.current.activeSessionId).toBe("s-active");
      expect(onSwitchWorkspace).not.toHaveBeenCalledWith("ws-active");

      await act(async () => {
        resolveFirstSwitch?.(true);
      });
      expect(onSwitchWorkspace).toHaveBeenCalledWith("ws-active");
      expect(result.current.activeSessionId).toBe("s-active");
      expect(onError).not.toHaveBeenCalled();
    });

    it("handleSessionSelect hydrates a backend-created session via get_session so the next turn continues prior history", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "list_sessions") return [];
        if (cmd === "get_session") {
          return {
            id: "s-restored",
            display_transcript: JSON.stringify([
              { role: "user", content: "earlier prompt" },
              { role: "agent", content: "earlier reply" },
            ]),
            transcript_start: 0,
            transcript_total: 2,
          };
        }
        return undefined;
      });

      const { result } = renderSessionManager();

      const restored = makeSession({
        id: "s-restored",
        title: "Restored",
        messages: [],
        backendCreated: true,
      });

      await act(async () => {
        result.current.handleSessionSelect(restored);
      });

      expect(invoke).toHaveBeenCalledWith("get_session", {
        sessionId: "s-restored",
        tail: 40,
      });
      expect(result.current.activeSessionId).toBe("s-restored");
      expect(result.current.messages.map((m) => m.content)).toEqual([
        "earlier prompt",
        "earlier reply",
      ]);
      expect(result.current.messages[1]?.blocks).toEqual([
        { kind: "text", id: "text-0", text: "earlier reply" },
      ]);
    });

    it("handleSessionSelect replaces streamed block history from the previous session", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hi");
      });
      act(() => {
        triggerEvent<{ id: string; name: string; arguments?: unknown }>("llm-tool-call", {
          id: "tool-1",
          name: "read_file",
        });
      });
      act(() => {
        triggerEvent<string>("llm-done", "done");
      });

      expect(result.current.messages.find((m) => m.role === "agent")?.blocks).toMatchObject([
        {
          kind: "tool",
          id: "tool-1",
          name: "read_file",
        },
      ]);

      const otherSession = makeSession({
        id: "s-other",
        title: "Other",
      });
      await act(async () => {
        await result.current.handleSessionSelect(otherSession);
      });

      expect(result.current.messages).toEqual(otherSession.messages);
    });

    it("handleNewSession resets messages to empty and activeSessionId to null", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hello");
      });

      expect(result.current.activeSessionId).not.toBeNull();
      expect(result.current.messages.length).toBeGreaterThan(0);

      act(() => {
        result.current.handleNewSession();
      });

      expect(result.current.activeSessionId).toBeNull();
      expect(result.current.messages).toEqual([]);
    });
  });

  describe("session history loading", () => {
    const coldSession = (id: string) =>
      makeSession({ id, title: `Session ${id}`, messages: [], backendCreated: true });

    it("blocks direct sends and discards failed or malformed first pages before retry", async () => {
      const target = coldSession("recover");
      const page = {
        id: target.id,
        display_transcript: "[]",
        transcript_start: 0,
        transcript_total: 0,
      };
      const read = vi
        .fn()
        .mockRejectedValueOnce(new Error("offline"))
        .mockResolvedValueOnce({ ...page, display_transcript: "broken" })
        .mockResolvedValueOnce({ ...page, display_transcript: "[{}]", transcript_total: 1 })
        .mockResolvedValueOnce({ ...page, id: "wrong" })
        .mockResolvedValueOnce({ ...page, transcript_total: 1 })
        .mockResolvedValueOnce(null)
        .mockResolvedValueOnce(page);
      vi.mocked(invoke).mockImplementation(async (cmd) =>
        cmd === "get_session" ? read() : undefined
      );
      const { result } = renderSessionManager({ initialSessions: [target] });
      for (let attempt = 0; attempt < 6; attempt++) {
        await act(async () => {
          await result.current.handleSessionSelect(target);
        });
        await act(async () => {
          await result.current.handleSend("blocked");
        });
        expect(invoke).not.toHaveBeenCalledWith("complete_streaming", expect.anything());
        expect(result.current.historyLoading).toBe(false);
        expect(result.current.failedHistorySession?.id).toBe(target.id);
      }
      await act(async () => {
        await result.current.handleSessionSelect(target);
      });
      await act(async () => {
        await result.current.handleSend("ready");
      });
      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({ sessionId: target.id, prompt: "ready" })
      );
    });

    it("ignores a late failure after another task has opened", async () => {
      const first = coldSession("first");
      const second = makeSession({ id: "second" });
      let reject!: () => void;
      vi.mocked(invoke).mockImplementation(async (cmd) => {
        if (cmd === "get_session") {
          return new Promise((_, fail) => {
            reject = () => fail(new Error("offline"));
          });
        }
      });
      const { result } = renderSessionManager({ initialSessions: [first, second] });
      act(() => {
        void result.current.handleSessionSelect(first);
      });
      await act(async () => {
        await result.current.handleSessionSelect(second);
        reject();
      });
      expect(result.current.failedHistorySession).toBeNull();
      expect(result.current.messages).toEqual(second.messages);
      await act(async () => {
        await result.current.handleSend("still ready");
      });
      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({ sessionId: second.id })
      );
    });

    it("blocks sending until a session switch and its initial history finish loading", async () => {
      let finishSwitch: ((value: boolean) => void) | undefined;
      let finishPage: ((value: unknown) => void) | undefined;
      const onSwitchWorkspace = vi.fn(
        () =>
          new Promise<boolean>((resolve) => {
            finishSwitch = resolve;
          })
      );
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "get_session")
          return new Promise((resolve) => {
            finishPage = resolve;
          });
        return undefined;
      });
      const target = makeSession({
        id: "s-cold",
        workspaceId: "other",
        messages: [],
        backendCreated: true,
      });
      const { result } = renderSessionManager({
        activeWorkspaceId: "current",
        onSwitchWorkspace,
        initialSessions: [target],
      });
      act(() => {
        void result.current.handleSessionSelect(target);
      });
      await act(async () => {
        await result.current.handleSend("too early");
      });
      expect(invoke).not.toHaveBeenCalledWith("complete_streaming", expect.anything());
      expect(result.current.messages).toEqual([]);
      await act(async () => {
        finishSwitch?.(true);
      });
      await act(async () => {
        await result.current.handleSend("still too early");
      });
      expect(invoke).not.toHaveBeenCalledWith("complete_streaming", expect.anything());
      await act(async () => {
        finishPage?.({
          id: "s-cold",
          display_transcript: "[]",
          transcript_start: 0,
          transcript_total: 0,
        });
      });
      await act(async () => {
        await result.current.handleSend("ready");
      });
      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({ prompt: "ready", sessionId: "s-cold" })
      );
    });

    it("merges a background completion with the history fetched while it was running", async () => {
      let finishPage: ((value: unknown) => void) | undefined;
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "get_session")
          return new Promise((resolve) => {
            finishPage = resolve;
          });
        if (cmd === "complete_streaming") return "run-active";
        return undefined;
      });
      const target = makeSession({
        id: "s-cold",
        messages: [{ id: "prompt", role: "user", content: "new prompt", timestamp: new Date() }],
        backendCreated: true,
      });
      const { result } = renderSessionManager({ initialSessions: [target] });
      await act(async () => {
        await result.current.handleSessionSelect(target);
      });
      await act(async () => {
        await result.current.handleSend("new prompt");
      });
      act(() => {
        result.current.handleNewSession();
      });
      const cold = { ...target, messages: [] };
      act(() => {
        void result.current.handleSessionSelect(cold);
      });
      await act(async () => {
        triggerEvent("llm-done", { response: "new reply" });
        finishPage?.({
          id: "s-cold",
          display_transcript: JSON.stringify([{ role: "user", content: "old history" }]),
          transcript_start: 0,
          transcript_total: 1,
        });
      });
      expect(result.current.messages.map((message) => message.content)).toEqual([
        "old history",
        "new reply",
      ]);
    });

    it("clears history loading when starting a new session", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "get_session") return new Promise(() => {});
        return undefined;
      });
      const { result } = renderSessionManager();
      act(() => {
        void result.current.handleSessionSelect(coldSession("s-cold"));
      });
      expect(result.current.historyLoading).toBe(true);
      act(() => result.current.handleNewSession());
      expect(result.current.historyLoading).toBe(false);
      await act(async () => {
        await result.current.handleSend("start fresh");
      });
      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({ prompt: "start fresh" })
      );
    });

    it("applies the selection immediately while the first page loads", async () => {
      let resolveGet: ((value: unknown) => void) | undefined;
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "get_session") {
          return new Promise((resolve) => {
            resolveGet = resolve;
          });
        }
        return undefined;
      });

      const { result } = renderSessionManager();

      act(() => {
        void result.current.handleSessionSelect(coldSession("s-cold"));
      });

      // Same frame: the selection and loading state land before the fetch.
      expect(result.current.activeSessionId).toBe("s-cold");
      expect(result.current.messages).toEqual([]);
      expect(result.current.historyLoading).toBe(true);

      await act(async () => {
        resolveGet?.({
          id: "s-cold",
          display_transcript: JSON.stringify([{ role: "user", content: "tail" }]),
          transcript_start: 0,
          transcript_total: 1,
        });
      });

      expect(result.current.historyLoading).toBe(false);
      expect(result.current.messages.map((m) => m.content)).toEqual(["tail"]);
      expect(result.current.hasMoreHistory).toBe(false);
    });

    it("prefetchSession warms the transcript so selecting it does not refetch", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "get_session") {
          return {
            id: "s-warm",
            display_transcript: JSON.stringify([{ role: "user", content: "prefetched" }]),
            transcript_start: 0,
            transcript_total: 1,
          };
        }
        return undefined;
      });

      const { result } = renderSessionManager();
      const target = coldSession("s-warm");

      await act(async () => {
        result.current.prefetchSession(target);
        await Promise.resolve();
      });
      expect(invoke).toHaveBeenCalledTimes(1);

      await act(async () => {
        await result.current.handleSessionSelect(target);
      });

      expect(invoke).toHaveBeenCalledTimes(1);
      expect(result.current.messages.map((m) => m.content)).toEqual(["prefetched"]);
      expect(result.current.historyLoading).toBe(false);
    });

    it("refreshes LRU recency in history cache so accessed entries are not prematurely evicted", async () => {
      const getSessionCalls: string[] = [];
      vi.mocked(invoke).mockImplementation(async (...callArgs: Parameters<typeof invoke>) => {
        const [cmd, args] = callArgs as [string, { sessionId: string } | undefined];
        if (cmd === "get_session" && args) {
          getSessionCalls.push(args.sessionId);
          return {
            id: args.sessionId,
            display_transcript: JSON.stringify([
              { role: "user", content: `msg-${args.sessionId}` },
            ]),
            transcript_start: 0,
            transcript_total: 1,
          };
        }
        return undefined;
      });

      const { result } = renderSessionManager();

      // Prefetch 25 sessions (s-0 .. s-24): fills the cache to HISTORY_CACHE_LIMIT (25)
      for (let i = 0; i < 25; i++) {
        await act(async () => {
          result.current.prefetchSession(coldSession(`s-${i}`));
          await Promise.resolve();
        });
      }
      expect(getSessionCalls.length).toBe(25);

      // Re-access s-0 by prefetching it again: refreshes LRU recency
      await act(async () => {
        result.current.prefetchSession(coldSession("s-0"));
        await Promise.resolve();
      });
      expect(getSessionCalls.length).toBe(25);

      // Prefetch 26th session (s-25): evicts the least recently used entry (s-1, not s-0)
      await act(async () => {
        result.current.prefetchSession(coldSession("s-25"));
        await Promise.resolve();
      });
      expect(getSessionCalls.length).toBe(26);

      // Selecting s-0 should resolve from cache without refetching
      await act(async () => {
        await result.current.handleSessionSelect(coldSession("s-0"));
      });
      expect(getSessionCalls.length).toBe(26);

      // Selecting s-1 was evicted, so it must refetch
      await act(async () => {
        await result.current.handleSessionSelect(coldSession("s-1"));
      });
      expect(getSessionCalls.length).toBe(27);
    });

    it("loadEarlierMessages prepends the previous page via the before cursor", async () => {
      vi.mocked(invoke).mockImplementation(async (...callArgs: Parameters<typeof invoke>) => {
        const [cmd, args] = callArgs as [string, Record<string, unknown> | undefined];
        if (cmd === "get_session") {
          if (args?.before === 3) {
            return {
              id: "s-paged",
              display_transcript: JSON.stringify([
                { role: "user", content: "older-0" },
                { role: "user", content: "older-1" },
                { role: "user", content: "older-2" },
              ]),
              transcript_start: 0,
              transcript_total: 6,
            };
          }
          return {
            id: "s-paged",
            display_transcript: JSON.stringify([
              { role: "user", content: "tail-3" },
              { role: "agent", content: "tail-4" },
              { role: "agent", content: "tail-5" },
            ]),
            transcript_start: 3,
            transcript_total: 6,
          };
        }
        return undefined;
      });

      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSessionSelect(coldSession("s-paged"));
      });

      expect(result.current.messages.map((m) => m.content)).toEqual(["tail-3", "tail-4", "tail-5"]);
      expect(result.current.hasMoreHistory).toBe(true);

      await act(async () => {
        await result.current.loadEarlierMessages();
      });

      expect(invoke).toHaveBeenCalledWith("get_session", {
        sessionId: "s-paged",
        tail: 40,
        before: 3,
      });
      expect(result.current.messages.map((m) => m.content)).toEqual([
        "older-0",
        "older-1",
        "older-2",
        "tail-3",
        "tail-4",
        "tail-5",
      ]);
      expect(result.current.hasMoreHistory).toBe(false);
    });
  });

  describe("message orchestration", () => {
    it("invokes startStream with the correct provider, model, prompt, and sessionId when a valid model is selected", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "create_session") return { id: "backend-session" };
        return undefined;
      });

      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hello world");
      });

      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({
          provider: "openai",
          model: "gpt-4o",
          variant: null,
          prompt: "hello world",
          sessionId: "backend-session",
        })
      );
    });

    it("falls back to a local session and passes null sessionId on first send when create_session fails", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "list_sessions") return [];
        if (cmd === "create_session") throw new Error("backend down");
        return undefined;
      });

      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hello world");
      });

      expect(result.current.sessions).toHaveLength(1);
      expect(result.current.sessions[0]).toMatchObject({
        backendCreated: false,
      });
      expect(result.current.sessions[0]!.id).toMatch(/^s-/);
      expect(result.current.activeSessionId).toBe(result.current.sessions[0]!.id);
      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({
          prompt: "hello world",
          sessionId: null,
        })
      );
    });

    it("keeps the local session local-only on a subsequent send", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "list_sessions") return [];
        if (cmd === "create_session") throw new Error("backend down");
        return undefined;
      });

      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("first prompt");
      });

      const localSessionId = result.current.sessions[0]!.id;

      await act(async () => {
        await result.current.handleSend("second prompt");
      });

      expect(result.current.sessions).toHaveLength(1);
      expect(result.current.sessions[0]).toMatchObject({
        id: localSessionId,
        backendCreated: false,
      });
      expect(result.current.activeSessionId).toBe(localSessionId);
      const createSessionCalls = vi
        .mocked(invoke)
        .mock.calls.filter(([cmd]) => cmd === "create_session");
      expect(createSessionCalls).toHaveLength(1);
      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({
          prompt: "second prompt",
          sessionId: null,
        })
      );
    });

    it("routes a local-only run's stream events to its frontend session id", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "list_sessions") return [];
        if (cmd === "create_session") throw new Error("backend down");
        return undefined;
      });

      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hello world");
      });

      const localId = result.current.sessions[0]!.id;
      expect(localId).toMatch(/^s-/);
      expect(result.current.activeSessionId).toBe(localId);

      // The backend sessionId passed to complete_streaming is null, but
      // startStream also received runSessionId = the frontend Session.id —
      // observable here as the run's events routing to the focused session
      // instead of being treated as background (or attributed to null).
      const streamCall = vi.mocked(invoke).mock.calls.find(([cmd]) => cmd === "complete_streaming");
      const runId = (streamCall?.[1] as { runId?: string } | undefined)?.runId;
      expect(runId).toBeTruthy();

      await act(async () => {
        triggerEvent("llm-token", { runId, token: "local stream" });
      });

      expect(
        result.current.currentTurn?.blocks.some(
          (b) => b.kind === "text" && b.text === "local stream"
        )
      ).toBe(true);

      await act(async () => {
        triggerEvent("llm-done", { runId, response: "local reply" });
      });

      // The completion finalized onto the local session's transcript — the
      // visible view — not some other session or a null-session fallback.
      expect(result.current.messages.some((m) => m.content === "local reply")).toBe(true);
      expect(result.current.sessions[0]!.messages.some((m) => m.content === "local reply")).toBe(
        true
      );
    });

    it("sends the selected variant for same-slug model variants", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "create_session") return { id: "variant-backend-session" };
        return undefined;
      });

      const variantModels: ModelOption[] = [
        {
          id: "openai::gpt-5.2",
          name: "gpt-5.2",
          provider: "openai",
          model: "gpt-5.2",
          variant: null,
          configured: true,
          variants: [
            {
              id: "reasoning-high",
              name: "High reasoning",
              description: "More test-time reasoning",
            },
          ],
        },
      ];
      const { result } = renderSessionManager({
        models: variantModels,
        selectedModel: {
          provider: "openai",
          model: "gpt-5.2",
          variant: "reasoning-high",
        },
      });

      await act(async () => {
        await result.current.handleSend("think hard");
      });

      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({
          provider: "openai",
          model: "gpt-5.2",
          variant: "reasoning-high",
          prompt: "think hard",
          sessionId: "variant-backend-session",
        })
      );
      expect(result.current.sessions[0]).toMatchObject({
        provider: "openai",
        model: "gpt-5.2",
        variant: "reasoning-high",
      });
    });

    it("clears a missing model variant warning from the active session", async () => {
      const onModelVariantFallback = vi.fn();
      const variantModels: ModelOption[] = [
        {
          id: "openai::gpt-5.2",
          name: "gpt-5.2",
          provider: "openai",
          model: "gpt-5.2",
          configured: true,
          variants: [
            {
              id: "reasoning-high",
              name: "High reasoning",
              description: "More test-time reasoning",
            },
          ],
        },
      ];
      const { result } = renderSessionManager({
        models: variantModels,
        selectedModel: {
          provider: "openai",
          model: "gpt-5.2",
          variant: "missing-variant",
        },
        onModelVariantFallback,
      });

      await act(async () => {
        await result.current.handleSend("think hard");
      });

      expect(result.current.sessions[0]).toMatchObject({
        provider: "openai",
        model: "gpt-5.2",
        variant: "missing-variant",
      });

      act(() => {
        triggerEvent("llm-model-variant-warning", {
          kind: "missing",
          provider: "openai",
          model: "gpt-5.2",
          variant: "missing-variant",
          message: "using Default",
        });
      });

      expect(onModelVariantFallback).toHaveBeenCalledWith({
        kind: "missing",
        provider: "openai",
        model: "gpt-5.2",
        variant: "missing-variant",
        message: "using Default",
      });
      expect(result.current.sessions[0]!.variant).toBeNull();
    });

    it("invokes onError and does not call startStream when no model is selected", async () => {
      const onError = vi.fn();
      const { result } = renderSessionManager({
        selectedModel: null,
        onError,
      });

      await act(async () => {
        await result.current.handleSend("hello");
      });

      expect(onError).toHaveBeenCalledTimes(1);
      expect(onError.mock.calls[0]![0]).toMatch(/select an available model/i);
      expect(invoke).not.toHaveBeenCalledWith("complete_streaming", expect.anything());
    });

    it("invokes onError and does not call startStream when the selected model is not in the models list", async () => {
      const onError = vi.fn();
      const { result } = renderSessionManager({
        selectedModel: { provider: "openai", model: "gpt-99-not-listed" },
        onError,
      });

      await act(async () => {
        await result.current.handleSend("hello");
      });

      expect(onError).toHaveBeenCalledTimes(1);
      expect(invoke).not.toHaveBeenCalledWith("complete_streaming", expect.anything());
    });

    it("lets llm-error own structured backend send failures instead of local send error state", async () => {
      const backendError = { code: "PROVIDER_ERROR", message: "Completion failed: backend down" };
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "list_sessions") return [];
        if (cmd === "complete_streaming") throw backendError;
        return undefined;
      });
      const onError = vi.fn();
      const source = makeSession({ backendCreated: true });
      const { result } = renderSessionManager({ initialSessions: [source], onError });
      await act(async () => result.current.handleSessionSelect(source));

      await act(async () => {
        await result.current.handleSend("hello");
      });
      const streamCall = vi.mocked(invoke).mock.calls.find(([cmd]) => cmd === "complete_streaming");
      const runId = (streamCall?.[1] as { runId?: string } | undefined)?.runId;
      expect(runId).toBeTruthy();
      expect(
        onError.mock.calls.some(([message]) => String(message).includes("Failed to send"))
      ).toBe(false);

      await act(async () => {
        triggerEvent("llm-error", {
          runId,
          code: backendError.code,
          message: backendError.message,
        });
      });

      const errorRows = result.current.messages.filter((message) => message.error);
      expect(errorRows).toHaveLength(1);
      expect(errorRows[0].error).toBe(backendError.message);
      expect(result.current.status).toBe("error");
    });

    it("invokes onError and sets status to error when startStream throws", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "list_sessions") return [];
        if (cmd === "complete_streaming") throw new Error("network down");
        return undefined;
      });

      const onError = vi.fn();
      const { result } = renderSessionManager({
        onError,
      });

      await act(async () => {
        await result.current.handleSend("hello");
      });

      expect(onError).toHaveBeenCalled();
      expect(result.current.status).toBe("error");
    });
  });

  describe("status derivation", () => {
    it("initial status is 'idle' when no models are available", () => {
      const { result } = renderSessionManager({
        models: [],
        selectedModel: null,
      });

      expect(result.current.status).toBe("idle");
    });

    it("initial status is 'connected' when at least one model is available", () => {
      const { result } = renderSessionManager();

      expect(result.current.status).toBe("connected");
    });

    it("transitions to 'thinking' when handleSend is called", async () => {
      const { result } = renderSessionManager();

      expect(result.current.status).toBe("connected");

      await act(async () => {
        await result.current.handleSend("hello");
      });

      expect(result.current.status).toBe("thinking");
    });

    it("transitions to 'connected' when the onStatusChange callback receives 'connected' from useChatStream", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hello");
      });

      expect(result.current.status).toBe("thinking");

      act(() => {
        triggerEvent("llm-done", {
          response: "the assistant's final reply",
        });
      });

      expect(result.current.status).toBe("connected");
    });

    it("transitions to 'acting' when the onStatusChange callback receives 'acting' from useChatStream", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hello");
      });

      act(() => {
        triggerEvent<{ id: string; name: string; arguments?: unknown }>("llm-tool-call", {
          id: "tool-1",
          name: "read_file",
          arguments: { path: "x" },
        });
      });

      expect(result.current.status).toBe("acting");
    });

    it("transitions to 'error' when the onStatusChange callback receives 'error' from useChatStream", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hello");
      });

      act(() => {
        triggerEvent<{ code: string; message: string }>("llm-error", {
          code: "BOOM",
          message: "boom",
        });
      });

      expect(result.current.status).toBe("error");
    });

    it("appends the streamed assistant message to messages when llm-done fires", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hi");
      });

      act(() => {
        triggerEvent("llm-done", {
          response: "hello back",
          prompt_tokens: 42,
          response_tokens: 7,
          tool_calls: 2,
        });
      });

      const agentMessages = result.current.messages.filter((m) => m.role === "agent");
      expect(agentMessages).toHaveLength(1);
      expect(agentMessages[0]!.content).toBe("hello back");
    });

    it("creates a stable currentTurn from the first streamed token", async () => {
      const scheduledFrames: Map<number, () => void> = new Map();
      let frameHandles = 0;
      setFrameSchedulerForTest({
        schedule: (cb) => {
          const handle = ++frameHandles;
          scheduledFrames.set(handle, () => cb());
          return handle;
        },
        cancel: (handle) => {
          scheduledFrames.delete(handle);
        },
      });

      function flushFrames() {
        const pending = [...scheduledFrames.values()];
        scheduledFrames.clear();
        for (const cb of pending) cb();
      }

      try {
        const { result } = renderSessionManager();

        await act(async () => {
          await result.current.handleSend("hi");
        });

        expect(result.current.currentTurn).toBeNull();

        await act(async () => {
          triggerEvent<string>("llm-token", "hello");
          flushFrames();
        });

        const turnId = result.current.currentTurn?.id;
        expect(turnId).toMatch(/^turn-/);
        expect(result.current.currentTurn?.blocks).toEqual([
          { kind: "text", id: "text-0", text: "hello" },
        ]);

        await act(async () => {
          triggerEvent<string>("llm-token", " back");
          flushFrames();
        });

        expect(result.current.currentTurn?.id).toBe(turnId);
        expect(result.current.currentTurn?.blocks).toEqual([
          { kind: "text", id: "text-0", text: "hello back" },
        ]);
      } finally {
        setFrameSchedulerForTest(null);
      }
    });

    it("groups live text and tool blocks inside currentTurn and finalizes them into the assistant message", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hi");
      });

      act(() => {
        triggerEvent<string>("llm-token", "Before ");
      });

      act(() => {
        triggerEvent<{ id: string; name: string; arguments?: unknown }>("llm-tool-call", {
          id: "tool-1",
          name: "read_file",
          arguments: { path: "src/lib.rs" },
        });
      });

      const turnId = result.current.currentTurn?.id;
      expect(result.current.currentTurn?.blocks).toMatchObject([
        { kind: "text", text: "Before " },
        {
          kind: "tool",
          id: "tool-1",
          name: "read_file",
          status: "calling",
        },
      ]);

      act(() => {
        triggerEvent<{ id: string; name: string; result: string }>("llm-tool-result", {
          id: "tool-1",
          name: "read_file",
          result: "file contents",
        });
      });

      expect(result.current.currentTurn?.id).toBe(turnId);
      expect(result.current.currentTurn?.blocks[1]).toMatchObject({
        kind: "tool",
        status: "completed",
        result: "file contents",
      });

      act(() => {
        triggerEvent<string>("llm-token", "After.");
      });

      act(() => {
        triggerEvent<string>("llm-done", "Before After.");
      });

      const agentMessages = result.current.messages.filter((m) => m.role === "agent");
      expect(result.current.currentTurn).toBeNull();
      expect(agentMessages).toHaveLength(1);
      expect(agentMessages[0]).toMatchObject({
        id: turnId,
        content: "Before After.",
      });
      expect(agentMessages[0]).not.toHaveProperty("actionCards");
      expect(agentMessages[0]?.blocks).toMatchObject([
        { kind: "text", text: "Before " },
        {
          kind: "tool",
          id: "tool-1",
          name: "read_file",
          status: "completed",
          result: "file contents",
        },
        { kind: "text", text: "After." },
      ]);
    });

    it("warns and appends a completed tool block when an llm-tool-result arrives with no matching call", async () => {
      const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hi");
      });

      act(() => {
        triggerEvent<{ id: string; name: string; result: string }>("llm-tool-result", {
          id: "tool-orphan",
          name: "read_file",
          result: "orphan contents",
        });
      });

      expect(result.current.currentTurn?.blocks).toMatchObject([
        {
          kind: "tool",
          id: "tool-orphan",
          name: "read_file",
          status: "completed",
          result: "orphan contents",
        },
      ]);
      expect(warnSpy).toHaveBeenCalledWith(
        expect.stringContaining("llm-tool-result"),
        expect.objectContaining({ name: "read_file" })
      );
      warnSpy.mockRestore();
    });

    it("accumulates reasoning deltas and replaces them on the matching complete event", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hi");
      });

      act(() => {
        triggerEvent<{ id: string; text: string; phase: "delta" | "complete" }>("llm-reasoning", {
          id: "rs-1",
          text: "step ",
          phase: "delta",
        });
      });
      act(() => {
        triggerEvent<{ id: string; text: string; phase: "delta" | "complete" }>("llm-reasoning", {
          id: "rs-1",
          text: "by step",
          phase: "delta",
        });
      });
      expect(result.current.currentTurn?.blocks).toMatchObject([
        { kind: "reasoning", id: "rs-1", text: "step by step", phase: "delta" },
      ]);

      act(() => {
        triggerEvent<{ id: string; text: string; phase: "delta" | "complete" }>("llm-reasoning", {
          id: "rs-1",
          text: "authoritative text",
          phase: "complete",
        });
      });
      // A complete event replaces — not appends — the accumulated deltas.
      expect(result.current.currentTurn?.blocks).toMatchObject([
        { kind: "reasoning", id: "rs-1", text: "authoritative text", phase: "complete" },
      ]);
    });

    it("strips reasoning blocks when llm-done finalizes the live turn", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hi");
      });

      act(() => {
        triggerEvent<string>("llm-token", "Public answer. ");
      });
      act(() => {
        triggerEvent<{ id: string; text: string; phase: "delta" | "complete" }>("llm-reasoning", {
          id: "rs-1",
          text: "private thoughts",
          phase: "complete",
        });
      });
      expect(result.current.currentTurn?.blocks?.map((b) => b.kind)).toEqual(["text", "reasoning"]);

      act(() => {
        triggerEvent("llm-done", {
          response: "Public answer. ",
        });
      });

      const agentMessages = result.current.messages.filter((m) => m.role === "agent");
      expect(agentMessages).toHaveLength(1);
      // Reasoning must not be part of the persisted message.
      expect(agentMessages[0]?.content).toBe("Public answer. ");
      expect(agentMessages[0]?.blocks ?? []).toEqual([
        { kind: "text", id: "text-0", text: "Public answer. " },
      ]);
    });

    it("strips reasoning blocks when llm-error finalizes the live turn", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hi");
      });

      act(() => {
        triggerEvent<{ id: string; text: string; phase: "delta" | "complete" }>("llm-reasoning", {
          id: "rs-1",
          text: "do not persist me",
          phase: "delta",
        });
      });

      act(() => {
        triggerEvent<{ code: string; message: string }>("llm-error", {
          code: "BOOM",
          message: "boom",
        });
      });

      const agentMessages = result.current.messages.filter((m) => m.role === "agent");
      expect(agentMessages).toHaveLength(1);
      expect(agentMessages[0]?.error).toBe("boom");
      // Reasoning is ephemeral — even on error, it must not be persisted.
      expect(agentMessages[0]?.blocks ?? []).toEqual([]);
    });

    it("clears the live turn on errors while preserving tool blocks on the error message", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hi");
      });

      act(() => {
        triggerEvent<{ id: string; name: string; arguments?: unknown }>("llm-tool-call", {
          id: "tool-1",
          name: "read_file",
          arguments: { path: "src/lib.rs" },
        });
      });

      const turnId = result.current.currentTurn?.id;

      act(() => {
        triggerEvent<{ code: string; message: string }>("llm-error", {
          code: "BOOM",
          message: "boom",
        });
      });

      const agentMessages = result.current.messages.filter((m) => m.role === "agent");
      expect(result.current.status).toBe("error");
      expect(result.current.currentTurn).toBeNull();
      expect(agentMessages[0]).toMatchObject({
        id: turnId,
        content: "",
        error: "boom",
      });
      expect(agentMessages[0]).not.toHaveProperty("actionCards");
      expect(agentMessages[0]?.blocks).toMatchObject([
        {
          kind: "tool",
          id: "tool-1",
          name: "read_file",
          status: "cancelled",
        },
      ]);
    });
  });

  describe("session message sync", () => {
    it("persists streamed assistant messages into the active session after llm-done", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hi");
      });

      const created = result.current.sessions[0]!;
      expect(created.messages.map((m: Message) => m.role)).toEqual(["user"]);

      act(() => {
        triggerEvent("llm-done", {
          response: "hello back",
        });
      });

      const refreshed = result.current.sessions[0]!;
      expect(refreshed.messages.map((m: Message) => m.role)).toEqual(["user", "agent"]);
      expect(refreshed.messages[1]!.content).toBe("hello back");
    });

    it("accepts llm-done object payload while preserving action content", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hi");
      });

      act(() => {
        triggerEvent("llm-done", {
          response: "metadata-aware reply",
          prompt_tokens: 12,
          response_tokens: 3,
          tool_calls: 1,
        });
      });

      const agentMessages = result.current.messages.filter((m) => m.role === "agent");
      expect(agentMessages).toHaveLength(1);
      expect(agentMessages[0]!.content).toBe("metadata-aware reply");
      expect(result.current.status).toBe("connected");
    });
  });

  describe("cancelStream", () => {
    it("cancelStream stops the in-flight turn and frees the workspace switch path", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "create_session") return { id: "s-cancel-target" };
        if (cmd === "complete_streaming") return "run-1";
        if (cmd === "cancel_streaming") return undefined;
        if (cmd === "get_session") {
          return {
            id: "s-other",
            display_transcript: JSON.stringify([{ role: "user", content: "other workspace msg" }]),
            transcript_start: 0,
            transcript_total: 1,
          };
        }
        return undefined;
      });

      const { result } = renderSessionManager();

      // Start a stream so the manager enters the streaming state.
      await act(async () => {
        await result.current.handleSend("working");
      });
      expect(result.current.isStreaming).toBe(true);
      expect(result.current.activeSessionId).toBe("s-cancel-target");

      const streamCall = vi.mocked(invoke).mock.calls.find(([cmd]) => cmd === "complete_streaming");
      const runId = (streamCall?.[1] as { runId?: string } | undefined)?.runId;
      expect(runId).toBeTruthy();

      // Cancel the in-flight turn.
      await act(async () => {
        await result.current.cancelStream();
        triggerEvent("llm-cancelled", { runId });
      });

      expect(invoke).toHaveBeenCalledWith("cancel_streaming", {
        sessionId: "s-cancel-target",
        runId,
      });
      // Streaming is cleared; status returns to connected.
      expect(result.current.isStreaming).toBe(false);

      // The cancelled turn is finalized as an agent message in the original
      // session, not a new one.
      const originalMessages = result.current.messages;
      expect(originalMessages.some((m) => m.role === "agent")).toBe(true);

      // A session select is now honored (the streaming gate has passed).
      const otherSession = makeSession({
        id: "s-other",
        title: "Other session",
        messages: [],
        backendCreated: true,
      });
      await act(async () => {
        await result.current.handleSessionSelect(otherSession);
      });

      expect(result.current.activeSessionId).toBe("s-other");
      // The new session's messages replaced the cancelled session's view.
      expect(result.current.messages).not.toBe(originalMessages);
      expect(result.current.messages.map((m) => m.content)).toEqual(["other workspace msg"]);
    });
  });

  describe("streaming lifecycle races", () => {
    it("workspace switch mid-stream resets the view but preserves the background turn", async () => {
      // Control plane: workspace switches no longer block on streams. The
      // view resets immediately while the in-flight turn is stashed per
      // session so switching back restores it lossless.
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "create_session") return { id: "backend-stream" };
        return undefined;
      });

      let activeWorkspaceId = "ws-a";
      const { result, rerender } = renderHook(() => {
        const [sessions, setSessions] = useState<Session[]>([]);
        return useSessionManager({
          models: SAMPLE_MODELS,
          selectedModel: { provider: "openai", model: "gpt-4o" },
          sessions,
          onSessionsChange: setSessions,
          activeWorkspaceId,
        });
      });

      await act(async () => {
        await result.current.handleSend("streaming prompt");
      });

      const originalSessionId = result.current.activeSessionId;
      expect(originalSessionId).toBe("backend-stream");

      await act(async () => {
        triggerEvent<string>("llm-token", "live token");
      });

      expect(result.current.status).toBe("thinking");
      expect(result.current.isStreaming).toBe(true);
      expect(result.current.currentTurn).not.toBeNull();
      const streamedTurnId = result.current.currentTurn!.id;

      // Workspace switch resets the view immediately; the live turn is
      // stashed per session instead of staying bound to the view.
      act(() => {
        activeWorkspaceId = "ws-b";
        rerender();
      });

      expect(result.current.activeSessionId).toBeNull();
      expect(result.current.messages).toEqual([]);
      expect(result.current.currentTurn).toBeNull();
      expect(result.current.isStreaming).toBe(false);
      expect(result.current.liveTurnsBySession[originalSessionId!]?.blocks).toEqual([
        { kind: "text", id: "text-0", text: "live token" },
      ]);
      expect(result.current.streamingSessionIds).toContain(originalSessionId);

      // Completion routes to the background session record even though the
      // view moved on.
      act(() => {
        triggerEvent("llm-done", { response: "live token" });
      });

      expect(result.current.currentTurn).toBeNull();
      const originalSession = result.current.sessions.find((s) => s.id === originalSessionId);
      expect(originalSession?.messages.map((m) => m.role)).toEqual(["user", "agent"]);
      expect(originalSession?.messages[1]?.id).toBe(streamedTurnId);
      expect(result.current.activeSessionId).toBeNull();
      expect(result.current.messages).toEqual([]);
    });
  });

  describe("attention tracking", () => {
    beforeEach(() => {
      vi.mocked(invoke).mockImplementation(async (cmd: string) => {
        if (cmd === "create_session") return { id: "backend-stream" };
        return undefined;
      });
    });

    it("marks a reply that lands in the background unread until its session is opened", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("streaming prompt");
      });
      act(() => {
        result.current.handleNewSession();
      });
      act(() => {
        triggerEvent("llm-done", { response: "background reply" });
      });

      expect(result.current.unreadSessionIds).toEqual(["backend-stream"]);
      const finished = result.current.sessions.find((s) => s.id === "backend-stream");
      expect(finished?.messages.map((m) => m.content)).toEqual([
        "streaming prompt",
        "background reply",
      ]);

      await act(async () => {
        await result.current.handleSessionSelect(finished!);
      });

      expect(result.current.activeSessionId).toBe("backend-stream");
      expect(result.current.unreadSessionIds).toEqual([]);
    });

    it("does not mark a reply in the focused session unread", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("hello");
      });
      act(() => {
        triggerEvent("llm-done", { response: "reply" });
      });

      expect(result.current.messages.some((m) => m.content === "reply")).toBe(true);
      expect(result.current.unreadSessionIds).toEqual([]);
    });

    it("records when each run started and clears it when the run ends", async () => {
      const now = vi.spyOn(Date, "now").mockReturnValue(1_000);
      try {
        const { result } = renderSessionManager();

        await act(async () => {
          await result.current.handleSend("streaming prompt");
        });
        expect(result.current.runStartedAtBySession).toEqual({ "backend-stream": 1_000 });

        now.mockReturnValue(5_000);
        act(() => {
          triggerEvent<string>("llm-token", "live token");
        });
        expect(result.current.runStartedAtBySession).toEqual({ "backend-stream": 1_000 });

        act(() => {
          triggerEvent("llm-done", { response: "done" });
        });
        expect(result.current.runStartedAtBySession).toEqual({});
      } finally {
        now.mockRestore();
      }
    });

    it("keeps a running session's live turn when starting a new session", async () => {
      const { result } = renderSessionManager();

      await act(async () => {
        await result.current.handleSend("streaming prompt");
      });
      await act(async () => {
        triggerEvent<string>("llm-token", "live token");
      });

      act(() => {
        result.current.handleNewSession();
      });

      expect(result.current.activeSessionId).toBeNull();
      expect(result.current.messages).toEqual([]);
      expect(result.current.currentTurn).toBeNull();
      // The draft is free to send while the other session keeps running.
      expect(result.current.isStreaming).toBe(false);
      expect(result.current.streamingSessionIds).toContain("backend-stream");
      expect(result.current.liveTurnsBySession["backend-stream"]?.blocks).toEqual([
        { kind: "text", id: "text-0", text: "live token" },
      ]);
    });
  });
});
