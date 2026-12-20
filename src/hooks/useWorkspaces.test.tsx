import { invoke } from "@tauri-apps/api/core";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Workspace } from "../types";
import { useWorkspaces, WorkspacesProvider } from "./useWorkspaces";

const FIRST_WORKSPACE: Workspace = {
  id: "workspace-1",
  name: "First",
  path: "/workspaces/first",
  sessionCount: 0,
};

const SECOND_WORKSPACE: Workspace = {
  id: "workspace-2",
  name: "Second",
  path: "/workspaces/second",
  sessionCount: 0,
};

function wrapper({ children }: { children: ReactNode }) {
  return <WorkspacesProvider>{children}</WorkspacesProvider>;
}

describe("WorkspacesProvider", () => {
  let activeWorkspace: Workspace;

  beforeEach(() => {
    activeWorkspace = FIRST_WORKSPACE;
    vi.mocked(invoke).mockImplementation(async (command, args) => {
      switch (command) {
        case "list_workspaces":
          return [FIRST_WORKSPACE, SECOND_WORKSPACE];
        case "get_active_workspace":
          return activeWorkspace;
        case "set_active_workspace":
          activeWorkspace =
            (args as { id?: string } | undefined)?.id === SECOND_WORKSPACE.id
              ? SECOND_WORKSPACE
              : FIRST_WORKSPACE;
          return undefined;
        default:
          return undefined;
      }
    });
  });

  afterEach(() => {
    cleanup();
  });

  it("ignores an earlier snapshot that arrives after a confirmed switch", async () => {
    const { result } = renderHook(useWorkspaces, { wrapper });
    await waitFor(() => expect(result.current.loading).toBe(false));
    let release!: (items: Workspace[]) => void;
    vi.mocked(invoke).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          release = resolve;
        })
    );
    const stale = result.current.refresh();
    await act(async () => {
      expect(await result.current.switchWorkspace(SECOND_WORKSPACE.id)).toBe(true);
      release([FIRST_WORKSPACE]);
      await stale;
    });
    expect(result.current.activeWorkspace).toEqual(SECOND_WORKSPACE);
    expect(result.current.workspaces).toContainEqual(SECOND_WORKSPACE);
  });

  it("does not confirm a switch after a failed read and recovers on refresh", async () => {
    const { result } = renderHook(useWorkspaces, { wrapper });
    await waitFor(() => expect(result.current.loading).toBe(false));
    vi.mocked(invoke)
      .mockImplementationOnce(async () => {
        activeWorkspace = SECOND_WORKSPACE;
      })
      .mockRejectedValueOnce(new Error("read failed"));
    await act(async () => {
      expect(await result.current.switchWorkspace(SECOND_WORKSPACE.id)).toBe(false);
    });
    expect(result.current.activeWorkspace).toBeNull();
    await act(() => result.current.refresh());
    expect(result.current.activeWorkspace).toEqual(SECOND_WORKSPACE);
  });

  it("releases queued workspace changes after a stalled readback", async () => {
    const { result } = renderHook(useWorkspaces, { wrapper });
    await waitFor(() => expect(result.current.loading).toBe(false));
    vi.useFakeTimers();
    try {
      vi.mocked(invoke)
        .mockResolvedValueOnce(undefined)
        .mockImplementationOnce(() => new Promise(() => {}));
      await act(async () => {
        const stalled = result.current.switchWorkspace(SECOND_WORKSPACE.id);
        const latest = result.current.switchWorkspace(FIRST_WORKSPACE.id);
        await vi.advanceTimersByTimeAsync(15_000);
        expect(await stalled).toBe(false);
        expect(await latest).toBe(true);
      });
      expect(result.current.loading).toBe(false);
      expect(result.current.activeWorkspace).toEqual(FIRST_WORKSPACE);
    } finally {
      vi.useRealTimers();
    }
  });

  it("orders overlapping writes by intent rather than IPC completion", async () => {
    const { result } = renderHook(useWorkspaces, { wrapper });
    await waitFor(() => expect(result.current.loading).toBe(false));
    let release!: () => void;
    vi.mocked(invoke).mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          release = () => {
            activeWorkspace = SECOND_WORKSPACE;
            resolve();
          };
        })
    );
    await act(async () => {
      const first = result.current.switchWorkspace(SECOND_WORKSPACE.id);
      const last = result.current.switchWorkspace(FIRST_WORKSPACE.id);
      await Promise.resolve();
      release();
      await Promise.all([first, last]);
    });
    expect(activeWorkspace).toBe(FIRST_WORKSPACE);
    expect(result.current.activeWorkspace).toEqual(FIRST_WORKSPACE);
  });

  it("shares workspace switches between independent consumers", async () => {
    const { result } = renderHook(
      () => ({
        appShell: useWorkspaces(),
        planOverlay: useWorkspaces(),
      }),
      { wrapper }
    );

    await waitFor(() => {
      expect(result.current.appShell.loading).toBe(false);
      expect(result.current.planOverlay.activeWorkspace).toEqual(FIRST_WORKSPACE);
    });

    await act(async () => {
      await result.current.appShell.switchWorkspace(SECOND_WORKSPACE.id);
    });

    expect(result.current.planOverlay.activeWorkspace).toEqual(SECOND_WORKSPACE);
  });
});
