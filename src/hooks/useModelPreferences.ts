import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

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

function parsePreferences(raw: string): StoredModelPreferences {
  const parsed: unknown = JSON.parse(raw);
  if (!parsed || typeof parsed !== "object") throw new Error("Invalid model preferences");
  const { favorites, hidden } = parsed as Partial<StoredModelPreferences>;
  if (!isStringArray(favorites) || !isStringArray(hidden)) {
    throw new Error("Invalid model preferences");
  }
  return { favorites, hidden };
}

type Edit = (current: StoredModelPreferences) => StoredModelPreferences;

export function useModelPreferences(onError?: (message: string) => void): ModelPreferences {
  const [stored, setStored] = useState<StoredModelPreferences>(EMPTY);
  const visible = useRef(EMPTY);
  const confirmed = useRef<StoredModelPreferences | null>(null);
  const pending = useRef<Edit[]>([]);
  const syncing = useRef(false);
  const mounted = useRef(false);
  const onErrorRef = useRef(onError);
  useEffect(() => {
    onErrorRef.current = onError;
  }, [onError]);

  // Rebase pending choices when the saved snapshot arrives or an edit fails.
  const publish = useCallback(() => {
    visible.current = pending.current.reduce(
      (value, edit) => edit(value),
      confirmed.current ?? EMPTY
    );
    setStored(visible.current);
  }, []);

  // Only a confirmed missing row permits migration. A failed read leaves the
  // baseline unknown, so the next interaction retries it before any write.
  const sync = useCallback(async () => {
    if (syncing.current) return;
    syncing.current = true;
    try {
      let migrate = false;
      if (!confirmed.current) {
        const raw = await invoke<string | null>("get_model_preferences");
        if (!mounted.current && !pending.current.length) return;
        const value = raw === null ? window.localStorage.getItem(LEGACY_STORAGE_KEY) : raw;
        confirmed.current = value === null ? EMPTY : parsePreferences(value);
        migrate = raw === null && value !== null;
        publish();
      }
      while (migrate || pending.current.length) {
        const edit = pending.current.shift();
        const next: StoredModelPreferences = edit ? edit(confirmed.current) : confirmed.current;
        migrate = false;
        try {
          await invoke("set_model_preferences", { value: JSON.stringify(next) });
          confirmed.current = next;
        } catch {
          publish();
          onErrorRef.current?.("Failed to save model preferences.");
        }
      }
    } catch {
      pending.current = [];
      publish();
      onErrorRef.current?.("Failed to load model preferences.");
    } finally {
      syncing.current = false;
    }
  }, [publish]);

  useEffect(() => {
    mounted.current = true;
    void sync();
    return () => {
      mounted.current = false;
    };
  }, [sync]);

  const toggle = useCallback(
    (key: keyof StoredModelPreferences, modelId: string) => {
      const enable = !visible.current[key].includes(modelId);
      const edit: Edit = (current) => {
        const ids = current[key];
        if (ids.includes(modelId) === enable) return current;
        return {
          ...current,
          [key]: enable ? [...ids, modelId] : ids.filter((id) => id !== modelId),
        };
      };
      pending.current.push(edit);
      visible.current = edit(visible.current);
      setStored(visible.current);
      void sync();
    },
    [sync]
  );

  const onToggleFavorite = useCallback((modelId: string) => toggle("favorites", modelId), [toggle]);
  const onToggleHidden = useCallback((modelId: string) => toggle("hidden", modelId), [toggle]);

  const favorites = useMemo(() => new Set(stored.favorites), [stored.favorites]);
  const hidden = useMemo(() => new Set(stored.hidden), [stored.hidden]);

  return useMemo(
    () => ({ favorites, hidden, onToggleFavorite, onToggleHidden }),
    [favorites, hidden, onToggleFavorite, onToggleHidden]
  );
}
