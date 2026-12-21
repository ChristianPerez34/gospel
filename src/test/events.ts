import { listen } from "@tauri-apps/api/event";
import { vi } from "vitest";

// Install in beforeEach so late cleanup cannot unregister the next test's listeners.
export function captureEvents() {
  type Handler = (event: { payload: unknown }) => void;
  const listeners = new Map<string, Set<Handler>>();
  const unlisteners: Array<ReturnType<typeof vi.fn>> = [];
  vi.mocked(listen).mockImplementation(async (name, callback) => {
    const handlers = listeners.get(name) ?? new Set<Handler>();
    listeners.set(name, handlers);
    const handler: Handler = (event) => (callback as Handler)(event);
    handlers.add(handler);
    const unlisten = vi.fn(() => {
      handlers.delete(handler);
    });
    unlisteners.push(unlisten);
    return unlisten;
  });

  function triggerEvent<T>(name: string, payload: T) {
    for (const handler of listeners.get(name) ?? []) handler({ payload });
  }

  return { triggerEvent, unlisteners };
}
