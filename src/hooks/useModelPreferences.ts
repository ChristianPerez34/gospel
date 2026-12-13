import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useState } from "react";

// Preferences now live in the app's SQLite config store so they survive app
// updates. The localStorage key is only read once, to migrate existing users.
const LEGACY_STORAGE_KEY = "gospel.modelPreferences";

interface StoredModelPreferences {
  favorites: string[];
  hidden: string[];
}

export interface ModelPreferences {
  favorites: ReadonlySet<string>;
  hidden: ReadonlySet<string>;
  onToggleFavorite: (modelId: string) => void;
  onToggleHidden: (modelId: string) => void;
}

const EMPTY: StoredModelPreferences = { favorites: [], hidden: [] };

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((item) => typeof item === "string");
}

function parsePreferences(raw: string | null | undefined): StoredModelPreferences | null {
  if (!raw) return null;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) return null;
    const { favorites, hidden } = parsed as Partial<StoredModelPreferences>;
    return {
      favorites: isStringArray(favorites) ? favorites : [],
      hidden: isStringArray(hidden) ? hidden : [],
    };
  } catch {
    return null;
  }
}

function legacyPreferences(): StoredModelPreferences | null {
  if (typeof window === "undefined") return null;
  try {
    return parsePreferences(window.localStorage.getItem(LEGACY_STORAGE_KEY));
  } catch {
    return null;
  }
}

async function persistPreferences(value: StoredModelPreferences): Promise<void> {
  try {
    await invoke("set_model_preferences", { value: JSON.stringify(value) });
  } catch {
    // Keep the in-memory state; the next toggle retries persistence.
  }
}

function toggleId(ids: string[], id: string): string[] {
  return ids.includes(id) ? ids.filter((existing) => existing !== id) : [...ids, id];
}

export function useModelPreferences(): ModelPreferences {
  const [stored, setStored] = useState<StoredModelPreferences>(EMPTY);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      let loaded: StoredModelPreferences | null = null;
      try {
        loaded = parsePreferences(await invoke<string | null>("get_model_preferences"));
      } catch {
        // Store unavailable; fall through to the legacy value.
      }
      if (cancelled) return;
      if (loaded) {
        setStored(loaded);
        return;
      }
      const legacy = legacyPreferences();
      if (legacy) {
        setStored(legacy);
        void persistPreferences(legacy);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const toggle = useCallback((key: keyof StoredModelPreferences, modelId: string) => {
    setStored((current) => {
      const next = { ...current, [key]: toggleId(current[key], modelId) };
      void persistPreferences(next);
      return next;
    });
  }, []);

  const onToggleFavorite = useCallback((modelId: string) => toggle("favorites", modelId), [toggle]);
  const onToggleHidden = useCallback((modelId: string) => toggle("hidden", modelId), [toggle]);

  const favorites = useMemo(() => new Set(stored.favorites), [stored.favorites]);
  const hidden = useMemo(() => new Set(stored.hidden), [stored.hidden]);

  return useMemo(
    () => ({ favorites, hidden, onToggleFavorite, onToggleHidden }),
    [favorites, hidden, onToggleFavorite, onToggleHidden]
  );
}
