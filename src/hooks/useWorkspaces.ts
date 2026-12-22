import { invoke } from "@tauri-apps/api/core";
import {
  createContext,
  createElement,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
} from "react";
import type { Workspace } from "../types";

interface UseWorkspacesReturn {
  workspaces: Workspace[];
  activeWorkspace: Workspace | null;
  loading: boolean;
  loadFailed: boolean;
  addWorkspace: (path: string) => Promise<Workspace | null>;
  removeWorkspace: (id: string) => Promise<boolean>;
  switchWorkspace: (id: string) => Promise<boolean>;
  trackWorkspaceWrite: (write: Promise<void>) => void;
  refresh: () => Promise<void>;
}

const WorkspacesContext = createContext<UseWorkspacesReturn | null>(null);

export function useTrackWorkspaceWrite() {
  return useContext(WorkspacesContext)?.trackWorkspaceWrite;
}

async function withWorkspaceDeadline<T>(request: Promise<T>): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      request,
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error("Workspace request timed out")), 15_000);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

export function WorkspacesProvider({ children }: { children: ReactNode }) {
  const [workspaces, setWorkspaces] = useState<Workspace[]>([]);
  const [activeWorkspace, setActiveWorkspace] = useState<Workspace | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadFailed, setLoadFailed] = useState(false);
  const generation = useRef(0);
  const pending = useRef<Promise<unknown> | null>(null);
  const writes = useRef(new Set<Promise<void>>());
  const trackWorkspaceWrite = useCallback((write: Promise<void>) => {
    writes.current.add(write);
    const forget = () => writes.current.delete(write);
    void write.then(forget, forget);
  }, []);

  const readSnapshot = useCallback(async (request: number) => {
    try {
      const [list, active] = await withWorkspaceDeadline(
        Promise.all([
          invoke<Workspace[]>("list_workspaces"),
          invoke<Workspace | null>("get_active_workspace"),
        ])
      );
      if (request !== generation.current) return;
      if (active && !list.some((item) => item.id === active.id)) {
        throw new Error("Active workspace is missing from the workspace list.");
      }
      setWorkspaces(list);
      setActiveWorkspace(active);
      setLoadFailed(false);
      return { list, active };
    } catch (e) {
      if (request !== generation.current) return;
      setActiveWorkspace(null);
      setLoadFailed(true);
      console.error("Failed to load workspaces:", e);
    } finally {
      if (request === generation.current && !pending.current) setLoading(false);
    }
  }, []);

  const refresh = useCallback(async () => {
    if (pending.current) {
      await pending.current;
      return;
    }
    setLoading(true);
    await readSnapshot(++generation.current);
  }, [readSnapshot]);

  useEffect(() => {
    void refresh();
    return () => {
      generation.current++;
    };
  }, [refresh]);

  // Serialize the write AND its readback across the picker, tasks and archive batches.
  const mutate = useCallback(
    (write: () => Promise<string>, removing = false) => {
      const intent = ++generation.current;
      setLoading(true);
      const operation = async () => {
        // Session writes validate the active workspace when they reach the backend.
        if (writes.current.size) {
          try {
            await withWorkspaceDeadline(Promise.allSettled(writes.current));
          } catch {
            // Abort this intent. A late save must never trigger a workspace change.
            return null;
          }
        }
        let id: string | undefined;
        const writing = write();
        try {
          id = await withWorkspaceDeadline(writing);
        } catch (e) {
          console.error("Failed to update workspace:", e);
          // A timed-out IPC write cannot be cancelled. Reconcile again if it settles late.
          void writing.then(
            async () => {
              await pending.current;
              await refresh();
            },
            () => {}
          );
        }
        // Even a failed command can leave a partial change (add followed by select).
        const snapshot = await readSnapshot(intent);
        if (!snapshot || !id) return null;
        if (removing) return snapshot.list.some((ws) => ws.id === id) ? null : snapshot;
        return snapshot.active?.id === id ? snapshot : null;
      };
      const request = pending.current ? pending.current.then(operation) : operation();
      const tracked = request.finally(() => {
        if (pending.current === tracked) {
          pending.current = null;
          setLoading(false);
        }
      });
      pending.current = tracked;
      return tracked;
    },
    [readSnapshot, refresh]
  );

  const addWorkspace = useCallback(
    async (path: string) => {
      const snapshot = await mutate(async () => {
        const { id } = await invoke<Workspace>("add_workspace", { path });
        await invoke("set_active_workspace", { id });
        return id;
      });
      return snapshot?.active ?? null;
    },
    [mutate]
  );

  const removeWorkspace = useCallback(
    async (id: string) =>
      Boolean(
        await mutate(async () => {
          await invoke("remove_workspace", { id });
          return id;
        }, true)
      ),
    [mutate]
  );

  const switchWorkspace = useCallback(
    async (id: string) =>
      Boolean(
        await mutate(async () => {
          await invoke("set_active_workspace", { id });
          return id;
        })
      ),
    [mutate]
  );

  const value: UseWorkspacesReturn = {
    workspaces,
    activeWorkspace,
    loading,
    loadFailed,
    addWorkspace,
    removeWorkspace,
    switchWorkspace,
    trackWorkspaceWrite,
    refresh,
  };

  return createElement(WorkspacesContext.Provider, { value }, children);
}

export function useWorkspaces(): UseWorkspacesReturn {
  const context = useContext(WorkspacesContext);
  if (context === null) {
    throw new Error("useWorkspaces must be used within a WorkspacesProvider");
  }
  return context;
}
