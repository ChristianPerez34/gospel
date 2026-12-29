import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, vi } from "vitest";

// Shim vi.mocked for environments where it is missing
if (typeof vi !== "undefined" && !vi.mocked) {
  Reflect.set(vi, "mocked", <T>(fn: T): T => fn);
}

vi.mock("@tauri-apps/api/core", () => ({
  isTauri: vi.fn(() => true),
  invoke: vi.fn().mockResolvedValue(undefined),
  Channel: class {
    onmessage: ((message: never) => void) | null = null;
  },
}));

vi.mock("@tauri-apps/api/event", () => ({
  emit: vi.fn().mockResolvedValue(undefined),
  listen: vi.fn().mockResolvedValue(() => {}),
}));

vi.mock("@tauri-apps/api/path", () => ({
  normalize: vi.fn(async (path: string) => path),
  resolve: vi.fn(async (...parts: string[]) => parts.join("/").replace(/\/+/g, "/")),
}));

vi.mock("@tauri-apps/plugin-opener", () => ({
  openUrl: vi.fn().mockResolvedValue(undefined),
  openPath: vi.fn().mockResolvedValue(undefined),
}));

beforeEach(() => {
  vi.clearAllMocks();
  mockIPC(() => undefined);
});

afterEach(() => {
  clearMocks();
  vi.restoreAllMocks();
});
