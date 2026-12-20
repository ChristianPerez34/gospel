import { invoke } from "@tauri-apps/api/core";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { McpServer } from "../types";
import { McpSettingsPanel } from "./McpSettingsPanel";

const mockInvoke = vi.mocked(invoke);

function sampleServer(overrides: Partial<McpServer> = {}): McpServer {
  return {
    id: "mcp-http-1",
    kind: "custom",
    displayName: "api.mobbin.com",
    enabled: true,
    trusted: true,
    safetyClass: "read_only",
    scope: "main_and_exploration",
    transport: "http",
    url: "https://api.mobbin.com/mcp",
    args: [],
    env: [],
    headers: [],
    secretEnvKeys: [],
    secretHeaderKeys: [],
    missingSecretEnvKeys: [],
    missingSecretHeaderKeys: [],
    authStatus: "required",
    readiness: "awaiting_first_connection",
    health: "auth_required",
    inventory: [],
    lastErrorSummary: "Sign-in required.",
    createdAt: "2026-08-16T00:00:00Z",
    updatedAt: "2026-08-16T00:00:00Z",
    ...overrides,
  };
}

describe("McpSettingsPanel", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  it("cannot apply the previous file after changing paths or failing a new preview", async () => {
    mockInvoke.mockImplementation(async (cmd, args) => {
      if (cmd === "list_mcp_servers") return [];
      if (cmd === "preview_import_mcp_servers") {
        const { sourcePath } = args as { sourcePath: string };
        if (sourcePath === "broken.json") throw new Error("bad config");
        return {
          sourcePath,
          token: "first",
          warnings: [],
          servers: [
            { name: "docs", externalId: "docs", proposed: {}, fieldDiffs: [], warnings: [] },
          ],
        };
      }
    });
    render(<McpSettingsPanel />);
    const path = screen.getByLabelText("MCP config import path");
    await waitFor(() => expect((path as HTMLInputElement).disabled).toBe(false));
    fireEvent.change(path, { target: { value: "first.json" } });
    fireEvent.click(screen.getByRole("button", { name: "Preview" }));
    fireEvent.click(await screen.findByLabelText("Select docs"));
    fireEvent.change(path, { target: { value: "broken.json" } });
    expect(screen.queryByRole("button", { name: "Apply" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Preview" }));
    await screen.findByText(/bad config/);
    expect(screen.queryByRole("button", { name: "Apply" })).toBeNull();
  });

  it("does not duplicate 'sign-in required' when server needs authentication", async () => {
    const server = sampleServer();
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_mcp_servers") return [server];
      return undefined;
    });

    render(<McpSettingsPanel />);

    await waitFor(() => {
      expect(screen.getByText("api.mobbin.com")).toBeTruthy();
    });

    expect(screen.getByText("sign-in required")).toBeTruthy();
    expect(screen.queryByText("Sign-in required.")).toBeNull();
    expect(screen.getByRole("button", { name: /sign in/i })).toBeTruthy();
  });

  it("keeps a distinct error summary for a server that needs authentication", async () => {
    const server = sampleServer({ lastErrorSummary: "Token refresh failed" });
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_mcp_servers") return [server];
      return undefined;
    });

    render(<McpSettingsPanel />);

    await waitFor(() => {
      expect(screen.getByText("Token refresh failed")).toBeTruthy();
    });
    expect(screen.getByText("sign-in required")).toBeTruthy();
  });

  it("displays non-auth error summary when connection fails for other reasons", async () => {
    const server = sampleServer({
      health: "not_connected",
      authStatus: "none",
      lastErrorSummary: "Connection timed out",
    });
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_mcp_servers") return [server];
      return undefined;
    });

    render(<McpSettingsPanel />);

    await waitFor(() => {
      expect(screen.getByText("Connection timed out")).toBeTruthy();
    });
  });

  it("adds the Playwright bridge preset through the normal add flow", async () => {
    mockInvoke.mockImplementation(async (cmd, args) => {
      if (cmd === "list_mcp_servers") return [];
      if (cmd === "create_mcp_server") {
        const request = (args as Record<string, unknown> | undefined)?.request as {
          displayName: string;
        };
        return sampleServer({ id: "preset-1", displayName: request.displayName });
      }
      if (cmd === "trust_mcp_server" || cmd === "set_mcp_server_enabled") {
        return sampleServer({ id: "preset-1", displayName: "Playwright browser" });
      }
      return undefined;
    });

    render(<McpSettingsPanel />);

    const add = await screen.findByRole("button", { name: /add real browser via playwright/i });
    add.click();

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "create_mcp_server",
        expect.objectContaining({
          request: expect.objectContaining({
            displayName: "Playwright browser",
            command: "npx",
          }),
        })
      );
    });
  });

  it("marks a preset as added when its server already exists", async () => {
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_mcp_servers") {
        return [sampleServer({ id: "preset-1", displayName: "Playwright browser" })];
      }
      return undefined;
    });

    render(<McpSettingsPanel />);

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: /real browser via playwright added/i })
      ).toBeTruthy();
    });
  });
});
