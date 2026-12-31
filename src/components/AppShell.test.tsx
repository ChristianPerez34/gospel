import { invoke } from "@tauri-apps/api/core";
import {
  act,
  cleanup,
  fireEvent,
  render as mount,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WorkspacesProvider } from "../hooks/useWorkspaces";
import { deferred } from "../test/deferred";
import { captureEvents } from "../test/events";
import { AppShell } from "./AppShell";

let triggerEvent: ReturnType<typeof captureEvents>["triggerEvent"];

const sampleWorkspace = {
  id: "ws-1",
  name: "Test Workspace",
  path: "/path/to/ws",
  sessionCount: 1,
};

const otherWorkspace = {
  id: "ws-2",
  name: "Other Workspace",
  path: "/path/to/other",
  sessionCount: 0,
};

const sampleAvailability = {
  providers: [
    {
      provider: "openai",
      display_name: "OpenAI",
      auth_type: "api_key",
      credentialed: true,
      visible: true,
      model_fetch_status: "success",
      model_count: 1,
    },
  ],
  available_models: [
    {
      provider: "openai",
      model: "gpt-4o",
    },
  ],
  warnings: [],
};

function handleCommonInvoke(
  cmd: string,
  args: unknown,
  ctx?: {
    workspaces?: Array<typeof sampleWorkspace>;
    getActiveWorkspace?: () => typeof sampleWorkspace;
    setActiveWorkspace?: (id: string) => void;
  }
) {
  const workspaces = ctx?.workspaces ?? [sampleWorkspace];
  if (cmd === "list_workspaces") return workspaces;
  if (cmd === "get_active_workspace") {
    return ctx?.getActiveWorkspace?.() ?? workspaces[0] ?? sampleWorkspace;
  }
  if (cmd === "get_model_availability") return sampleAvailability;
  if (cmd === "get_model_preferences") return JSON.stringify({ favorites: [], hidden: [] });
  if (cmd === "get_archive_policy") {
    return { workspaceId: null, retentionDays: 30, autoArchiveHours: 24 };
  }
  if (cmd === "get_archive_stats") return { archived_count: 0, expired_count: 0 };
  if (cmd === "list_sessions") return [];
  if (cmd === "list_archived_sessions") return [];
  if (cmd === "list_skills") return [];
  if (cmd === "list_agents") return [];
  if (cmd === "set_active_workspace") {
    ctx?.setActiveWorkspace?.((args as { id: string }).id);
    return undefined;
  }
  return undefined;
}

// Existing rail flows explicitly opt into the task list.
function render(ui: React.ReactElement) {
  const view = mount(ui);
  fireEvent.click(screen.getByRole("button", { name: /^Toggle tasks/ }));
  return view;
}

async function openTaskSetup() {
  await waitFor(() =>
    expect(screen.getByRole("button", { name: "Switch workspace" }).textContent).toContain(
      sampleWorkspace.name
    )
  );
  fireEvent.click(
    within(screen.getByTestId("task-rail")).getByRole("button", { name: "New task" })
  );
  await waitFor(() =>
    expect(
      (screen.getByRole("button", { name: "Continue to chat" }) as HTMLButtonElement).disabled
    ).toBe(false)
  );
}

async function startTask(message: string) {
  await openTaskSetup();
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Continue to chat" })));
  const input = await screen.findByRole("textbox", { name: "Message input" });
  fireEvent.change(input, { target: { value: message } });
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Send message" })));
  return input;
}

function openRecentSessionDrawer() {
  fireEvent.click(screen.getByRole("button", { name: "History & archive" }));
  const drawer = within(screen.getByRole("dialog", { name: "Session history" }));
  fireEvent.click(drawer.getByRole("button", { name: "Recent" }));
  return drawer;
}

