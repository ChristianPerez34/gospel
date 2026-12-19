import { invoke } from "@tauri-apps/api/core";
import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useModelPreferences } from "./useModelPreferences";

const LEGACY_STORAGE_KEY = "gospel.modelPreferences";
const invokeMock = vi.mocked(invoke);

function mockPreferences(value: string | null) {
  invokeMock.mockImplementation(async (command: string) =>
    command === "get_model_preferences" ? value : undefined
  );
}

function savedPreferences(): unknown {
  const calls = invokeMock.mock.calls.filter(([command]) => command === "set_model_preferences");
  const last = calls[calls.length - 1];
  return last ? JSON.parse((last[1] as { value: string }).value) : undefined;
}

// happy-dom does not ship localStorage; stub a minimal in-memory version.
function stubLocalStorage() {
  const store = new Map<string, string>();
  Object.defineProperty(window, "localStorage", {
    value: {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => {
        store.set(key, value);
      },
      removeItem: (key: string) => {
        store.delete(key);
      },
      clear: () => store.clear(),
    },
    writable: true,
    configurable: true,
  });
  return store;
}

describe("useModelPreferences", () => {
  let store: Map<string, string>;

  beforeEach(() => {
    store = stubLocalStorage();
  });

  it("starts with empty favorites and hidden sets", () => {
    const { result } = renderHook(() => useModelPreferences());

    expect(result.current.favorites.size).toBe(0);
    expect(result.current.hidden.size).toBe(0);
  });

  it("toggles a model in and out of favorites", () => {
    const { result } = renderHook(() => useModelPreferences());

    act(() => result.current.onToggleFavorite("openai::gpt-5.5"));
    expect(result.current.favorites.has("openai::gpt-5.5")).toBe(true);

    act(() => result.current.onToggleFavorite("openai::gpt-5.5"));
    expect(result.current.favorites.has("openai::gpt-5.5")).toBe(false);
  });

  it("toggles a model in and out of hidden", () => {
    const { result } = renderHook(() => useModelPreferences());

    act(() => result.current.onToggleHidden("openai::gpt-5.5"));
    expect(result.current.hidden.has("openai::gpt-5.5")).toBe(true);

    act(() => result.current.onToggleHidden("openai::gpt-5.5"));
    expect(result.current.hidden.has("openai::gpt-5.5")).toBe(false);
  });

  it("persists preferences to the app config store", () => {
    const { result } = renderHook(() => useModelPreferences());

    act(() => result.current.onToggleFavorite("anthropic::claude-sonnet-4"));
    act(() => result.current.onToggleHidden("openai::gpt-5.5"));

    expect(savedPreferences()).toEqual({
      favorites: ["anthropic::claude-sonnet-4"],
      hidden: ["openai::gpt-5.5"],
    });
  });

  it("rehydrates preferences from the app config store", async () => {
    mockPreferences(JSON.stringify({ favorites: ["openai::gpt-5.5"], hidden: ["openai::gpt-4"] }));

    const { result } = renderHook(() => useModelPreferences());

    await waitFor(() => expect(result.current.favorites.has("openai::gpt-5.5")).toBe(true));
    expect(result.current.hidden.has("openai::gpt-4")).toBe(true);
  });

  it("migrates legacy localStorage preferences into the app config store", async () => {
    store.set(
      LEGACY_STORAGE_KEY,
      JSON.stringify({ favorites: ["openai::gpt-5.5"], hidden: ["openai::gpt-4"] })
    );

    const { result } = renderHook(() => useModelPreferences());

    await waitFor(() => expect(result.current.favorites.has("openai::gpt-5.5")).toBe(true));
    expect(result.current.hidden.has("openai::gpt-4")).toBe(true);
    expect(savedPreferences()).toEqual({
      favorites: ["openai::gpt-5.5"],
      hidden: ["openai::gpt-4"],
    });
  });

  it("does not resurrect legacy preferences once the store has a value", async () => {
    mockPreferences(JSON.stringify({ favorites: [], hidden: [] }));
    store.set(LEGACY_STORAGE_KEY, JSON.stringify({ favorites: ["openai::gpt-5.5"], hidden: [] }));

    const { result } = renderHook(() => useModelPreferences());

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("get_model_preferences"));
    expect(result.current.favorites.size).toBe(0);
    expect(savedPreferences()).toBeUndefined();
  });

  it("ignores corrupt stored values", async () => {
    mockPreferences("not-json");
    store.set(LEGACY_STORAGE_KEY, "not-json");

    const { result } = renderHook(() => useModelPreferences());

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("get_model_preferences"));
    expect(result.current.favorites.size).toBe(0);
    expect(result.current.hidden.size).toBe(0);
  });
});
