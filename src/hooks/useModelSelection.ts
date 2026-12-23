import { invoke } from "@tauri-apps/api/core";
import { type Dispatch, type SetStateAction, useRef, useState } from "react";
import type { ModelOption, Session } from "../types";
import {
  getWorkspaceLastModel,
  resolveWorkspaceLastModel,
  type SelectedModel,
  saveWorkspaceLastModel,
} from "./useModelAvailability";
import { useTrackWorkspaceWrite } from "./useWorkspaces";

export function variantChoices(model: ModelOption | undefined, selected?: string | null) {
  const currentVariant = model?.variants?.find((variant) => variant.id === selected);
  const eligible = model?.variants?.filter((variant) => !variant.deprecated) ?? [];
  const variants =
    eligible.length || currentVariant
      ? [
          {
            id: null,
            name: "Default",
            description: `Provider default · ${model?.providerLabel ?? model?.provider}`,
          },
          ...eligible,
        ]
      : [];
  return { currentVariant, variants };
}

export function useModelSelection(
  models: ModelOption[],
  startup: SelectedModel | null,
  active: Session | undefined,
  workspaceId: string | undefined,
  locked: boolean,
  setSessions: Dispatch<SetStateAction<Session[]>>,
  onError?: (message: string) => void
) {
  // Session rows stay confirmed. Only the picker sees the latest queued choice.
  const [pending, setPending] = useState(new Map<string, SelectedModel>());
  const tails = useRef(new Map<string, Promise<void>>());
  const trackWorkspaceWrite = useTrackWorkspaceWrite();
  const changesDuringLoad = useRef(new Map<string, SelectedModel>());
  const sequence = useRef(0);
  const confirmedOrder = useRef(new Map<string, number>());
  const [draft, setDraft] = useState<{ workspace?: string; selection: SelectedModel }>();

  function forWorkspace(id?: string) {
    const preference =
      draft && draft.workspace === id ? draft.selection : id ? getWorkspaceLastModel(id) : null;
    return resolveWorkspaceLastModel(preference, models) ?? startup;
  }

  const optimistic = active && pending.get(active.id);
  const selectedModel = active
    ? (optimistic ?? {
        provider: active.provider,
        model: active.model,
        variant: active.variant ?? null,
      })
    : forWorkspace(workspaceId);

  function choose(next: SelectedModel) {
    if (locked) return;
    const order = ++sequence.current;
    const workspace = active ? active.workspaceId : workspaceId;
    function confirm() {
      if (active) {
        changesDuringLoad.current.set(active.id, next);
        setSessions((rows) =>
          rows.map((row) => (row.id === active.id ? { ...row, ...next } : row))
        );
      }
      // Different Sessions in the same workspace may finish in either order.
      if (workspace) {
        if ((confirmedOrder.current.get(workspace) ?? 0) > order) return;
        confirmedOrder.current.set(workspace, order);
        saveWorkspaceLastModel(workspace, next);
      }
      if (workspace || !active) setDraft({ workspace, selection: next });
    }
    if (!active || active.backendCreated === false) {
      confirm();
      return;
    }
    const sessionId = active.id;
    setPending((prev) => new Map(prev).set(sessionId, next));
    const previous = tails.current.get(sessionId);
    async function save() {
      if (previous) await previous;
      try {
        await invoke("update_session_model_selection", { sessionId, ...next });
        confirm();
      } catch (error) {
        onError?.(`Failed to update session model: ${error}`);
      }
    }
    const tail = save().finally(() => {
      if (tails.current.get(sessionId) !== tail) return;
      tails.current.delete(sessionId);
      setPending((prev) => {
        const remaining = new Map(prev);
        remaining.delete(sessionId);
        return remaining;
      });
    });
    tails.current.set(sessionId, tail);
    trackWorkspaceWrite?.(tail);
  }

  function selectModel(id: string) {
    const model = models.find((item) => item.id === id);
    if (model && model.configured !== false) {
      choose({ provider: model.provider, model: model.model, variant: null });
    }
  }

  function selectVariant(variant: string | null) {
    if (!selectedModel) return;
    const next = resolveWorkspaceLastModel({ ...selectedModel, variant }, models);
    if (next && next.variant === variant) choose(next);
  }

  return {
    selectedModel,
    saving: !!optimistic,
    selectModel,
    selectVariant,
    forWorkspace,
    changesDuringLoad,
  };
}