describe("AppShell task flow", () => {
  beforeEach(() => {
    ({ triggerEvent } = captureEvents());

    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) =>
      handleCommonInvoke(cmd, args)
    );
  });

  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("opens the next failure without the rail and keeps it in Command Center after viewing", async () => {
    const common = {
      provider: "openai",
      model: "gpt-4o",
      workspace_id: sampleWorkspace.id,
      updated_at: "2026-11-01 15:18:26",
    };
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "list_sessions")
        return [
          { ...common, id: "first", title: "First task", status: "active" },
          { ...common, id: "failed", title: "Retry migration", status: "error" },
        ];
      if (cmd === "get_session")
        return {
          id: (args as { sessionId: string }).sessionId,
          display_transcript: "[]",
          transcript_start: 0,
          transcript_total: 0,
        };
      return handleCommonInvoke(cmd, args);
    });
    mount(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    expect(screen.queryByTestId("task-rail")).toBeNull();
    fireEvent.click(await screen.findByText("First task"));
    fireEvent.click(
      await screen.findByRole("button", { name: /Next decision.*Failed.*Retry migration/ })
    );
    await waitFor(() => expect(screen.queryByText(/Next decision/)).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "← Command Center" }));
    expect(await screen.findByText(/1 needs you/)).toBeDefined();
    expect(screen.getByText("Retry migration")).toBeDefined();
  });

  it("keeps newly synced models when another provider is hidden during sync", async () => {
    const anthropicProvider = {
      ...sampleAvailability.providers[0],
      provider: "anthropic",
      display_name: "Anthropic",
    };
    let hidden = false;
    let synced = false;
    let finish!: () => void;
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "set_provider_visibility") hidden = !(args as { visible: boolean }).visible;
      if (cmd === "list_custom_providers") return [];
      if (cmd !== "get_model_availability") return handleCommonInvoke(cmd, args);
      // Discovery snapshots visibility before fetching. Ordinary reads can
      // reuse the old OpenAI cache until the forced fetch finishes.
      const visible = !hidden;
      if ((args as { forceRefresh: boolean }).forceRefresh) {
        await new Promise<void>((resolve) => {
          finish = resolve;
        });
        synced = true;
      }
      return {
        ...sampleAvailability,
        providers: [
          { ...sampleAvailability.providers[0], model_count: synced ? 2 : 1 },
          { ...anthropicProvider, visible, model_count: visible ? 1 : 0 },
        ],
        available_models: [
          ...sampleAvailability.available_models,
          ...(synced ? [{ provider: "openai", model: "new-model" }] : []),
          ...(visible ? [{ provider: "anthropic", model: "claude" }] : []),
        ],
      };
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    fireEvent.click(await screen.findByRole("button", { name: /Providers & Credentials/i }));
    const hide = await screen.findByRole("button", { name: "Hide Anthropic from model picker" });
    fireEvent.click(screen.getByRole("button", { name: "Sync providers" }));
    await act(async () => fireEvent.click(hide));
    expect(hidden).toBe(true);
    await act(async () => finish());
    expect(screen.getByRole("button", { name: "Show Anthropic in model picker" })).toBeDefined();
    expect(screen.getByText("2 models")).toBeDefined();
  });

  it("blocks cleanup after an unconfirmed switch and offers recovery in the picker", async () => {
    let fail = false;
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "set_active_workspace") fail = true;
      if (cmd === "get_active_workspace" && fail) throw new Error("read failed");
      return handleCommonInvoke(cmd, args, { workspaces: [sampleWorkspace, otherWorkspace] });
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    const switcher = screen.getByRole("button", { name: "Switch workspace" });
    await waitFor(() => expect(switcher.textContent).toContain(sampleWorkspace.name));
    fireEvent.click(switcher);
    fireEvent.click(await screen.findByRole("button", { name: /^Other Workspace/ }));
    await screen.findByText("Could not confirm the active workspace.");
    fireEvent.click(switcher);
    expect(await screen.findByRole("button", { name: "Retry loading workspaces" })).toBeDefined();
    fireEvent.click(screen.getByRole("button", { name: "Close workspace picker" }));
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    fireEvent.click(await screen.findByRole("button", { name: /Storage & Retention/i }));
    const cleanup = await screen.findByRole("button", { name: "Run Cleanup" });
    expect((cleanup as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(cleanup);
    expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "run_archive_maintenance")).toBe(
      false
    );
  });

  it("ignores expired counts returned late for the previous workspace", async () => {
    let active = sampleWorkspace;
    let release!: () => void;
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_archive_stats") {
        const id = (args as { workspaceId: string }).workspaceId;
        if (id === sampleWorkspace.id) {
          return new Promise((resolve) => {
            release = () => resolve({ archived_count: 7, expired_count: 7 });
          });
        }
        if (id === otherWorkspace.id) return { archived_count: 2, expired_count: 0 };
      }
      return handleCommonInvoke(cmd, args, {
        workspaces: [sampleWorkspace, otherWorkspace],
        getActiveWorkspace: () => active,
        setActiveWorkspace: () => {
          active = otherWorkspace;
        },
      });
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    await waitFor(() => expect(release).toBeDefined());
    fireEvent.click(screen.getByRole("button", { name: "Switch workspace" }));
    fireEvent.click(await screen.findByRole("button", { name: /^Other Workspace/ }));
    fireEvent.click(screen.getByRole("button", { name: "History & archive" }));
    const drawer = within(screen.getByRole("dialog", { name: "Session history" }));
    expect(await drawer.findByText(/2 archived .* 0 expired/)).toBeDefined();
    await act(async () => release());
    expect(drawer.getByText(/2 archived .* 0 expired/)).toBeDefined();
  });

  it("loads archived history across workspaces and refreshes it after restoring a session", async () => {
    let activeWorkspace = sampleWorkspace;
    let restored = false;
    let restoreWorkspaceId: string | undefined;
    const record = {
      id: "previous-session",
      title: "Previous conversation",
      provider: "openai",
      model: "gpt-4o",
      status: "active",
      workspace_id: otherWorkspace.id,
      updated_at: "2026-11-01 15:18:26",
      archived_at: "2026-11-01 16:18:26",
    };
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      const workspaceId = (args as { workspaceId?: string } | undefined)?.workspaceId;
      if (cmd === "list_archived_sessions")
        return workspaceId === otherWorkspace.id && !restored ? [record] : [];
      if (cmd === "list_sessions")
        return workspaceId === otherWorkspace.id && restored ? [record] : [];
      if (cmd === "restore_archived_sessions") {
        restoreWorkspaceId = activeWorkspace.id;
        restored = true;
        return { restored: [record], failed: [] };
      }
      return handleCommonInvoke(cmd, args, {
        workspaces: [sampleWorkspace, otherWorkspace],
        getActiveWorkspace: () => activeWorkspace,
        setActiveWorkspace: (id) => {
          activeWorkspace = id === otherWorkspace.id ? otherWorkspace : sampleWorkspace;
        },
      });
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    fireEvent.click(screen.getByRole("button", { name: "History & archive" }));
    const drawer = within(screen.getByRole("dialog", { name: "Session history" }));
    fireEvent.click(await drawer.findByRole("button", { name: "Restore Previous conversation" }));

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("restore_archived_sessions", {
        sessionIds: [record.id],
      })
    );
    expect(restoreWorkspaceId).toBe(otherWorkspace.id);
    await waitFor(() => expect(drawer.queryByText(record.title)).toBeNull());
    fireEvent.click(drawer.getByRole("button", { name: "Recent" }));
    expect(await drawer.findByText(record.title)).toBeDefined();
  });

  it.each([
    false,
    true,
  ])("rechecks the workspace for the next archive group (readback failure: %s)", async (failRead) => {
    let activeWorkspace = sampleWorkspace;
    const workspaces = [sampleWorkspace, otherWorkspace];
    const alpha = {
      id: "alpha-session",
      title: "Alpha workspace session",
      provider: "openai",
      model: "gpt-4o",
      status: "active",
      workspace_id: sampleWorkspace.id,
      updated_at: "2026-11-01 15:18:26",
    };
    const beta = {
      id: "beta-session",
      title: "Beta workspace session",
      provider: "openai",
      model: "gpt-4o",
      status: "active",
      workspace_id: otherWorkspace.id,
      updated_at: "2026-11-02 15:18:26",
    };
    const records = [alpha, beta];
    const archivedIds = new Set<string>();
    const archiveCalls: string[][] = [];
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (failRead && cmd === "get_active_workspace" && activeWorkspace === otherWorkspace) {
        throw new Error("readback failed");
      }
      const workspaceId = (args as { workspaceId?: string } | undefined)?.workspaceId;
      if (cmd === "list_sessions") {
        return records.filter(
          (record) => record.workspace_id === workspaceId && !archivedIds.has(record.id)
        );
      }
      if (cmd === "archive_sessions") {
        const ids = [...((args as { sessionIds: string[] }).sessionIds ?? [])];
        archiveCalls.push(ids);
        const selected = records.filter((record) => ids.includes(record.id));
        if (selected.some((record) => record.workspace_id !== activeWorkspace.id)) {
          throw new Error("workspace mismatch");
        }
        for (const id of ids) archivedIds.add(id);
        return {
          archived: selected.map((record) => ({
            ...record,
            archived_at: "2026-11-10 15:18:26",
          })),
          failed: [],
        };
      }
      return handleCommonInvoke(cmd, args, {
        workspaces,
        getActiveWorkspace: () => activeWorkspace,
        setActiveWorkspace: (id) => {
          activeWorkspace = workspaces.find((workspace) => workspace.id === id) ?? activeWorkspace;
        },
      });
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    const drawer = openRecentSessionDrawer();
    await drawer.findByText(beta.title);
    fireEvent.click(drawer.getByRole("button", { name: `Select ${beta.title}` }));
    fireEvent.click(drawer.getByRole("button", { name: `Select ${alpha.title}` }));
    fireEvent.click(drawer.getByRole("button", { name: "Archive selected" }));

    await waitFor(() =>
      expect(archiveCalls).toEqual(failRead ? [[alpha.id]] : [[beta.id], [alpha.id]])
    );
    const switchIds = vi
      .mocked(invoke)
      .mock.calls.filter(([cmd]) => cmd === "set_active_workspace")
      .map(([, args]) => (args as { id: string }).id);
    expect(switchIds.slice(-2)).toEqual([otherWorkspace.id, sampleWorkspace.id]);
    if (failRead) {
      expect(
        await screen.findByText(/Archived 1 of 2 sessions.*could not switch workspace/)
      ).toBeDefined();
      return;
    }
    await waitFor(() => {
      expect(drawer.queryByText(alpha.title)).toBeNull();
      expect(drawer.queryByText(beta.title)).toBeNull();
    });
    expect(await screen.findByText("2 sessions archived.")).toBeDefined();
  });

  it("completes a cross-workspace archive export in both workspace directions", async () => {
    let activeWorkspace = sampleWorkspace;
    const workspaces = [sampleWorkspace, otherWorkspace];
    const alpha = {
      id: "alpha-archived",
      title: "Alpha archived session",
      provider: "openai",
      model: "gpt-4o",
      status: "active",
      workspace_id: sampleWorkspace.id,
      updated_at: "2026-11-01 15:18:26",
      archived_at: "2026-11-03 15:18:26",
    };
    const beta = {
      id: "beta-archived",
      title: "Beta archived session",
      provider: "openai",
      model: "gpt-4o",
      status: "active",
      workspace_id: otherWorkspace.id,
      updated_at: "2026-11-02 15:18:26",
      archived_at: "2026-11-04 15:18:26",
    };
    const records = [alpha, beta];
    const exportCalls: string[][] = [];
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      const workspaceId = (args as { workspaceId?: string } | undefined)?.workspaceId;
      if (cmd === "list_archived_sessions") {
        return records.filter((record) => record.workspace_id === workspaceId);
      }
      if (cmd === "export_archived_sessions") {
        const ids = [...((args as { sessionIds: string[] }).sessionIds ?? [])];
        exportCalls.push(ids);
        const selected = records.filter((record) => ids.includes(record.id));
        if (selected.some((record) => record.workspace_id !== activeWorkspace.id)) {
          throw new Error("workspace mismatch");
        }
        return JSON.stringify({
          version: 1,
          exported_at: "2026-11-10T15:18:26.000Z",
          sessions: selected,
        });
      }
      return handleCommonInvoke(cmd, args, {
        workspaces,
        getActiveWorkspace: () => activeWorkspace,
        setActiveWorkspace: (id) => {
          activeWorkspace = workspaces.find((workspace) => workspace.id === id) ?? activeWorkspace;
        },
      });
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    fireEvent.click(screen.getByRole("button", { name: "History & archive" }));
    const drawer = within(screen.getByRole("dialog", { name: "Session history" }));
    await drawer.findByText(beta.title);
    fireEvent.click(drawer.getByRole("button", { name: `Select ${beta.title}` }));
    fireEvent.click(drawer.getByRole("button", { name: `Select ${alpha.title}` }));
    fireEvent.click(drawer.getByRole("button", { name: "Export selected archived sessions" }));

    await waitFor(() => expect(exportCalls).toEqual([[beta.id], [alpha.id]]));
    const switchIds = vi
      .mocked(invoke)
      .mock.calls.filter(([cmd]) => cmd === "set_active_workspace")
      .map(([, args]) => (args as { id: string }).id);
    expect(switchIds.slice(-2)).toEqual([otherWorkspace.id, sampleWorkspace.id]);
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    expect(await screen.findByText("2 archive exports copied.")).toBeDefined();
  });

  it("reports itemized archive failures while removing the succeeded sessions", async () => {
    const first = {
      id: "archive-succeeds",
      title: "Archive succeeds",
      provider: "openai",
      model: "gpt-4o",
      status: "active",
      workspace_id: sampleWorkspace.id,
      updated_at: "2026-11-01 15:18:26",
    };
    const second = {
      id: "archive-fails",
      title: "Needs retry",
      provider: "openai",
      model: "gpt-4o",
      status: "active",
      workspace_id: sampleWorkspace.id,
      updated_at: "2026-11-01 14:18:26",
    };
    const archivedIds = new Set<string>();
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      const workspaceId = (args as { workspaceId?: string } | undefined)?.workspaceId;
      if (cmd === "list_sessions") {
        return [first, second].filter(
          (record) => record.workspace_id === workspaceId && !archivedIds.has(record.id)
        );
      }
      if (cmd === "archive_sessions") {
        archivedIds.add(first.id);
        return {
          archived: [{ ...first, archived_at: "2026-11-10 15:18:26" }],
          failed: [{ id: second.id, reason: "session is running" }],
        };
      }
      return handleCommonInvoke(cmd, args);
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    const drawer = openRecentSessionDrawer();
    await drawer.findByText(first.title);
    fireEvent.click(drawer.getByRole("button", { name: "Select visible" }));
    fireEvent.click(drawer.getByRole("button", { name: "Archive selected" }));

    expect(
      await screen.findByText(
        'Archived 1 of 2 sessions. 1 failed: "Needs retry" (session is running)'
      )
    ).toBeDefined();
    await waitFor(() => expect(drawer.queryByText(first.title)).toBeNull());
    expect(drawer.getByText(second.title)).toBeDefined();
  });

  it("reloads session history even when an archive batch rejects", async () => {
    const record = {
      id: "archive-rejects",
      title: "Archive rejects",
      provider: "openai",
      model: "gpt-4o",
      status: "active",
      workspace_id: sampleWorkspace.id,
      updated_at: "2026-11-01 15:18:26",
    };
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      const workspaceId = (args as { workspaceId?: string } | undefined)?.workspaceId;
      if (cmd === "list_sessions") {
        return workspaceId === record.workspace_id ? [record] : [];
      }
      if (cmd === "archive_sessions") throw new Error("database unavailable");
      return handleCommonInvoke(cmd, args);
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    const drawer = openRecentSessionDrawer();
    await drawer.findByText(record.title);
    const listCallsBefore = vi
      .mocked(invoke)
      .mock.calls.filter(([cmd]) => cmd === "list_sessions").length;
    fireEvent.click(drawer.getByRole("button", { name: `Archive ${record.title}` }));

    await waitFor(() => {
      const listCalls = vi
        .mocked(invoke)
        .mock.calls.filter(([cmd]) => cmd === "list_sessions").length;
      expect(listCalls).toBeGreaterThan(listCallsBefore);
    });
    expect(
      await screen.findByText(
        'Archived 0 of 1 session. 1 failed: "Archive rejects" (database unavailable)'
      )
    ).toBeDefined();
  });

  it("disables and guards archive actions while a batch is in flight", async () => {
    const record = {
      id: "archive-pending",
      title: "Archive pending",
      provider: "openai",
      model: "gpt-4o",
      status: "active",
      workspace_id: sampleWorkspace.id,
      updated_at: "2026-11-01 15:18:26",
    };
    let archiveCalls = 0;
    let finishArchive: ((value: unknown) => void) | undefined;
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      const workspaceId = (args as { workspaceId?: string } | undefined)?.workspaceId;
      if (cmd === "list_sessions") {
        return workspaceId === record.workspace_id ? [record] : [];
      }
      if (cmd === "archive_sessions") {
        archiveCalls += 1;
        return new Promise((resolve) => {
          finishArchive = resolve;
        });
      }
      return handleCommonInvoke(cmd, args);
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    const drawer = openRecentSessionDrawer();
    await drawer.findByText(record.title);
    const archiveWorkspace = drawer.getByRole("button", { name: "Archive workspace" });
    await waitFor(() => expect((archiveWorkspace as HTMLButtonElement).disabled).toBe(false));

    fireEvent.click(archiveWorkspace);
    fireEvent.click(archiveWorkspace);

    await waitFor(() => expect(archiveCalls).toBe(1));
    await waitFor(() =>
      expect(
        (drawer.getByRole("button", { name: "Archive workspace" }) as HTMLButtonElement).disabled
      ).toBe(true)
    );
    finishArchive?.({
      archived: [],
      failed: [{ id: record.id, reason: "database unavailable" }],
    });
    await waitFor(() =>
      expect(
        (drawer.getByRole("button", { name: "Archive workspace" }) as HTMLButtonElement).disabled
      ).toBe(false)
    );
  });

  it("shows both identical replies after archiving and restoring a completed task", async () => {
    const record = {
      id: "repeat",
      title: "Repeated answers",
      provider: "openai",
      model: "gpt-4o",
      status: "active",
      workspace_id: sampleWorkspace.id,
      updated_at: "2026-11-01 15:18:26",
    };
    const archivedRecord = { ...record, archived_at: "2026-11-01 16:18:26" };
    const transcript = [
      { role: "user", content: "First question" },
      { role: "assistant", content: "Same answer" },
    ];
    let archived = false;
    let runId: string | undefined;
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "list_sessions") return archived ? [] : [record];
      if (cmd === "list_archived_sessions") return archived ? [archivedRecord] : [];
      if (cmd === "get_session")
        return {
          id: record.id,
          display_transcript: JSON.stringify(transcript),
          transcript_start: 0,
          transcript_total: transcript.length,
          user_turn_total: transcript.length / 2,
        };
      if (cmd === "complete_streaming") runId = (args as { runId: string }).runId;
      if (cmd === "archive_sessions") {
        archived = true;
        return { archived: [archivedRecord], failed: [] };
      }
      if (cmd === "restore_archived_sessions") {
        archived = false;
        return { restored: [record], failed: [] };
      }
      return handleCommonInvoke(cmd, args);
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    fireEvent.click(await within(screen.getByTestId("task-rail")).findByText(record.title));
    const chat = () => within(screen.getByRole("main"));
    await chat().findByText("Same answer");
    fireEvent.change(screen.getByRole("textbox", { name: "Message input" }), {
      target: { value: "Second question" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await waitFor(() => expect(runId).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: "Gospel command center" }));
    await act(async () => triggerEvent("sessions-auto-archived", 1));
    fireEvent.click(within(screen.getByTestId("task-rail")).getByText(record.title));
    expect(chat().getByText("Second question")).toBeDefined();
    expect(vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "get_session")).toHaveLength(1);
    transcript.push(
      { role: "user", content: "Second question" },
      { role: "assistant", content: "Same answer" }
    );
    await act(async () => triggerEvent("llm-done", { runId, response: "Same answer" }));
    expect(chat().getAllByText("Same answer")).toHaveLength(2);

    const drawer = openRecentSessionDrawer();
    fireEvent.click(drawer.getByRole("button", { name: `Archive ${record.title}` }));
    await waitFor(() => expect(drawer.queryByText(record.title)).toBeNull());
    fireEvent.click(drawer.getByRole("button", { name: "Archived" }));
    fireEvent.click(await drawer.findByRole("button", { name: `Restore ${record.title}` }));
    await waitFor(() => expect(drawer.queryByText(record.title)).toBeNull());
    fireEvent.click(drawer.getByRole("button", { name: "Recent" }));
    fireEvent.click(await drawer.findByText(record.title));
    await chat().findByText("First question");
    expect(chat().getAllByText("Same answer")).toHaveLength(2);
    expect(chat().getByText("Second question")).toBeDefined();
  });

  it("keeps an unreadable task blocked until retry loads its transcript", async () => {
    let reads = 0;
    let listed = true;
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "list_sessions") {
        if (!listed) return [];
        return [
          {
            id: "existing",
            title: "Existing task",
            provider: "openai",
            model: "gpt-4o",
            status: "active",
            workspace_id: sampleWorkspace.id,
            updated_at: "2026-11-01 15:18:26",
          },
        ];
      }
      if (cmd === "get_session") {
        if (++reads === 1) throw new Error("read failed");
        return {
          id: "existing",
          display_transcript: JSON.stringify([{ role: "user", content: "Prior question" }]),
          transcript_start: 0,
          transcript_total: 1,
          user_turn_total: 1,
        };
      }
      return handleCommonInvoke(cmd, args);
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    const rail = screen.getByTestId("task-rail");
    fireEvent.click(await within(rail).findByText("Existing task"));
    const input = (await screen.findByRole("textbox", {
      name: "Message input",
    })) as HTMLTextAreaElement;
    await waitFor(() => expect(reads).toBe(1));
    listed = false;
    await act(async () => triggerEvent("sessions-auto-archived", 1));
    await waitFor(() => expect(within(rail).queryByText("Existing task")).toBeNull());
    expect(screen.queryByText("What can I help you with?")).toBeNull();
    expect(input.disabled).toBe(true);
    fireEvent.click(await screen.findByRole("button", { name: "Retry loading messages" }));
    await screen.findByText("Prior question");
    expect(input.disabled).toBe(false);
    fireEvent.change(input, { target: { value: "follow up" } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({ sessionId: "existing", prompt: "follow up" })
      )
    );
  });

  it("refreshes history and closes an open session when sessions-auto-archived fires", async () => {
    let archived = false;
    const staleRecord = {
      id: "stale-session",
      title: "Stale conversation",
      provider: "openai",
      model: "gpt-4o",
      status: "active",
      workspace_id: sampleWorkspace.id,
      updated_at: "2026-11-01 15:18:26",
    };
    const archivedRecord = {
      ...staleRecord,
      archived_at: "2026-11-10 15:18:26",
    };

    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      const workspaceId = (args as { workspaceId?: string } | undefined)?.workspaceId;
      if (cmd === "list_sessions") {
        return workspaceId === sampleWorkspace.id && !archived ? [staleRecord] : [];
      }
      if (cmd === "list_archived_sessions") {
        return workspaceId === sampleWorkspace.id && archived ? [archivedRecord] : [];
      }
      if (cmd === "get_session") {
        return {
          id: staleRecord.id,
          title: staleRecord.title,
          provider: staleRecord.provider,
          model: staleRecord.model,
          status: staleRecord.status,
          workspace_id: staleRecord.workspace_id,
          display_transcript: JSON.stringify([{ role: "user", content: "Old question" }]),
          transcript_start: 0,
          transcript_total: 1,
          created_at: staleRecord.updated_at,
          updated_at: staleRecord.updated_at,
        };
      }
      return handleCommonInvoke(cmd, args);
    });

    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    const rail = screen.getByTestId("task-rail");
    fireEvent.click(await within(rail).findByText(staleRecord.title));
    expect(await screen.findByText("Old question")).toBeDefined();

    archived = true;
    await act(async () => {
      triggerEvent("sessions-auto-archived", 1);
    });

    await waitFor(() => expect(within(rail).queryByText(staleRecord.title)).toBeNull());
    expect(screen.queryByText("Old question")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "History & archive" }));
    const drawer = within(screen.getByRole("dialog", { name: "Session history" }));
    fireEvent.click(drawer.getByRole("button", { name: "Archived" }));
    expect(await drawer.findByText(staleRecord.title)).toBeDefined();
  });

  it("reports history load failures instead of silently leaving an empty drawer", async () => {
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "list_archived_sessions") throw new Error("session database unavailable");
      return handleCommonInvoke(cmd, args);
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    expect(await screen.findByText(/Failed to load session history/)).toBeDefined();
  });

  it("shows history from other workspaces when one workspace fails to load", async () => {
    const record = {
      id: "loaded-session",
      title: "Loaded conversation",
      provider: "openai",
      model: "gpt-4o",
      status: "active",
      workspace_id: sampleWorkspace.id,
      updated_at: "2026-11-01 15:18:26",
    };
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      const workspaceId = (args as { workspaceId?: string } | undefined)?.workspaceId;
      if (cmd === "list_sessions") {
        if (workspaceId === otherWorkspace.id) throw new Error("workspace unavailable");
        return workspaceId === sampleWorkspace.id ? [record] : [];
      }
      return handleCommonInvoke(cmd, args, { workspaces: [sampleWorkspace, otherWorkspace] });
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    expect(await screen.findByText(/Failed to load session history/)).toBeDefined();
    expect((await screen.findAllByText(record.title)).length).toBeGreaterThan(0);
  });

  it("orders a live task ahead of older backend sessions using their UTC timestamps", async () => {
    vi.stubEnv("TZ", "America/Puerto_Rico");
    try {
      const record = {
        id: "older-backend-session",
        title: "Older backend task",
        provider: "openai",
        model: "gpt-4o",
        status: "active",
        workspace_id: sampleWorkspace.id,
        updated_at: new Date(Date.now() - 3 * 60 * 60 * 1000)
          .toISOString()
          .slice(0, 19)
          .replace("T", " "),
      };
      vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
        if (cmd === "list_sessions") return [record];
        if (cmd === "create_session") return { id: "fresh-task" };
        return handleCommonInvoke(cmd, args);
      });
      render(
        <WorkspacesProvider>
          <AppShell />
        </WorkspacesProvider>
      );

      await openTaskSetup();
      await act(async () =>
        fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
      );
      await screen.findByRole("textbox", { name: "Message input" });

      const rows = within(screen.getByRole("list", { name: "Recent" })).getAllByRole("button");
      expect(rows.map((row) => row.getAttribute("title"))).toEqual([
        "New chat — Test Workspace",
        "Older backend task — Test Workspace",
      ]);
    } finally {
      vi.unstubAllEnvs();
    }
  });

  it("keeps variant commands for the active model after hiding it", async () => {
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "get_model_availability")
        return {
          ...sampleAvailability,
          available_models: [
            {
              provider: "openai",
              model: "gpt-4o",
              variants: [
                { id: "reasoning-high", name: "Reasoning High", description: "More reasoning" },
              ],
            },
          ],
        };
      if (cmd === "create_session") return { id: "hidden-model-session" };
      return handleCommonInvoke(cmd, args);
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    await openTaskSetup();
    await act(async () =>
      fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
    );
    fireEvent.click(screen.getByRole("button", { name: "Select model" }));
    fireEvent.click(screen.getByRole("button", { name: "Hide gpt-4o from picker" }));
    fireEvent.keyDown(document, { key: "Escape" });
    fireEvent.keyDown(document, { key: "k", metaKey: true });

    const palette = await screen.findByRole("dialog", { name: "Command palette" });
    expect(within(palette).queryByRole("button", { name: /Use gpt-4o/ })).toBeNull();
    expect(within(palette).getByRole("button", { name: /Default/ })).toBeTruthy();
    await act(async () =>
      fireEvent.click(within(palette).getByRole("button", { name: /Reasoning High/ }))
    );
    expect(invoke).toHaveBeenCalledWith("update_session_model_selection", {
      sessionId: "hidden-model-session",
      provider: "openai",
      model: "gpt-4o",
      variant: "reasoning-high",
    });
  });

  it("opens a workspace-bound chat before sending and automatically names the conversation", async () => {
    let activeWorkspace = sampleWorkspace;
    let saveTask: ((record: { id: string }) => void) | undefined;
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "create_session")
        return new Promise<{ id: string }>((resolve) => {
          saveTask = resolve;
        });
      if (cmd === "complete_streaming") return new Promise(() => {});
      if (cmd === "generate_session_title") return "Review billing invoices";
      return handleCommonInvoke(cmd, args, {
        workspaces: [sampleWorkspace, otherWorkspace],
        getActiveWorkspace: () => activeWorkspace,
        setActiveWorkspace: (id) => {
          activeWorkspace = id === otherWorkspace.id ? otherWorkspace : sampleWorkspace;
        },
      });
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    expect(await screen.findByRole("main", { name: "Command center" })).toBeDefined();
    expect(screen.queryByRole("textbox", { name: "Message input" })).toBeNull();
    await openTaskSetup();
    fireEvent.click(screen.getByRole("combobox", { name: "Workspace" }));
    fireEvent.click(await screen.findByRole("option", { name: /Other Workspace/ }));
    expect(screen.getByText(otherWorkspace.path)).toBeDefined();
    expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "set_active_workspace")).toBe(
      false
    );
    await act(async () =>
      fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
    );
    expect(invoke).toHaveBeenCalledWith("create_session", {
      title: "New chat",
      workspaceId: otherWorkspace.id,
      provider: "openai",
      model: "gpt-4o",
      variant: null,
      agentId: null,
    });
    expect(screen.queryByRole("textbox", { name: "Message input" })).toBeNull();
    expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "complete_streaming")).toBe(false);
    await act(async () => {
      saveTask?.({ id: "chosen-workspace-task" });
    });
    const input = await screen.findByRole("textbox", { name: "Message input" });
    expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "complete_streaming")).toBe(false);
    expect(screen.getByRole("button", { name: "Edit session title" }).textContent).toBe("New chat");
    fireEvent.change(input, { target: { value: "Review invoices without changing checkout" } });
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Send message" })));
    expect(invoke).toHaveBeenCalledWith("generate_session_title", {
      sessionId: "chosen-workspace-task",
      prompt: "Review invoices without changing checkout",
    });
    expect(invoke).toHaveBeenCalledWith(
      "complete_streaming",
      expect.objectContaining({
        sessionId: "chosen-workspace-task",
        prompt: "Review invoices without changing checkout",
      })
    );
    expect(screen.getByRole("button", { name: "Edit session title" }).textContent).toBe(
      "Review billing invoices"
    );
    expect(screen.getByRole("button", { name: "Switch workspace" }).textContent).toContain(
      otherWorkspace.name
    );
    expect(vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "create_session")).toHaveLength(
      1
    );
  });

  it("keeps task setup open and does not run when task creation fails", async () => {
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "create_session") throw new Error("backend database error");
      return handleCommonInvoke(cmd, args);
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    await openTaskSetup();
    await act(async () =>
      fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
    );
    expect(await screen.findByRole("alert")).toBeDefined();
    expect(screen.getByRole("alert").textContent).toContain("backend database error");
    expect(screen.queryByRole("textbox", { name: "Message input" })).toBeNull();
    expect(screen.getByRole("combobox", { name: "Workspace" }).textContent).toContain(
      sampleWorkspace.name
    );
    expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "complete_streaming")).toBe(false);
  });

  it("opens the folder chooser directly and starts the new chat in the added workspace", async () => {
    let currentWorkspace = sampleWorkspace;
    let knownWorkspaces = [sampleWorkspace];
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "pick_workspace_directory") return otherWorkspace.path;
      if (cmd === "add_workspace") {
        knownWorkspaces = [sampleWorkspace, otherWorkspace];
        return otherWorkspace;
      }
      if (cmd === "create_session") return { id: "added-workspace-chat" };
      return handleCommonInvoke(cmd, args, {
        workspaces: knownWorkspaces,
        getActiveWorkspace: () => currentWorkspace,
        setActiveWorkspace: (id) => {
          currentWorkspace = id === otherWorkspace.id ? otherWorkspace : sampleWorkspace;
        },
      });
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    await openTaskSetup();
    fireEvent.click(screen.getByRole("button", { name: "Add workspace" }));
    await waitFor(() =>
      expect(screen.getByRole("combobox", { name: "Workspace" }).textContent).toContain(
        otherWorkspace.path
      )
    );
    expect(invoke).toHaveBeenCalledWith("pick_workspace_directory");
    expect(invoke).toHaveBeenCalledWith("add_workspace", { path: otherWorkspace.path });
    expect(screen.queryByRole("dialog", { name: "Switch workspace" })).toBeNull();
    await act(async () =>
      fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
    );
    expect(invoke).toHaveBeenCalledWith(
      "create_session",
      expect.objectContaining({ workspaceId: otherWorkspace.id })
    );
    expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "complete_streaming")).toBe(false);
  });

  it("keeps a new empty chat when an older workspace refresh finishes afterwards", async () => {
    let activeWorkspace = sampleWorkspace;
    const finishRefresh: Array<(sessions: []) => void> = [];
    let finishCreation: ((record: { id: string }) => void) | undefined;
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "create_session")
        return new Promise<{ id: string }>((resolve) => {
          finishCreation = resolve;
        });
      if (cmd === "list_sessions" && activeWorkspace.id === otherWorkspace.id) {
        return new Promise<[]>((resolve) => {
          finishRefresh.push(resolve);
        });
      }
      return handleCommonInvoke(cmd, args, {
        workspaces: [sampleWorkspace, otherWorkspace],
        getActiveWorkspace: () => activeWorkspace,
        setActiveWorkspace: (id) => {
          activeWorkspace = id === otherWorkspace.id ? otherWorkspace : sampleWorkspace;
        },
      });
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    await openTaskSetup();
    fireEvent.click(screen.getByRole("combobox", { name: "Workspace" }));
    fireEvent.click(await screen.findByRole("option", { name: /Other Workspace/ }));
    await act(async () =>
      fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
    );
    await waitFor(() => expect(finishRefresh.length).toBeGreaterThan(0));
    await act(async () => {
      finishCreation?.({ id: "new-workspace-chat" });
    });
    expect(await screen.findByRole("textbox", { name: "Message input" })).toBeDefined();
    await act(async () => {
      for (const finish of finishRefresh) finish([]);
    });
    expect(screen.getByRole("button", { name: "Edit session title" }).textContent).toBe("New chat");
    expect(
      within(screen.getByTestId("task-rail")).getByRole("button", { name: /New chat/ })
    ).toBeDefined();
    expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "complete_streaming")).toBe(false);
  });

  it("allows WorkspaceSwitcher selection while a turn is streaming", async () => {
    let activeWorkspace = sampleWorkspace;
    const workspaces = [sampleWorkspace, otherWorkspace];

    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "create_session") return { id: "stream-session" };
      if (cmd === "complete_streaming") return undefined;
      return handleCommonInvoke(cmd, args, {
        workspaces,
        getActiveWorkspace: () => activeWorkspace,
        setActiveWorkspace: (id) => {
          activeWorkspace = workspaces.find((workspace) => workspace.id === id) ?? activeWorkspace;
        },
      });
    });

    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    await startTask("streaming prompt");
    act(() => {
      triggerEvent<string>("llm-token", "live token");
    });
    expect(await within(screen.getByRole("main")).findByText("live token")).toBeDefined();

    fireEvent.click(screen.getByRole("button", { name: "Switch workspace" }));
    const otherWorkspaceButton = await screen.findByRole("button", { name: /^Other Workspace/ });

    // Control plane: switching workspaces never blocks on streams. The view
    // resets to the new workspace draft while the running task stays live in
    // the task rail.
    await act(async () => {
      fireEvent.click(otherWorkspaceButton);
    });

    const setActiveWorkspaceCalls = vi
      .mocked(invoke)
      .mock.calls.filter(([cmd]) => cmd === "set_active_workspace");
    expect(setActiveWorkspaceCalls).toHaveLength(1);
    expect(screen.getByRole("button", { name: "Switch workspace" }).textContent).toContain(
      "Other Workspace"
    );
    const rail = screen.getByTestId("task-rail");
    expect(within(rail).getByRole("list", { name: "Running" }).textContent).toContain(
      "streaming prompt"
    );
    // The new workspace's draft is free to send while the task runs elsewhere.
    expect(screen.getByRole("main", { name: "New task setup" })).toBeDefined();

    await act(async () => {
      triggerEvent("llm-done", { response: "live token" });
    });
    // The completed turn landed in the background task record and waits for you.
    expect(within(rail).queryByRole("list", { name: "Running" })).toBeNull();
    expect(within(rail).getByRole("list", { name: "Needs you" }).textContent).toContain(
      "streaming prompt"
    );
    expect(screen.getByRole("button", { name: "Toggle tasks, 1 session needs you" })).toBeDefined();

    fireEvent.click(screen.getByTitle("streaming prompt — Test Workspace — New reply"));
    await waitFor(() => {
      expect(within(rail).queryByRole("list", { name: "Needs you" })).toBeNull();
      expect(screen.getByRole("button", { name: "Toggle tasks" })).toBeDefined();
    });
  });

  it("starts and switches sessions from the keyboard while another session runs", async () => {
    const platform = vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
    try {
      vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
        if (cmd === "create_session") return { id: "stream-session" };
        if (cmd === "complete_streaming") return undefined;
        return handleCommonInvoke(cmd, args);
      });

      render(
        <WorkspacesProvider>
          <AppShell />
        </WorkspacesProvider>
      );

      await startTask("streaming prompt");
      act(() => {
        triggerEvent<string>("llm-token", "live token");
      });
      expect(await within(screen.getByRole("main")).findByText("live token")).toBeDefined();

      // Cmd+N opens a draft that can send while the first session keeps running.
      act(() => {
        fireEvent.keyDown(document, { key: "n", metaKey: true });
      });
      const rail = screen.getByTestId("task-rail");
      const runningRow = within(within(rail).getByRole("list", { name: "Running" })).getByTitle(
        "streaming prompt — Test Workspace — Running"
      );
      expect(runningRow.getAttribute("aria-current")).toBeNull();
      expect(within(screen.getByRole("main")).queryByText("live token")).toBeNull();
      expect(screen.getByRole("main", { name: "New task setup" })).toBeDefined();

      await act(async () => {
        triggerEvent("llm-done", { response: "live token" });
      });
      expect(within(rail).getByRole("list", { name: "Needs you" }).textContent).toContain(
        "streaming prompt"
      );
      expect(
        screen.getByRole("button", { name: "Toggle tasks, 1 session needs you" })
      ).toBeDefined();

      // Session shortcuts stand down while the command palette owns the keyboard.
      await act(async () => {
        fireEvent.keyDown(document, { key: "k", metaKey: true });
      });
      const palette = await screen.findByRole("dialog", { name: "Command palette" });
      act(() => {
        fireEvent.keyDown(document, { key: "j", metaKey: true });
      });
      expect(
        screen.getByRole("button", { name: "Toggle tasks, 1 session needs you" })
      ).toBeDefined();
      act(() => {
        fireEvent.keyDown(palette, { key: "Escape" });
      });
      await waitFor(() => {
        expect(screen.queryByRole("dialog", { name: "Command palette" })).toBeNull();
      });

      // Cmd+J opens the session that needs you.
      await act(async () => {
        fireEvent.keyDown(document, { key: "j", metaKey: true });
      });
      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Toggle tasks" })).toBeDefined();
      });
      expect(
        screen.getByTitle("streaming prompt — Test Workspace").getAttribute("aria-current")
      ).toBe("true");
      expect(screen.getByText("live token")).toBeDefined();
    } finally {
      platform.mockRestore();
    }
  });

  it("returns to the overview without stopping a task and surfaces its background reply", async () => {
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "create_session") return { id: "overview-run" };
      return handleCommonInvoke(cmd, args);
    });
    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );
    expect(await screen.findByRole("main", { name: "Command center" })).toBeDefined();
    await startTask("Keep this task running");
    act(() => triggerEvent<string>("llm-token", "Working in the background"));
    await within(screen.getByRole("main")).findByText("Working in the background");
    fireEvent.click(screen.getByRole("button", { name: "Gospel command center" }));
    const overview = screen.getByRole("main", { name: "Command center" });
    // The running session surfaces in both the Running-now card and the task row.
    expect(await within(overview).findAllByText("Working in the background")).toHaveLength(2);
    expect(within(within(overview).getByRole("list")).getByText("Running")).toBeDefined();
    expect(screen.queryByRole("textbox", { name: "Message input" })).toBeNull();
    expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "cancel_streaming")).toBe(false);
    await act(async () => triggerEvent("llm-done", { response: "Working in the background" }));
    expect(within(overview).getByText("New reply")).toBeDefined();
    expect(within(overview).getByText("Working in the background")).toBeDefined();
    await act(async () =>
      fireEvent.click(
        within(overview).getByRole("button", {
          name: "Open Keep this task running in Test Workspace",
        })
      )
    );
    expect(screen.queryByRole("main", { name: "Command center" })).toBeNull();
    expect(within(screen.getByRole("main")).getByText("Working in the background")).toBeDefined();
    expect(screen.queryByRole("button", { name: "Toggle tasks, 1 session needs you" })).toBeNull();
  });

  it("keeps activity from concurrent runs out of a new chat while choosing its workspace", async () => {
    let nextSession = 0;
    const runIds: string[] = [];
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "create_session") return { id: `task-${++nextSession}` };
      if (cmd === "complete_streaming") runIds.push((args as { runId: string }).runId);
      return handleCommonInvoke(cmd, args);
    });
    render(
      <StrictMode>
        <WorkspacesProvider>
          <AppShell />
        </WorkspacesProvider>
      </StrictMode>
    );

    await startTask("First running task");
    act(() =>
      triggerEvent("llm-tool-call", { runId: runIds[0], id: "before-picker", name: "read_file" })
    );
    expect(within(screen.getByRole("main")).getByTestId("inline-tool-activity-list")).toBeDefined();
    await startTask("Second running task");
    expect(within(screen.getByRole("main")).queryByTestId("inline-tool-activity-list")).toBeNull();
    expect(runIds).toHaveLength(2);
    const [firstRun, secondRun] = runIds;

    await openTaskSetup();
    act(() => {
      triggerEvent("llm-tool-call", { runId: firstRun, id: "first-tool", name: "read_file" });
      triggerEvent("llm-tool-call", { runId: secondRun, id: "second-tool", name: "list_files" });
    });
    fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }));
    await screen.findByRole("textbox", { name: "Message input" });
    expect(within(screen.getByRole("main")).getByText("What can I help you with?")).toBeDefined();

    const rail = within(screen.getByTestId("task-rail"));
    for (const [title, runId, ownTool, otherTool] of [
      ["First running task", firstRun, /read file/i, /list files/i],
      ["Second running task", secondRun, /list files/i, /read file/i],
    ] as const) {
      const reply = `${title} live response`;
      act(() => triggerEvent("llm-token", { runId, token: reply }));
      fireEvent.click(rail.getByRole("button", { name: new RegExp(title) }));
      const chat = within(screen.getByRole("main"));
      await chat.findByText(reply);
      const activity = chat.getByTestId("inline-tool-activity-list").textContent;
      expect(activity).toMatch(ownTool);
      expect(activity).not.toMatch(otherTool);
    }
  });

  it("switches Active Workspace Context from the command palette", async () => {
    let activeWorkspace = sampleWorkspace;
    const workspaces = [sampleWorkspace, otherWorkspace];

    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) =>
      handleCommonInvoke(cmd, args, {
        workspaces,
        getActiveWorkspace: () => activeWorkspace,
        setActiveWorkspace: (id) => {
          activeWorkspace = workspaces.find((workspace) => workspace.id === id) ?? activeWorkspace;
        },
      })
    );

    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Switch workspace" }).textContent).toContain(
        "Test Workspace"
      );
    });

    await act(async () => {
      fireEvent.keyDown(document, { key: "k", metaKey: true });
    });

    const search = await screen.findByLabelText("Search commands");
    fireEvent.change(search, { target: { value: "Other" } });

    fireEvent.click(await screen.findByRole("button", { name: /^Other Workspace/ }));

    await waitFor(() => {
      expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === "set_active_workspace")).toBe(
        true
      );
    });
    expect(
      vi.mocked(invoke).mock.calls.find(([cmd]) => cmd === "set_active_workspace")?.[1]
    ).toEqual({ id: "ws-2" });
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Switch workspace" }).textContent).toContain(
        "Other Workspace"
      );
    });
  });

  it("switches workspace from the command palette while a turn is streaming", async () => {
    let activeWorkspace = sampleWorkspace;
    const workspaces = [sampleWorkspace, otherWorkspace];

    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "create_session") return { id: "stream-session" };
      if (cmd === "complete_streaming") return undefined;
      return handleCommonInvoke(cmd, args, {
        workspaces,
        getActiveWorkspace: () => activeWorkspace,
        setActiveWorkspace: (id) => {
          activeWorkspace = workspaces.find((workspace) => workspace.id === id) ?? activeWorkspace;
        },
      });
    });

    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    await startTask("streaming prompt");
    act(() => {
      triggerEvent<string>("llm-token", "live token");
    });
    expect(await within(screen.getByRole("main")).findByText("live token")).toBeDefined();

    await act(async () => {
      fireEvent.keyDown(document, { key: "k", metaKey: true });
    });

    const search = await screen.findByLabelText("Search commands");
    fireEvent.change(search, { target: { value: "Other" } });
    fireEvent.click(await screen.findByRole("button", { name: /^Other Workspace/ }));

    expect(
      vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "set_active_workspace")
    ).toHaveLength(1);
    expect(screen.queryByLabelText("Search commands")).toBeNull();
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Switch workspace" }).textContent).toContain(
        "Other Workspace"
      );
    });
  });

  it("persists a manual rename and preserves it when automatic naming finishes later", async () => {
    let finishTitle: ((title: string) => void) | undefined;
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "create_session") return { id: "sess-backend-1" };
      if (cmd === "generate_session_title")
        return new Promise<string>((resolve) => {
          finishTitle = resolve;
        });
      if (cmd === "update_session_title") return undefined;
      return handleCommonInvoke(cmd, args);
    });

    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    await startTask("Backend session prompt");

    // Complete the stream so session.isStreaming becomes false
    await act(async () => {
      triggerEvent("llm-done", { response: "Hello back" });
    });

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Edit session title" })).toBeDefined();
    });

    // Edit title
    fireEvent.click(screen.getByRole("button", { name: "Edit session title" }));
    const input = (await screen.findByRole("textbox", {
      name: "Session title",
    })) as HTMLInputElement;
    fireEvent.change(input, { target: { value: "Persisted Session Title" } });
    fireEvent.keyDown(input, { key: "Enter" });

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Edit session title" }).textContent).toBe(
        "Persisted Session Title"
      );
    });

    // update_session_title invoke SHOULD have been called
    expect(invoke).toHaveBeenCalledWith("update_session_title", {
      sessionId: "sess-backend-1",
      title: "Persisted Session Title",
    });
    await act(async () => {
      finishTitle?.("Late automatic title");
    });
    expect(screen.getByRole("button", { name: "Edit session title" }).textContent).toBe(
      "Persisted Session Title"
    );

    const composer = screen.getByRole("textbox", { name: "Message input" });
    fireEvent.change(composer, { target: { value: "A follow-up message" } });
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Send message" })));
    expect(
      vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "generate_session_title")
    ).toHaveLength(1);
  });

  it("rolls back the current rename and shows an error when update_session_title fails", async () => {
    let rejectRename: ((error: Error) => void) | null = null;

    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "create_session") return { id: "sess-backend-1" };
      if (cmd === "update_session_title") {
        return new Promise<void>((_resolve, reject) => {
          rejectRename = reject;
        });
      }
      return handleCommonInvoke(cmd, args);
    });

    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    await startTask("Backend session prompt");

    await act(async () => {
      triggerEvent("llm-done", { response: "Hello back" });
    });

    const editButton = () => screen.getByRole("button", { name: "Edit session title" });
    await waitFor(() => {
      expect(editButton().hasAttribute("disabled")).toBe(false);
    });

    fireEvent.click(editButton());
    const input = (await screen.findByRole("textbox", {
      name: "Session title",
    })) as HTMLInputElement;
    fireEvent.change(input, { target: { value: "Rejected Rename" } });
    fireEvent.keyDown(input, { key: "Enter" });

    await waitFor(() => {
      expect(editButton().textContent).toBe("Rejected Rename");
    });

    await act(async () => {
      rejectRename?.(new Error("database write failed"));
    });

    await waitFor(() => {
      expect(editButton().textContent).toBe("Backend session prompt");
    });
    expect(
      await screen.findByText("Failed to rename session: Error: database write failed")
    ).toBeDefined();
  });

  it("serializes newer renames after an older update_session_title failure", async () => {
    // Controllable pending promises for each rename request, resolved in order.
    let firstReject: ((error: Error) => void) | null = null;
    let secondResolve: (() => void) | null = null;
    const titleInvokes: string[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "create_session") return { id: "sess-backend-1" };
      if (cmd === "update_session_title") {
        const title = (args as { title: string }).title;
        titleInvokes.push(title);
        if (title === "First Rename") {
          return new Promise<void>((_resolve, reject) => {
            firstReject = reject;
          });
        }
        if (title === "Second Rename") {
          return new Promise<void>((resolve) => {
            secondResolve = resolve;
          });
        }
        return undefined;
      }
      return handleCommonInvoke(cmd, args);
    });

    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    await startTask("Backend session prompt");

    // Complete the stream so session.isStreaming becomes false.
    await act(async () => {
      triggerEvent("llm-done", { response: "Hello back" });
    });

    const editButton = () => screen.getByRole("button", { name: "Edit session title" });
    await waitFor(() => {
      expect(editButton().hasAttribute("disabled")).toBe(false);
    });

    // First rename — request stays in flight.
    fireEvent.click(editButton());
    let input = (await screen.findByRole("textbox", {
      name: "Session title",
    })) as HTMLInputElement;
    fireEvent.change(input, { target: { value: "First Rename" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(titleInvokes).toContain("First Rename"));

    // Second rename supersedes the first before the first settles.
    await waitFor(() => {
      expect(editButton().hasAttribute("disabled")).toBe(false);
    });
    fireEvent.click(editButton());
    input = (await screen.findByRole("textbox", {
      name: "Session title",
    })) as HTMLInputElement;
    fireEvent.change(input, { target: { value: "Second Rename" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(titleInvokes).toEqual(["First Rename"]);

    // The first request fails. The newer optimistic title must be preserved.
    await act(async () => {
      firstReject?.(new Error("network down"));
    });
    await waitFor(() => expect(titleInvokes).toEqual(["First Rename", "Second Rename"]));
    const resolveSecond = secondResolve as (() => void) | null;
    if (resolveSecond) {
      await act(async () => {
        resolveSecond();
      });
    }

    await waitFor(() => {
      expect(editButton().textContent).toBe("Second Rename");
    });
  });

  it("synchronizes autonomy mode between SettingsStudio and TopBar", async () => {
    let policy = {
      mode: "ask" as "ask" | "auto",
      allowed_patterns: [] as string[],
      reject_patterns: ["rm *"],
    };

    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "create_session") return { id: "autonomy-sync-session" };
      if (cmd === "get_approval_policy") return policy;
      if (cmd === "set_autonomy_mode") {
        const mode = (args as { mode: "ask" | "auto" }).mode;
        policy = { ...policy, mode };
        return policy;
      }
      return handleCommonInvoke(cmd, args);
    });

    render(
      <WorkspacesProvider>
        <AppShell />
      </WorkspacesProvider>
    );

    await openTaskSetup();
    await act(async () =>
      fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
    );

    const topBarToggle = await screen.findByTestId("topbar-autonomy-toggle");
    await waitFor(() => {
      expect(topBarToggle.textContent).toContain("Ask");
    });

    // Open Settings -> Autonomy & Guardrails -> switch to Auto Mode.
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    fireEvent.click(await screen.findByRole("button", { name: /Autonomy & Guardrails/i }));
    fireEvent.click(await screen.findByRole("button", { name: /Auto Mode/i }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("set_autonomy_mode", { mode: "auto" });
      expect(topBarToggle.textContent).toContain("Auto");
    });

    // Clicking TopBar's autonomy toggle now switches from Auto back to Ask.
    fireEvent.click(topBarToggle);

    await waitFor(() => {
      expect(invoke).toHaveBeenLastCalledWith("set_autonomy_mode", { mode: "ask" });
      expect(topBarToggle.textContent).toContain("Ask");
    });
  });
  describe("workspace last model memory", () => {
    const twoModelAvailability = {
      providers: [
        {
          provider: "openai",
          display_name: "OpenAI",
          auth_type: "api_key",
          credentialed: true,
          visible: true,
          model_fetch_status: "success",
          model_count: 1,
        },
        {
          provider: "anthropic",
          display_name: "Anthropic",
          auth_type: "api_key",
          credentialed: true,
          visible: true,
          model_fetch_status: "success",
          model_count: 1,
        },
      ],
      available_models: [
        { provider: "openai", model: "gpt-4o" },
        { provider: "anthropic", model: "claude-sonnet" },
      ],
      warnings: [],
    };

    function seedMemory(memory: Record<string, unknown>) {
      window.localStorage.setItem("gospel.workspaceLastModel", JSON.stringify(memory));
    }

    function readMemory() {
      return JSON.parse(window.localStorage.getItem("gospel.workspaceLastModel") ?? "{}");
    }

    function workspaceContext() {
      let activeWorkspace = sampleWorkspace;
      const workspaces = [sampleWorkspace, otherWorkspace];
      return {
        workspaces,
        getActiveWorkspace: () => activeWorkspace,
        setActiveWorkspace: (id: string) => {
          activeWorkspace = workspaces.find((workspace) => workspace.id === id) ?? activeWorkspace;
        },
      };
    }

    async function switchWorkspaceAndStartTask(workspaceName: string) {
      fireEvent.click(screen.getByRole("button", { name: "Switch workspace" }));
      const targetButton = await screen.findByRole("button", {
        name: new RegExp(`^${workspaceName}`),
      });
      await act(async () => {
        fireEvent.click(targetButton);
      });
      await waitFor(() =>
        expect(screen.getByRole("button", { name: "Switch workspace" }).textContent).toContain(
          workspaceName
        )
      );

      fireEvent.click(
        within(screen.getByTestId("task-rail")).getByRole("button", { name: "New task" })
      );
      await waitFor(() =>
        expect(
          (screen.getByRole("button", { name: "Continue to chat" }) as HTMLButtonElement).disabled
        ).toBe(false)
      );
      await act(async () =>
        fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
      );
    }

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

    it("creates the task with the workspace's remembered model instead of the startup default", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
        if (cmd === "get_model_availability") return twoModelAvailability;
        if (cmd === "create_session") return { id: "remembered-model-task" };
        return handleCommonInvoke(cmd, args);
      });
      seedMemory({
        "ws-1": { provider: "anthropic", model: "claude-sonnet", variant: null },
      });

      render(
        <WorkspacesProvider>
          <AppShell />
        </WorkspacesProvider>
      );
      await openTaskSetup();
      await act(async () =>
        fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
      );

      await waitFor(() =>
        expect(invoke).toHaveBeenCalledWith(
          "create_session",
          expect.objectContaining({
            workspaceId: "ws-1",
            provider: "anthropic",
            model: "claude-sonnet",
          })
        )
      );
      // Merely launching the app must not rewrite the workspace's memory.
      expect(readMemory()["ws-1"]).toEqual({
        provider: "anthropic",
        model: "claude-sonnet",
        variant: null,
      });
    });

    it("restores the remembered model after switching workspaces in the draft view", async () => {
      const ctx = workspaceContext();
      vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
        if (cmd === "get_model_availability") return twoModelAvailability;
        if (cmd === "create_session") return { id: "switched-workspace-task" };
        return handleCommonInvoke(cmd, args, ctx);
      });
      seedMemory({
        "ws-2": { provider: "anthropic", model: "claude-sonnet", variant: null },
      });

      render(
        <WorkspacesProvider>
          <AppShell />
        </WorkspacesProvider>
      );
      await waitFor(() =>
        expect(screen.getByRole("button", { name: "Switch workspace" }).textContent).toContain(
          sampleWorkspace.name
        )
      );

      await switchWorkspaceAndStartTask(otherWorkspace.name);

      await waitFor(() =>
        expect(invoke).toHaveBeenCalledWith(
          "create_session",
          expect.objectContaining({
            workspaceId: "ws-2",
            provider: "anthropic",
            model: "claude-sonnet",
          })
        )
      );
      // The other workspace's memory must survive the round trip untouched.
      expect(readMemory()["ws-2"]).toEqual({
        provider: "anthropic",
        model: "claude-sonnet",
        variant: null,
      });
    });

    it("restores ws-1's remembered model when returning after viewing a session in ws-2", async () => {
      const ctx = workspaceContext();
      const otherSession = {
        id: "other-ws-session",
        title: "Other workspace task",
        provider: "openai",
        model: "gpt-4o",
        status: "active",
        workspace_id: otherWorkspace.id,
        updated_at: "2026-11-01 15:18:26",
      };
      vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
        if (cmd === "get_model_availability") return twoModelAvailability;
        if (cmd === "list_sessions") {
          const workspaceId = (args as { workspaceId?: string } | undefined)?.workspaceId;
          return workspaceId === otherWorkspace.id ? [otherSession] : [];
        }
        if (cmd === "get_session") {
          return {
            session_id: otherSession.id,
            messages: [],
            total_messages: 0,
            transcript_start: 0,
          };
        }
        if (cmd === "create_session") return { id: "returned-ws1-task" };
        return handleCommonInvoke(cmd, args, ctx);
      });
      seedMemory({
        "ws-1": { provider: "anthropic", model: "claude-sonnet", variant: null },
      });

      render(
        <WorkspacesProvider>
          <AppShell />
        </WorkspacesProvider>
      );
      await waitFor(() =>
        expect(screen.getByRole("button", { name: "Switch workspace" }).textContent).toContain(
          sampleWorkspace.name
        )
      );

      // Open a session belonging to ws-2 (which switches active workspace to ws-2).
      const overview = screen.getByRole("main", { name: "Command center" });
      await act(async () => {
        fireEvent.click(
          await within(overview).findByRole("button", {
            name: "Open Other workspace task in Other Workspace",
          })
        );
      });
      await waitFor(() =>
        expect(screen.getByRole("button", { name: "Switch workspace" }).textContent).toContain(
          otherWorkspace.name
        )
      );

      // Switch back to ws-1 and start a new task; ws-1's remembered model should restore.
      await switchWorkspaceAndStartTask(sampleWorkspace.name);

      await waitFor(() =>
        expect(invoke).toHaveBeenCalledWith(
          "create_session",
          expect.objectContaining({
            workspaceId: "ws-1",
            provider: "anthropic",
            model: "claude-sonnet",
          })
        )
      );
      expect(readMemory()["ws-1"]).toEqual({
        provider: "anthropic",
        model: "claude-sonnet",
        variant: null,
      });
    });

    it("uses the target workspace's remembered model from NewTaskForm without clobbering the source workspace", async () => {
      const ctx = workspaceContext();
      vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
        if (cmd === "get_model_availability") return twoModelAvailability;
        if (cmd === "create_session") return { id: "picker-other-ws-task" };
        return handleCommonInvoke(cmd, args, ctx);
      });
      seedMemory({
        "ws-1": { provider: "openai", model: "gpt-4o", variant: null },
        "ws-2": { provider: "anthropic", model: "claude-sonnet", variant: null },
      });

      render(
        <WorkspacesProvider>
          <AppShell />
        </WorkspacesProvider>
      );
      await openTaskSetup();
      fireEvent.click(screen.getByRole("combobox", { name: "Workspace" }));
      fireEvent.click(await screen.findByRole("option", { name: /Other Workspace/ }));
      await act(async () =>
        fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
      );

      await waitFor(() =>
        expect(invoke).toHaveBeenCalledWith(
          "create_session",
          expect.objectContaining({
            workspaceId: "ws-2",
            provider: "anthropic",
            model: "claude-sonnet",
          })
        )
      );
      expect(readMemory()["ws-1"]).toEqual({
        provider: "openai",
        model: "gpt-4o",
        variant: null,
      });
      expect(readMemory()["ws-2"]).toEqual({
        provider: "anthropic",
        model: "claude-sonnet",
        variant: null,
      });
    });

    it("keeps the active draft and its pending selection when a history refresh omits drafts", async () => {
      const save = deferred<void>();
      vi.mocked(invoke).mockImplementation(async (cmd, args) => {
        if (cmd === "get_model_availability") return twoModelAvailability;
        if (cmd === "create_session") return { id: "active-draft" };
        if (cmd === "list_sessions") return [];
        if (cmd === "update_session_model_selection") return save.promise;
        return handleCommonInvoke(cmd, args);
      });
      render(
        <WorkspacesProvider>
          <AppShell />
        </WorkspacesProvider>
      );
      await openTaskSetup();
      await act(async () =>
        fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
      );
      const input = screen.getByRole("textbox", { name: "Message input" });
      fireEvent.change(input, { target: { value: "draft prompt" } });
      fireEvent.click(screen.getByRole("button", { name: "Select model" }));
      fireEvent.click(screen.getByRole("option", { name: /claude-sonnet/ }));
      expect(invoke).toHaveBeenCalledWith(
        "update_session_model_selection",
        expect.objectContaining({ sessionId: "active-draft" })
      );
      vi.mocked(invoke).mockClear();
      await act(async () => triggerEvent("sessions-auto-archived", 1));
      expect(invoke).toHaveBeenCalledWith("list_sessions", { workspaceId: "ws-1" });
      expect(screen.getByRole("button", { name: "Select model" }).textContent).toContain(
        "claude-sonnet"
      );
      fireEvent.keyDown(input, { key: "Enter" });
      expect(screen.getByDisplayValue("draft prompt")).toBeTruthy();
      expect(invoke).not.toHaveBeenCalledWith("complete_streaming", expect.anything());
      await act(async () => save.resolve());
      await act(async () => fireEvent.keyDown(input, { key: "Enter" }));
      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({
          sessionId: "active-draft",
          model: "claude-sonnet",
          prompt: "draft prompt",
        })
      );
    });

    it("rolls back workspace last model memory when update_session_model_selection fails", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
        if (cmd === "get_model_availability") return twoModelAvailability;
        if (cmd === "create_session") return { id: "rollback-model-task" };
        if (cmd === "update_session_model_selection") {
          throw new Error("save failed");
        }
        return handleCommonInvoke(cmd, args);
      });
      seedMemory({
        "ws-1": { provider: "openai", model: "gpt-4o", variant: null },
      });

      render(
        <WorkspacesProvider>
          <AppShell />
        </WorkspacesProvider>
      );
      await openTaskSetup();
      await act(async () =>
        fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
      );
      await screen.findByRole("textbox", { name: "Message input" });

      fireEvent.click(screen.getByRole("button", { name: "Select model" }));
      await act(async () => {
        fireEvent.click(screen.getByRole("option", { name: /claude-sonnet/ }));
      });

      await waitFor(() => expect(screen.getByText(/Failed to update session model/)).toBeDefined());
      expect(readMemory()["ws-1"]).toEqual({
        provider: "openai",
        model: "gpt-4o",
        variant: null,
      });
    });

    const reviewer = {
      name: "reviewer",
      description: "Review",
      source: "Workspace",
      tools: [],
      skills: [],
      network: false,
    };

    it("keeps a confirmed agent clear when an older session list arrives late", async () => {
      const record = {
        id: "existing",
        title: "Review task",
        agent_id: "reviewer",
        provider: "openai",
        model: "gpt-4o",
        workspace_id: sampleWorkspace.id,
        status: "active",
        updated_at: "2026-11-01 15:18:26",
      };
      let delayed = false;
      let release!: () => void;
      vi.mocked(invoke).mockImplementation(async (cmd, args) => {
        if (cmd === "list_sessions") {
          if (delayed)
            return new Promise((resolve) => {
              release = () => resolve([{ ...record, title: "Updated title" }]);
            });
          return [record];
        }
        if (cmd === "get_session")
          return {
            id: record.id,
            display_transcript: "[]",
            transcript_start: 0,
            transcript_total: 0,
            user_turn_total: 0,
          };
        if (cmd === "list_agents") return [reviewer];
        return handleCommonInvoke(cmd, args);
      });
      render(
        <WorkspacesProvider>
          <AppShell />
        </WorkspacesProvider>
      );
      const rail = within(screen.getByTestId("task-rail"));
      fireEvent.click(await rail.findByText(record.title));
      const select = (await screen.findByLabelText("Select agent")) as HTMLSelectElement;
      await waitFor(() => expect(select.disabled).toBe(false));
      expect(select.value).toBe("reviewer");
      delayed = true;
      await act(async () => triggerEvent("sessions-auto-archived", 1));
      await act(async () => fireEvent.change(select, { target: { value: "" } }));
      expect(invoke).toHaveBeenCalledWith("set_session_agent", {
        sessionId: record.id,
        agentId: null,
      });
      await act(async () => release());
      await rail.findByText("Updated title");
      expect(select.value).toBe("");
    });

    it("sends with the last saved agent after a rejected change", async () => {
      let rejectChange!: () => void;
      vi.mocked(invoke).mockImplementation(async (cmd, args) => {
        if (cmd === "list_agents") return [reviewer];
        if (cmd === "create_session") return { id: "agent-task" };
        if (cmd === "set_session_agent" && (args as { agentId: string | null }).agentId === null) {
          return new Promise((_, reject) => {
            rejectChange = () => reject(new Error("write failed"));
          });
        }
        return handleCommonInvoke(cmd, args);
      });
      render(
        <WorkspacesProvider>
          <AppShell />
        </WorkspacesProvider>
      );
      await openTaskSetup();
      await act(async () =>
        fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
      );
      const select = (await screen.findByLabelText("Select agent")) as HTMLSelectElement;
      const input = screen.getByRole("textbox", { name: "Message input" }) as HTMLTextAreaElement;
      await act(async () => fireEvent.change(select, { target: { value: "reviewer" } }));
      expect(select.value).toBe("reviewer");
      fireEvent.change(select, { target: { value: "" } });
      const blocked = input.disabled;
      await act(async () => rejectChange());
      await screen.findByText(/Failed to save agent selection/);
      fireEvent.change(input, { target: { value: "hello" } });
      await act(async () => fireEvent.click(screen.getByRole("button", { name: "Send message" })));
      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({ sessionId: "agent-task", agentId: "reviewer" })
      );
      expect(select.value).toBe("reviewer");
      expect(blocked).toBe(true);
    });

    it("displays discovered agents when typing @ in chat and delegates on send", async () => {
      vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
        if (cmd === "list_agents") {
          return [
            {
              name: "code-review",
              description: "Orchestrated multi-angle code reviewer.",
              source: "BuiltIn",
              tools: ["read_file", "search_code"],
              skills: [],
              network: false,
              orchestration: "code_review",
            },
          ];
        }
        if (cmd === "create_session") return { id: "agent-mention-task" };
        return handleCommonInvoke(cmd, args);
      });

      render(
        <WorkspacesProvider>
          <AppShell />
        </WorkspacesProvider>
      );
      await openTaskSetup();
      await act(async () =>
        fireEvent.click(screen.getByRole("button", { name: "Continue to chat" }))
      );
      const input = (await screen.findByRole("textbox", {
        name: "Message input",
      })) as HTMLTextAreaElement;

      fireEvent.change(input, { target: { value: "@" } });
      const reviewOption = await screen.findByRole("button", { name: /@code-review/ });
      expect(reviewOption.textContent).toContain("Orchestrator");
      fireEvent.click(reviewOption);
      expect(input.value).toBe("@code-review ");

      fireEvent.change(input, { target: { value: "@code-review PR #342" } });
      await act(async () => fireEvent.click(screen.getByRole("button", { name: "Send message" })));

      expect(invoke).toHaveBeenCalledWith(
        "complete_streaming",
        expect.objectContaining({
          sessionId: "agent-mention-task",
          delegatedAgent: { name: "code-review", task: "PR #342" },
        })
      );
    });
  });
});
