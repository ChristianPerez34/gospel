import { invoke } from "@tauri-apps/api/core";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  type AvailableModel,
  defaultStartupModel,
  getWorkspaceLastModel,
  type ModelAvailabilitySnapshot,
  resolveWorkspaceLastModel,
  saveWorkspaceLastModel,
  useModelAvailability,
} from "./useModelAvailability";

function modelAvailability(credentialed: boolean): ModelAvailabilitySnapshot {
  return {
    providers: [
      {
        provider: "opencode_go",
        display_name: "OpenCode Go",
        auth_type: "api_key",
        credentialed,
        visible: credentialed,
        model_fetch_status: credentialed ? "loaded" : "not_credentialed",
        model_count: credentialed ? 1 : 0,
      },
    ],
    available_models: credentialed ? [{ provider: "opencode_go", model: "glm-5.3" }] : [],
    empty_reason: credentialed ? null : "no_credentialed_providers",
    warnings: [],
  };
}

describe("defaultStartupModel", () => {
  it("prefers the ChatGPT subscription gpt-5.6-sol model on startup", () => {
    const models: AvailableModel[] = [
      { provider: "openai", model: "gpt-5.5" },
      { provider: "chatgpt", model: "gpt-5.3-codex-spark" },
      { provider: "chatgpt", model: "gpt-5.6-sol" },
    ];

    expect(defaultStartupModel(models)).toEqual({
      provider: "chatgpt",
      model: "gpt-5.6-sol",
    });
  });

  it("falls back to the first available model when gpt-5.6-sol is unavailable", () => {
    const models: AvailableModel[] = [
      { provider: "anthropic", model: "claude-sonnet-4-5" },
      { provider: "openai", model: "gpt-5.5" },
    ];

    expect(defaultStartupModel(models)).toBe(models[0]);
  });

  it("returns undefined when no models are available", () => {
    expect(defaultStartupModel([])).toBeUndefined();
  });
});

describe("useModelAvailability", () => {
  beforeEach(() => vi.mocked(invoke).mockReset());
  afterEach(() => cleanup());

  it("uses the registered provider display name without changing model identity", async () => {
    vi.mocked(invoke).mockResolvedValue(modelAvailability(true));

    const { result } = renderHook(() => useModelAvailability());

    await waitFor(() =>
      expect(result.current.models[0]).toMatchObject({
        id: "opencode_go::glm-5.3",
        provider: "opencode_go",
        providerLabel: "OpenCode Go",
      })
    );
    expect(result.current.selectedModel?.provider).toBe("opencode_go");
  });

  it("marks custom providers from the availability snapshot", async () => {
    vi.mocked(invoke).mockResolvedValue({
      providers: [
        {
          provider: "custom_abc",
          display_name: "Local",
          auth_type: "api_key",
          is_custom: true,
          credentialed: true,
          visible: true,
          model_fetch_status: "loaded",
          model_count: 1,
        },
      ],
      available_models: [{ provider: "custom_abc", model: "llama-3" }],
      empty_reason: null,
      warnings: [],
    });

    const { result } = renderHook(() => useModelAvailability());

    await waitFor(() => expect(result.current.providers[0]?.isCustom).toBe(true));
    expect(result.current.providers[0]?.name).toBe("Local");
  });

  it("reloads the latest provider settings once even when the active sync rejects", async () => {
    vi.mocked(invoke).mockResolvedValue(modelAvailability(false));
    const { result } = renderHook(() => useModelAvailability());
    await waitFor(() => expect(result.current.providers[0]?.credentialed).toBe(false));
    let fail!: () => void;
    vi.mocked(invoke)
      .mockImplementationOnce(
        () =>
          new Promise((_, reject) => {
            fail = () => reject(new Error("Sync failed"));
          })
      )
      .mockResolvedValue(modelAvailability(true));
    await act(async () => {
      const refresh = result.current.refreshModelAvailability;
      const requests = [refresh(true), refresh(true), refresh(), refresh()];
      expect(invoke).toHaveBeenCalledTimes(2);
      fail();
      await Promise.all(requests);
    });
    expect(invoke).toHaveBeenCalledTimes(3);
    expect(result.current.isRefreshingModels).toBe(false);
    expect(result.current.selectedModel?.model).toBe("glm-5.3");
  });

  it("does not let an older startup snapshot undo a saved provider", async () => {
    const pending: Array<(snapshot: ModelAvailabilitySnapshot) => void> = [];
    vi.mocked(invoke).mockImplementation((command: string) => {
      if (command === "get_model_availability") {
        return new Promise<ModelAvailabilitySnapshot>((resolve) => pending.push(resolve));
      }
      return Promise.resolve(undefined);
    });

    const { result } = renderHook(() => useModelAvailability());
    await waitFor(() => expect(pending).toHaveLength(1));

    act(() => {
      result.current.setProviders([
        {
          id: "opencode_go",
          name: "OpenCode Go",
          authType: "api_key",
          credentialed: true,
          visible: true,
          modelFetchStatus: "loaded",
          modelCount: 1,
          apiKey: "",
          enabled: true,
          status: "success",
          testMessage: "Key saved",
        },
      ]);
      void result.current.refreshModelAvailability();
    });
    await waitFor(() => expect(pending).toHaveLength(2));

    await act(async () => pending[1](modelAvailability(true)));
    await waitFor(() => expect(result.current.providers[0]?.credentialed).toBe(true));

    await act(async () => pending[0](modelAvailability(false)));

    expect(result.current.providers[0]).toMatchObject({
      credentialed: true,
      visible: true,
      status: "success",
      testMessage: "Key saved",
    });
  });
});

