import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import type { ProviderConfig, ProviderId } from "../components/ProviderSelector";
import { type AvailableModelVariant, type ModelOption, modelOptionId } from "../types";

interface ProviderAvailability {
  provider: ProviderId;
  display_name: string;
  auth_type: "api_key" | "oauth";
  is_custom?: boolean | null;
  credentialed: boolean;
  visible: boolean;
  model_fetch_status: string;
  model_count: number;
  error_kind?: string | null;
  error_detail?: string | null;
}

export interface ModelAvailabilitySnapshot {
  providers: ProviderAvailability[];
  available_models: AvailableModel[];
  empty_reason?: string | null;
  warnings: string[];
}

export interface SelectedModel {
  provider: string;
  model: string;
  variant?: string | null;
}

export interface AvailableModel {
  model: string;
  provider: string;
  variants?: AvailableModelVariant[];
}

const WORKSPACE_LAST_MODEL_KEY = "gospel.workspaceLastModel";

function readWorkspaceLastModels(): Record<string, SelectedModel> {
  const next = Object.create(null) as Record<string, SelectedModel>;
  if (typeof window === "undefined") return next;
  try {
    const raw = window.localStorage.getItem(WORKSPACE_LAST_MODEL_KEY);
    const parsed: unknown = raw ? JSON.parse(raw) : null;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return next;
    for (const [workspaceId, value] of Object.entries(parsed)) {
      if (!value || typeof value !== "object" || Array.isArray(value)) continue;
      const { provider, model, variant } = value as Partial<SelectedModel>;
      if (
        typeof provider === "string" &&
        provider.length > 0 &&
        typeof model === "string" &&
        model.length > 0 &&
        (variant === undefined || variant === null || typeof variant === "string")
      ) {
        next[workspaceId] = { provider, model, variant: variant ?? null };
      }
    }
  } catch {
    // Ignore malformed localStorage entries.
  }
  return next;
}

export function getWorkspaceLastModel(workspaceId: string): SelectedModel | null {
  if (!workspaceId) return null;
  return readWorkspaceLastModels()[workspaceId] ?? null;
}

export function saveWorkspaceLastModel(workspaceId: string, selection: SelectedModel): void {
  if (typeof window === "undefined" || !workspaceId) return;
  try {
    const next = readWorkspaceLastModels();
    next[workspaceId] = {
      provider: selection.provider,
      model: selection.model,
      variant: selection.variant ?? null,
    };
    window.localStorage.setItem(WORKSPACE_LAST_MODEL_KEY, JSON.stringify(next));
  } catch {
    // Ignore localStorage write failures in restricted contexts.
  }
}

export function resolveWorkspaceLastModel(
  stored: SelectedModel | null,
  available: Array<{
    provider: string;
    model: string;
    variants?: AvailableModelVariant[];
    configured?: boolean;
  }>
): SelectedModel | null {
  if (!stored) return null;
  const match = available.find(
    (item) =>
      item.model === stored.model &&
      item.provider.toLowerCase() === stored.provider.toLowerCase() &&
      item.configured !== false
  );
  if (!match) return null;
  const variant =
    stored.variant && match.variants?.some((v) => v.id === stored.variant && !v.deprecated)
      ? stored.variant
      : null;
  return { provider: match.provider, model: match.model, variant };
}

const DEFAULT_STARTUP_MODEL = {
  provider: "chatgpt",
  model: "gpt-5.6-sol",
} as const;

export function defaultStartupModel(availableModels: AvailableModel[]): AvailableModel | undefined {
  return (
    availableModels.find(
      (model) =>
        model.provider.toLowerCase() === DEFAULT_STARTUP_MODEL.provider &&
        model.model === DEFAULT_STARTUP_MODEL.model
    ) ?? availableModels[0]
  );
}

function providerConfigFromAvailability(
  provider: ProviderAvailability,
  existing?: ProviderConfig
): ProviderConfig {
  const isCredentialed = provider.credentialed;
  const isVisible = isCredentialed && provider.visible;
  return {
    id: provider.provider,
    name: provider.display_name,
    authType: provider.auth_type,
    credentialed: isCredentialed,
    visible: isVisible,
    modelFetchStatus: provider.model_fetch_status,
    modelCount: provider.model_count,
    errorKind: provider.error_kind ?? undefined,
    errorDetail: provider.error_detail ?? undefined,
    apiKey: isCredentialed ? "" : (existing?.apiKey ?? ""),
    enabled: isVisible,
    status: existing?.status ?? (isCredentialed ? "success" : "idle"),
    testMessage: existing?.testMessage ?? "",
    isOAuth: provider.auth_type === "oauth",
    isAuthenticated: provider.auth_type === "oauth" ? isCredentialed : undefined,
    isCustom: provider.is_custom === true,
  };
}

