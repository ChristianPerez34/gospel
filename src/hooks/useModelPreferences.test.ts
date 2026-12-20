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
    mockPreferences(null);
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

  it("persists preferences to the app config store", async () => {
    const { result } = renderHook(() => useModelPreferences());

    act(() => result.current.onToggleFavorite("anthropic::claude-sonnet-4"));
    act(() => result.current.onToggleHidden("openai::gpt-5.5"));

    await waitFor(() =>
      expect(savedPreferences()).toEqual({
        favorites: ["anthropic::claude-sonnet-4"],
        hidden: ["openai::gpt-5.5"],
      })
    );
  });

  it("does not migrate after a failed read and retries the read before an edit", async () => {
    store.set(LEGACY_STORAGE_KEY, JSON.stringify({ favorites: ["legacy"], hidden: [] }));
    mockPreferences(JSON.stringify({ favorites: ["saved"], hidden: [] }));
    invokeMock.mockRejectedValueOnce(new Error("offline"));
    const { result } = renderHook(() => useModelPreferences());
    await act(async () => {});
    expect(savedPreferences()).toBeUndefined();
    await act(async () => result.current.onToggleHidden("new"));
    expect(savedPreferences()).toEqual({ favorites: ["saved"], hidden: ["new"] });
  });

  it("merges early edits with the saved snapshot and waits for each write", async () => {
    let load!: () => void;
    let finish!: () => void;
    const writes: string[] = [];
    invokeMock.mockImplementation(async (command, args) => {
      if (command === "get_model_preferences")
        return new Promise((resolve) => {
          load = () => resolve(JSON.stringify({ favorites: ["saved"], hidden: [] }));
        });
      writes.push((args as { value: string }).value);
      if (writes.length === 1)
        return new Promise((resolve) => {
          finish = () => resolve(undefined);
        });
    });
    const { result } = renderHook(() => useModelPreferences());
    await act(async () => result.current.onToggleFavorite("new"));
    expect(writes).toHaveLength(0);
    await act(async () => load());
    expect([...result.current.favorites]).toEqual(["saved", "new"]);
    await act(async () => result.current.onToggleHidden("hide"));
    expect(writes).toHaveLength(1);
    await act(async () => finish());
    expect(writes.map((raw) => JSON.parse(raw))).toEqual([
      { favorites: ["saved", "new"], hidden: [] },
      { favorites: ["saved", "new"], hidden: ["hide"] },
    ]);
    expect([...result.current.favorites]).toEqual(["saved", "new"]);
  });

  it("retries an inaccessible legacy store before writing an empty baseline", async () => {
    store.set(LEGACY_STORAGE_KEY, JSON.stringify({ favorites: ["legacy"], hidden: [] }));
    vi.spyOn(window.localStorage, "getItem").mockImplementationOnce(() => {
      throw new Error("unavailable");
    });
    const onError = vi.fn();
    const { result } = renderHook(() => useModelPreferences(onError));
    await waitFor(() => expect(onError).toHaveBeenCalledWith("Failed to load model preferences."));
    expect(savedPreferences()).toBeUndefined();
    await act(async () => result.current.onToggleHidden("new"));
    expect(savedPreferences()).toEqual({ favorites: ["legacy"], hidden: ["new"] });
  });

  it("does not replace unreadable preferences with legacy data or a partial edit", async () => {
    store.set(LEGACY_STORAGE_KEY, JSON.stringify({ favorites: ["legacy"], hidden: [] }));
    mockPreferences("broken");
    const { result } = renderHook(() => useModelPreferences());
    await act(async () => result.current.onToggleFavorite("new"));
    expect(savedPreferences()).toBeUndefined();
    expect(result.current.favorites.size).toBe(0);
  });

  it("rebases a queued edit after a failed write without retrying the rejected change", async () => {
    mockPreferences(JSON.stringify({ favorites: ["saved"], hidden: [] }));
    const onError = vi.fn();
    const { result } = renderHook(() => useModelPreferences(onError));
    await waitFor(() => expect(result.current.favorites.has("saved")).toBe(true));
    invokeMock.mockRejectedValueOnce(new Error("write failed"));
    await act(async () => {
      result.current.onToggleFavorite("rejected");
      result.current.onToggleHidden("keep");
    });
    expect(onError).toHaveBeenCalledWith("Failed to save model preferences.");
    expect(savedPreferences()).toEqual({ favorites: ["saved"], hidden: ["keep"] });
    expect([...result.current.favorites]).toEqual(["saved"]);
    expect([...result.current.hidden]).toEqual(["keep"]);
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