describe("workspace last model", () => {
  beforeEach(() => {
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => store.set(key, value),
      removeItem: (key: string) => store.delete(key),
      clear: () => store.clear(),
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("returns null when no model was remembered for the workspace", () => {
    expect(getWorkspaceLastModel("ws-1")).toBeNull();
  });

  it("ignores non-object, empty, prototype, and extra fields from localStorage", () => {
    window.localStorage.setItem("gospel.workspaceLastModel", JSON.stringify([]));
    expect(getWorkspaceLastModel("0")).toBeNull();
    expect(getWorkspaceLastModel("toString")).toBeNull();

    window.localStorage.setItem(
      "gospel.workspaceLastModel",
      JSON.stringify({
        "ws-empty": { provider: "", model: "gpt-4o", variant: null },
        "ws-extra": { provider: "openai", model: "gpt-4o", variant: null, extra: "drop-me" },
      })
    );
    expect(getWorkspaceLastModel("ws-empty")).toBeNull();
    expect(getWorkspaceLastModel("ws-extra")).toEqual({
      provider: "openai",
      model: "gpt-4o",
      variant: null,
    });
  });

  it("round-trips the last model per workspace", () => {
    saveWorkspaceLastModel("ws-1", { provider: "openai", model: "gpt-4o", variant: null });
    saveWorkspaceLastModel("ws-2", { provider: "anthropic", model: "claude", variant: "v1" });

    expect(getWorkspaceLastModel("ws-1")).toEqual({
      provider: "openai",
      model: "gpt-4o",
      variant: null,
    });
    expect(getWorkspaceLastModel("ws-2")).toEqual({
      provider: "anthropic",
      model: "claude",
      variant: "v1",
    });
  });

  it("ignores a remembered model that is no longer available", () => {
    const available: AvailableModel[] = [{ provider: "openai", model: "gpt-4o" }];

    expect(
      resolveWorkspaceLastModel({ provider: "openai", model: "gone", variant: null }, available)
    ).toBeNull();
  });

  it("ignores a remembered model whose provider is no longer configured", () => {
    const available: AvailableModel[] = [{ provider: "openai", model: "gpt-4o" }];
    const unconfigured = [{ provider: "openai", model: "gpt-4o", configured: false }];

    expect(
      resolveWorkspaceLastModel(
        { provider: "openai", model: "gpt-4o", variant: null },
        unconfigured
      )
    ).toBeNull();
    expect(
      resolveWorkspaceLastModel({ provider: "openai", model: "gpt-4o", variant: null }, available)
    ).toEqual({ provider: "openai", model: "gpt-4o", variant: null });
  });

  it("matches providers case-insensitively and drops unknown or deprecated variants", () => {
    const available: AvailableModel[] = [
      {
        provider: "openai",
        model: "gpt-4o",
        variants: [
          { id: "v1", name: "V1", description: "" },
          { id: "v-old", name: "Legacy", description: "", deprecated: true },
        ],
      },
    ];

    expect(
      resolveWorkspaceLastModel(
        { provider: "OpenAI", model: "gpt-4o", variant: "missing" },
        available
      )
    ).toEqual({ provider: "openai", model: "gpt-4o", variant: null });
    expect(
      resolveWorkspaceLastModel(
        { provider: "OpenAI", model: "gpt-4o", variant: "v-old" },
        available
      )
    ).toEqual({ provider: "openai", model: "gpt-4o", variant: null });
    expect(
      resolveWorkspaceLastModel({ provider: "OpenAI", model: "gpt-4o", variant: "v1" }, available)
    ).toEqual({ provider: "openai", model: "gpt-4o", variant: "v1" });
  });
});