function buildModelOptions(models: AvailableModel[], providers: ProviderConfig[]): ModelOption[] {
  return models.map((m) => {
    const provider = providers.find((p) => p.id === (m.provider.toLowerCase() as ProviderId));
    return {
      id: modelOptionId(m.provider, m.model),
      name: m.model,
      provider: m.provider,
      providerLabel: provider?.name,
      model: m.model,
      variant: null,
      configured: provider?.credentialed ?? true,
      variants: m.variants ?? [],
    };
  });
}

interface UseModelAvailabilityOptions {
  onError?: (message: string) => void;
  onSuccess?: (message: string) => void;
}

export function useModelAvailability({ onError, onSuccess }: UseModelAvailabilityOptions = {}) {
  const [models, setModels] = useState<ModelOption[]>([]);
  const [providers, setProviders] = useState<ProviderConfig[]>([]);
  const [availabilitySnapshot, setAvailabilitySnapshot] =
    useState<ModelAvailabilitySnapshot | null>(null);
  const [isRefreshingModels, setIsRefreshingModels] = useState(false);
  const [availableModels, setAvailableModels] = useState<AvailableModel[]>([]);
  const [selectedModel, setSelectedModel] = useState<SelectedModel | null>(null);
  const pendingSync = useRef<Promise<ModelAvailabilitySnapshot> | null>(null);
  const availabilityRequestIdRef = useRef(0);
  const onErrorRef = useRef(onError);
  const onSuccessRef = useRef(onSuccess);
  onErrorRef.current = onError;
  onSuccessRef.current = onSuccess;

  const refreshModelAvailability = useCallback(async (forceRefresh = false) => {
    if (forceRefresh && pendingSync.current) return;
    const requestId = ++availabilityRequestIdRef.current;
    const isStaleRequest = () => requestId !== availabilityRequestIdRef.current;
    if (pendingSync.current) {
      // Sync captured the old provider settings. Read again after its cache
      // writes settle, even if sync failed, using only the latest settings.
      await pendingSync.current.catch(() => undefined);
      if (isStaleRequest()) return;
    }
    try {
      const request = invoke<ModelAvailabilitySnapshot>("get_model_availability", {
        forceRefresh,
      });
      if (forceRefresh) {
        pendingSync.current = request;
        setIsRefreshingModels(true);
      }
      const snapshot = await request;
      if (isStaleRequest()) return;
      setAvailabilitySnapshot(snapshot);
      setAvailableModels(snapshot.available_models);
      setProviders((current) =>
        snapshot.providers.map((provider) =>
          providerConfigFromAvailability(
            provider,
            current.find((p) => p.id === provider.provider)
          )
        )
      );
      if (forceRefresh) {
        const failedProvider = snapshot.providers.find(
          (p) => p.error_kind || p.model_fetch_status === "failed"
        );
        if (failedProvider) {
          onErrorRef.current?.(
            `${failedProvider.display_name}: ${failedProvider.error_detail || "Model refresh failed."}`
          );
        } else {
          onSuccessRef.current?.("Models refreshed.");
        }
      }
    } catch (e) {
      if (isStaleRequest()) return;
      if (forceRefresh) {
        onErrorRef.current?.(`Model refresh failed: ${e}`);
      } else {
        setAvailabilitySnapshot(null);
      }
    } finally {
      if (forceRefresh) {
        setIsRefreshingModels(false);
        pendingSync.current = null;
      }
    }
  }, []);

  useEffect(() => {
    void refreshModelAvailability();
  }, [refreshModelAvailability]);

  useEffect(() => {
    const nextModels = buildModelOptions(availableModels, providers);
    setModels(nextModels);
    if (nextModels.length === 0 || availableModels.length === 0) {
      setSelectedModel(null);
      return;
    }
    setSelectedModel((prev) => {
      if (prev) {
        const available = availableModels.find(
          (m) => m.model === prev.model && m.provider.toLowerCase() === prev.provider.toLowerCase()
        );
        if (available) {
          const variant =
            prev.variant && available.variants?.some((v) => v.id === prev.variant)
              ? prev.variant
              : null;
          return { provider: available.provider, model: available.model, variant };
        }
      }
      const defaultModel = defaultStartupModel(availableModels);
      return defaultModel
        ? { provider: defaultModel.provider, model: defaultModel.model, variant: null }
        : null;
    });
  }, [availableModels, providers]);

  return {
    models,
    providers,
    setProviders,
    availabilitySnapshot,
    isRefreshingModels,
    selectedModel,
    setSelectedModel,
    refreshModelAvailability,
  };
}
