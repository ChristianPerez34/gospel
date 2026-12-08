import { ArrowRight, Plus } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useWorkspaceGitContext } from "../hooks/useWorkspaceGitContext";
import type { Workspace } from "../types";
import { GitContextBadge } from "./GitContextBadge";
import { Button } from "./ui/button";
import { WorkspacePicker } from "./WorkspacePicker";

interface NewTaskFormProps {
  workspaces: Workspace[];
  activeWorkspaceId?: string;
  hasModel: boolean;
  onContinue: (workspaceId: string) => void;
  onCancel: () => void;
  onAddWorkspace: () => Promise<Workspace | null>;
  onOpenSettings: () => void;
  creating: boolean;
  error: string | null;
}

export function NewTaskForm({
  workspaces,
  activeWorkspaceId,
  hasModel,
  onContinue,
  onCancel,
  onAddWorkspace,
  onOpenSettings,
  creating,
  error,
}: NewTaskFormProps) {
  const [workspaceId, setWorkspaceId] = useState(activeWorkspaceId ?? "");
  const workspaceRef = useRef<HTMLButtonElement>(null);
  const [addingWorkspace, setAddingWorkspace] = useState(false);
  useEffect(() => {
    if (!workspaceId && activeWorkspaceId) {
      setWorkspaceId(activeWorkspaceId);
    }
  }, [activeWorkspaceId, workspaceId]);
  useEffect(() => {
    if (!addingWorkspace) workspaceRef.current?.focus();
  }, [addingWorkspace]);
  const workspace = workspaces.find((item) => item.id === workspaceId);
  const gitContext = useWorkspaceGitContext(workspace?.id);
  const addWorkspace = async () => {
    if (addingWorkspace) return;
    setAddingWorkspace(true);
    try {
      const added = await onAddWorkspace();
      if (added) setWorkspaceId(added.id);
    } finally {
      setAddingWorkspace(false);
    }
  };
  return (
    <main className="new-task-page" aria-label="New task setup">
      <form
        className="new-task-form"
        onSubmit={(event) => {
          event.preventDefault();
          if (workspace && hasModel && !creating && !addingWorkspace) onContinue(workspaceId);
        }}
      >
        <header className="new-task-heading">
          <h1>Where should we work?</h1>
          <p>Choose a workspace to start a new chat.</p>
        </header>
        <fieldset disabled={creating || addingWorkspace} className="new-task-fields">
          <div className="new-task-field">
            <WorkspacePicker
              workspaces={workspaces}
              value={workspaceId}
              onChange={setWorkspaceId}
              onAdd={() => {
                void addWorkspace();
              }}
              disabled={creating || addingWorkspace}
              triggerRef={workspaceRef}
            />
            {workspace && (
              <div className="new-task-git-slot">
                {gitContext ? (
                  <GitContextBadge gitContext={gitContext} className="new-task-git-context" />
                ) : (
                  <span className="text-[11px] text-text-muted opacity-60">
                    Checking Git context…
                  </span>
                )}
              </div>
            )}
            <Button
              variant="ghost"
              size="sm"
              className="new-task-add min-w-[16ch] justify-start"
              onClick={() => {
                void addWorkspace();
              }}
              disabled={addingWorkspace}
            >
              <Plus size={14} aria-hidden="true" />
              {addingWorkspace ? "Choosing folder…" : "Add workspace"}
            </Button>
          </div>
          {!hasModel && (
            <p className="new-task-recovery">
              Connect a model to start chatting.{" "}
              <Button variant="link" size="sm" onClick={onOpenSettings}>
                Model settings
              </Button>
            </p>
          )}
        </fieldset>
        <footer className="new-task-footer">
          <p>The title is generated automatically from your conversation.</p>
          <div>
            <Button variant="ghost" onClick={onCancel} disabled={creating || addingWorkspace}>
              Cancel
            </Button>
            <Button
              className="command-primary min-w-[18ch] justify-center"
              type="submit"
              disabled={!workspace || !hasModel || creating || addingWorkspace}
            >
              {creating ? "Opening chat…" : "Continue to chat"}
              <ArrowRight size={14} aria-hidden="true" />
            </Button>
          </div>
        </footer>
        {error && (
          <p role="alert" className="new-task-error">
            {error}
          </p>
        )}
      </form>
    </main>
  );
}
