import { invoke } from "@tauri-apps/api/core";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { deferred } from "../test/deferred";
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

  const sourceLabel = "Paste server URL, command, or JSON config";
  const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
  const paste = (value: string) =>
    fireEvent.change(screen.getByLabelText(sourceLabel), { target: { value } });

  async function startConnection() {
    const pending = deferred<void>();
    const server = sampleServer();
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "list_mcp_servers") return [];
      if (cmd === "create_mcp_server") return sampleServer({ enabled: false, trusted: false });
      if (cmd === "trust_mcp_server") return sampleServer({ enabled: false });
      if (cmd === "set_mcp_server_enabled") {
        await pending.promise;
      }
      return server;
    });
    await act(async () => render(<McpSettingsPanel />));
    click("Add");
    paste(server.url!);
    await act(async () => click("Add and connect"));
    expect(mockInvoke).toHaveBeenCalledWith("set_mcp_server_enabled", expect.anything());
    return () => act(async () => pending.resolve());
  }

  it("closes an unchanged draft after connecting", async () => {
    const finish = await startConnection();
    await finish();
    expect(screen.queryByLabelText(sourceLabel)).toBeNull();
  });

  it("keeps a new draft when the previous connection finishes", async () => {
    const finish = await startConnection();
    click("Add");
    const url = "https://next.example/mcp";
    paste(url);
    await finish();
    expect((screen.getByLabelText(sourceLabel) as HTMLTextAreaElement).value).toBe(url);
    expect(screen.getByRole("button", { name: "Add and connect" })).toBeDefined();
  });

  it("saves edits typed during connection against the created server", async () => {
    const finish = await startConnection();
    const url = "https://changed.example/mcp";
    paste(url);
    await finish();
    await act(async () => click("Save and reconnect"));
    expect(mockInvoke).toHaveBeenLastCalledWith("update_mcp_server", {
      id: sampleServer().id,
      request: expect.objectContaining({ url }),
    });
    expect(screen.queryByLabelText(sourceLabel)).toBeNull();
  });

  it.each([
    "trust_mcp_server",
    "set_mcp_server_enabled",
  ])("retries after %s fails without duplicating the server", async (failure) => {
    const created = sampleServer({ enabled: false, trusted: false });
    let failed = false;
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "list_mcp_servers") return [];
      if (cmd === failure && !failed) {
        failed = true;
        throw new Error("connection failed");
      }
      if (cmd === "trust_mcp_server") return sampleServer({ enabled: false });
      if (cmd === "set_mcp_server_enabled") return sampleServer();
      return created;
    });
    await act(async () => render(<McpSettingsPanel />));
    click("Add");
    paste(created.url!);
    await act(async () => click("Add and connect"));
    expect(screen.getByText(/connection failed/)).toBeDefined();
    expect((screen.getByLabelText(sourceLabel) as HTMLTextAreaElement).value).toBe(created.url);
    const url = "https://corrected.example/mcp";
    paste(url);
    await act(async () => click("Approve and connect"));
    expect(mockInvoke.mock.calls.slice(-3)).toEqual([
      ["update_mcp_server", { id: created.id, request: expect.objectContaining({ url }) }],
      ["trust_mcp_server", { id: created.id }],
      ["set_mcp_server_enabled", { id: created.id, kind: created.kind, enabled: true }],
    ]);
    expect(mockInvoke.mock.calls.filter(([cmd]) => cmd === "create_mcp_server")).toHaveLength(1);
    expect(screen.queryByLabelText(sourceLabel)).toBeNull();
  });

  it("keeps another server's edit and retries a failed save against that server", async () => {
    const first = sampleServer();
    const second = sampleServer({ id: "second", displayName: "Docs" });
    const pending = deferred<void>();
    let attempts = 0;
    mockInvoke.mockImplementation(async (cmd, args) => {
      if (cmd === "list_mcp_servers") return [first, second];
      if (cmd !== "update_mcp_server") return;
      if ((args as { id: string }).id === first.id) {
        await pending.promise;
        return first;
      }
      if (++attempts === 1) throw new Error("save failed");
      return second;
    });
    render(<McpSettingsPanel />);
    fireEvent.click(await screen.findByLabelText(`Edit ${first.displayName}`));
    click("Save and reconnect");
    expect(mockInvoke).toHaveBeenCalledWith("update_mcp_server", {
      id: first.id,
      request: expect.anything(),
    });
    click("Edit Docs");
    const url = "https://docs.example/mcp";
    paste(url);
    await act(async () => pending.resolve());
    await act(async () => click("Save and reconnect"));
    expect(screen.getByText(/save failed/)).toBeDefined();
    expect((screen.getByLabelText(sourceLabel) as HTMLTextAreaElement).value).toBe(url);
    await act(async () => click("Save and reconnect"));
    expect(mockInvoke).toHaveBeenLastCalledWith("update_mcp_server", {
      id: second.id,
      request: expect.objectContaining({ url }),
    });
    expect(screen.queryByLabelText(sourceLabel)).toBeNull();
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
