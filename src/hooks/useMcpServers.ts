import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import type {
  CreateMcpServerRequest,
  McpApplyImportResult,
  McpImportPreview,
  McpServer,
  UpdateMcpServerRequest,
} from "../types";

function replaceServer(servers: McpServer[], updated: McpServer) {
  return servers.map((server) => (server.id === updated.id ? updated : server));
}

export function useMcpServers(active: boolean) {
  const [servers, setServers] = useState<McpServer[]>([]);
  const [loading, setLoading] = useState(false);
  const [savingId, setSavingId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [importPreview, setImportPreview] = useState<McpImportPreview | null>(null);
  const mountedRef = useRef(true);
  const generationRef = useRef(0);
  const previewRequest = useRef(0);

  const canCommit = useCallback((generation: number) => {
    return mountedRef.current && generationRef.current === generation;
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      generationRef.current += 1;
    };
  }, []);

  const reload = useCallback(async () => {
    const generation = generationRef.current;
    setLoading(true);
    setError(null);
    try {
      const next = await invoke<McpServer[]>("list_mcp_servers");
      if (!canCommit(generation)) return;
      setServers(next);
    } catch (e) {
      if (!canCommit(generation)) return;
      setError(`Failed to load MCP servers: ${e}`);
    } finally {
      if (canCommit(generation)) setLoading(false);
    }
  }, [canCommit]);

  useEffect(() => {
    if (!active) {
      generationRef.current += 1;
      setImportPreview(null);
      setLoading(false);
      return;
    }
    void reload();
  }, [active, reload]);

  const setEnabled = useCallback(async (server: McpServer, enabled: boolean) => {
    setSavingId(server.id);
    setError(null);
    try {
      const updated = await invoke<McpServer>("set_mcp_server_enabled", {
        kind: server.kind,
        id: server.id,
        enabled,
      });
      setServers((current) => replaceServer(current, updated));
    } catch (e) {
      setError(`Failed to update MCP server: ${e}`);
    } finally {
      setSavingId(null);
    }
  }, []);

  const trust = useCallback(async (server: McpServer) => {
    setSavingId(server.id);
    setError(null);
    try {
      const updated = await invoke<McpServer>("trust_mcp_server", { id: server.id });
      setServers((current) => replaceServer(current, updated));
    } catch (e) {
      setError(`Failed to trust MCP server: ${e}`);
    } finally {
      setSavingId(null);
    }
  }, []);

  const revokeTrust = useCallback(async (server: McpServer) => {
    setSavingId(server.id);
    setError(null);
    try {
      const updated = await invoke<McpServer>("revoke_trust_mcp_server", { id: server.id });
      setServers((current) => replaceServer(current, updated));
    } catch (e) {
      setError(`Failed to revoke MCP server trust: ${e}`);
    } finally {
      setSavingId(null);
    }
  }, []);

  const refresh = useCallback(async (server: McpServer) => {
    setSavingId(server.id);
    setError(null);
    try {
      const updated = await invoke<McpServer>("refresh_mcp_server", {
        kind: server.kind,
        id: server.id,
      });
      setServers((current) => replaceServer(current, updated));
    } catch (e) {
      setError(`Failed to refresh MCP server: ${e}`);
    } finally {
      setSavingId(null);
    }
  }, []);

  /**
   * "Add and connect": create the server, approve it, and enable it — each
   * backend transition already handles connect/teardown, so enabling is the
   * step that performs the handshake. Returns the final server row.
   */
  const addAndConnect = useCallback(
    async (
      request: CreateMcpServerRequest,
      options?: { retryId?: string; onCreated: (id: string) => void }
    ): Promise<McpServer> => {
      setLoading(true);
      setError(null);
      try {
        let id = options?.retryId;
        if (id) {
          const updated = await invoke<McpServer>("update_mcp_server", { id, request });
          setServers((current) => replaceServer(current, updated));
        } else {
          const created = await invoke<McpServer>("create_mcp_server", { request });
          id = created.id;
          options?.onCreated(id);
          setServers((current) => [...current, created]);
        }
        const trusted = await invoke<McpServer>("trust_mcp_server", { id });
        setServers((current) => replaceServer(current, trusted));
        const enabled = await invoke<McpServer>("set_mcp_server_enabled", {
          kind: trusted.kind,
          id: trusted.id,
          enabled: true,
        });
        setServers((current) => replaceServer(current, enabled));
        return enabled;
      } catch (e) {
        setError(`Failed to add MCP server: ${e}`);
        throw e;
      } finally {
        setLoading(false);
      }
    },
    []
  );

  /** Open the OAuth browser flow, wait for the callback, then connect. */
  const startOAuth = useCallback(async (server: McpServer) => {
    setSavingId(server.id);
    setError(null);
    try {
      const updated = await invoke<McpServer>("start_mcp_server_oauth", { id: server.id });
      setServers((current) => replaceServer(current, updated));
      return updated;
    } catch (e) {
      setError(`Sign-in failed: ${e}`);
      throw e;
    } finally {
      setSavingId(null);
    }
  }, []);

  const logoutOAuth = useCallback(async (server: McpServer) => {
    setSavingId(server.id);
    setError(null);
    try {
      const updated = await invoke<McpServer>("logout_mcp_server_oauth", { id: server.id });
      setServers((current) => replaceServer(current, updated));
    } catch (e) {
      setError(`Failed to sign out: ${e}`);
    } finally {
      setSavingId(null);
    }
  }, []);

  const update = useCallback(async (id: string, request: UpdateMcpServerRequest) => {
    setSavingId(id);
    setError(null);
    try {
      const updated = await invoke<McpServer>("update_mcp_server", { id, request });
      setServers((current) => replaceServer(current, updated));
    } catch (e) {
      setError(`Failed to update MCP server: ${e}`);
      throw e;
    } finally {
      setSavingId(null);
    }
  }, []);

  const remove = useCallback(async (server: McpServer) => {
    setSavingId(server.id);
    setError(null);
    try {
      await invoke("delete_mcp_server", { id: server.id });
      setServers((current) => current.filter((item) => item.id !== server.id));
    } catch (e) {
      setError(`Failed to delete MCP server: ${e}`);
    } finally {
      setSavingId(null);
    }
  }, []);

  const previewImport = useCallback(
    async (sourcePath: string) => {
      const generation = generationRef.current;
      const request = ++previewRequest.current;
      const current = () => canCommit(generation) && request === previewRequest.current;
      setImportPreview(null);
      setLoading(true);
      setError(null);
      try {
        const preview = await invoke<McpImportPreview>("preview_import_mcp_servers", {
          sourcePath,
        });
        if (current()) setImportPreview(preview);
      } catch (e) {
        if (current()) setError(`Failed to preview MCP import: ${e}`);
      } finally {
        if (current()) setLoading(false);
      }
    },
    [canCommit]
  );

  const applyImport = useCallback(
    async (
      token: string,
      selectedExternalIds: string[],
      overwriteExisting: boolean
    ): Promise<McpApplyImportResult | null> => {
      setLoading(true);
      setError(null);
      try {
        const result = await invoke<McpApplyImportResult>("apply_import_mcp_servers", {
          request: { token, selectedExternalIds, overwriteExisting },
        });
        setImportPreview(null);
        await reload();
        return result;
      } catch (e) {
        setError(`Failed to apply MCP import: ${e}`);
        return null;
      } finally {
        setLoading(false);
      }
    },
    [reload]
  );

  const builtInServers = servers.filter((server) => server.kind === "built_in");
  const customServers = servers.filter((server) => server.kind === "custom");

  return {
    servers,
    builtInServers,
    customServers,
    loading,
    savingId,
    error,
    importPreview,
    setImportPreview,
    reload,
    setEnabled,
    trust,
    revokeTrust,
    refresh,
    addAndConnect,
    startOAuth,
    logoutOAuth,
    update,
    remove,
    previewImport,
    applyImport,
  };
}
