import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { ComponentProps } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { modelOptionId, type Session, type Workspace } from "../types";
import { CommandPalette } from "./CommandPalette";

const now = new Date("2026-06-19T12:00:00Z");
const sessions: Session[] = [
  {
    id: "session-main",
    title: "Session in active workspace",
    provider: "openai",
    model: "gpt-4o",
    timestamp: now,
    messages: [],
    status: "idle",
    workspaceId: "workspace-main",
  },
  {
    id: "session-other",
    title: "Session in other workspace",
    provider: "openai",
    model: "gpt-4o",
    timestamp: new Date(now.getTime() - 60 * 60 * 1000),
    messages: [],
    status: "idle",
    workspaceId: "workspace-other",
  },
];

const workspace: Workspace = {
  id: "workspace-main",
  name: "Main",
  path: "/tmp/main",
  sessionCount: 2,
};

const models = [
  {
    id: modelOptionId("openai", "gpt-4o"),
    name: "gpt-4o",
    provider: "openai",
    model: "gpt-4o",
    configured: true,
    variants: [
      {
        id: "reasoning-high",
        name: "Reasoning High",
        description: "More reasoning",
      },
      {
        id: "legacy-hidden",
        name: "Legacy Hidden",
        description: "Deprecated variant",
        deprecated: true,
      },
    ],
  },
  {
    id: modelOptionId("anthropic", "claude-sonnet-4"),
    name: "claude-sonnet-4",
    provider: "anthropic",
    model: "claude-sonnet-4",
    configured: true,
  },
];

function renderPalette(overrides: Partial<ComponentProps<typeof CommandPalette>> = {}) {
  return render(
    <CommandPalette
      open
      sessions={sessions}
      activeSessionId="session-main"
      workspace={workspace}
      models={models}
      selectedModelId={modelOptionId("openai", "gpt-4o")}
      workspaceNames={{ "workspace-main": "Main", "workspace-other": "Other" }}
      onClose={vi.fn()}
      onSelectSession={vi.fn()}
      onNewSession={vi.fn()}
      onOpenSettings={vi.fn()}
      onOpenWorkspaceSwitcher={vi.fn()}
      onToggleSessions={vi.fn()}
      onSelectModel={vi.fn()}
      onVariantChange={vi.fn()}
      {...overrides}
    />
  );
}

describe("CommandPalette", () => {
  afterEach(() => {
    cleanup();
  });

  it("shows workspace names in session search details", () => {
    renderPalette();

    expect(screen.getByText(/gpt-4o · Main/)).toBeTruthy();
    expect(screen.getByText(/gpt-4o · Other/)).toBeTruthy();
  });

  it("searches by workspace name across sessions", () => {
    renderPalette();
    fireEvent.change(screen.getByLabelText("Search commands"), {
      target: { value: "other" },
    });

    expect(screen.getByRole("button", { name: /Session in other workspace/ })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Session in active workspace/ })).toBeNull();
  });

  it("shows variants for the selected model without deprecated variants", () => {
    renderPalette();

    expect(screen.getByText("Variants")).toBeTruthy();
    expect(screen.getByRole("button", { name: /Default/ })).toBeTruthy();
    expect(screen.getByRole("button", { name: /Reasoning High/ })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Legacy Hidden/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /Use gpt-4o · Reasoning High/ })).toBeNull();
  });

  it("locks model and variant commands for clicks and keyboard selection during a Turn", () => {
    const onVariantChange = vi.fn();
    renderPalette({ selectionLocked: true, onVariantChange });
    expect(screen.getByRole("button", { name: /Use gpt-4o/ }).hasAttribute("disabled")).toBe(true);
    const input = screen.getByLabelText("Search commands");
    fireEvent.change(input, { target: { value: "reasoning-high" } });
    fireEvent.click(screen.getByRole("button", { name: /Reasoning High/ }));
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onVariantChange).not.toHaveBeenCalled();
  });

  it("shows an existing deprecated variant but offers only Default when it is the last variant", () => {
    renderPalette({
      models: [
        { ...models[0], variants: models[0].variants?.filter((variant) => variant.deprecated) },
      ],
      selectedVariant: "legacy-hidden",
    });
    expect(screen.getByText("openai · Legacy Hidden")).toBeTruthy();
    expect(screen.getByRole("button", { name: /Default/ })).toBeTruthy();
    expect(screen.queryByText("Legacy Hidden")).toBeNull();
    fireEvent.change(screen.getByLabelText("Search commands"), {
      target: { value: "legacy-hidden" },
    });
    expect(screen.queryByRole("button", { name: /Use gpt-4o/ })).toBeNull();
  });

  it("hides variants when the selected model has no variants", () => {
    renderPalette({ selectedModelId: modelOptionId("anthropic", "claude-sonnet-4") });

    expect(screen.queryByText("Variants")).toBeNull();
    expect(screen.queryByRole("button", { name: /Reasoning High/ })).toBeNull();
  });

  it("selects variant commands scoped to the current model", () => {
    const onVariantChange = vi.fn();
    renderPalette({ onVariantChange });

    fireEvent.click(screen.getByRole("button", { name: /Reasoning High/ }));
    expect(onVariantChange).toHaveBeenCalledWith("reasoning-high");

    cleanup();
    renderPalette({ onVariantChange, selectedVariant: "reasoning-high" });
    fireEvent.click(screen.getAllByRole("button", { name: /Default/ })[0]);
    expect(onVariantChange).toHaveBeenCalledWith(null);
  });

  it("opens skill optimization from the commands group", () => {
    const onOpenSkillOpt = vi.fn();
    renderPalette({ onOpenSkillOpt });
    fireEvent.change(screen.getByLabelText("Search commands"), {
      target: { value: "optimize skill" },
    });
    fireEvent.click(screen.getByRole("button", { name: /Optimize skill/ }));
    expect(onOpenSkillOpt).toHaveBeenCalled();
  });

  it("lists matching workspaces under Workspaces and switches on select", () => {
    const gospelApp: Workspace = {
      id: "w1",
      name: "gospel-app",
      path: "/path/gospel",
      sessionCount: 1,
    };
    const frontend: Workspace = {
      id: "w2",
      name: "frontend",
      path: "/path/frontend",
      sessionCount: 0,
    };
    const onSelectWorkspace = vi.fn();
    renderPalette({
      recentWorkspaces: [gospelApp, frontend],
      onSelectWorkspace,
    });

    fireEvent.change(screen.getByLabelText("Search commands"), {
      target: { value: "gospel" },
    });

    expect(screen.getByText("Workspaces")).toBeTruthy();
    expect(screen.getByRole("button", { name: /gospel-app/ })).toBeTruthy();
    expect(screen.getByText("/path/gospel")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /frontend/ })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /gospel-app/ }));
    expect(onSelectWorkspace).toHaveBeenCalledWith(gospelApp);
  });

  it("switches workspace from the Workspaces group on Enter", () => {
    const gospelApp: Workspace = {
      id: "w1",
      name: "gospel-app",
      path: "/path/gospel",
      sessionCount: 1,
    };
    const onSelectWorkspace = vi.fn();
    const onClose = vi.fn();
    renderPalette({
      recentWorkspaces: [gospelApp],
      onSelectWorkspace,
      onClose,
    });

    fireEvent.change(screen.getByLabelText("Search commands"), {
      target: { value: "gospel" },
    });
    fireEvent.keyDown(screen.getByRole("dialog", { name: "Command palette" }), {
      key: "Enter",
    });

    expect(onSelectWorkspace).toHaveBeenCalledWith(gospelApp);
    expect(onClose).toHaveBeenCalled();
  });

  it("indicates the Active Workspace Context without offering a redundant switch", () => {
    const frontend: Workspace = {
      id: "w2",
      name: "frontend",
      path: "/path/frontend",
      sessionCount: 0,
    };
    const onSelectWorkspace = vi.fn();
    renderPalette({
      recentWorkspaces: [workspace, frontend],
      onSelectWorkspace,
    });

    fireEvent.change(screen.getByLabelText("Search commands"), {
      target: { value: "workspace folder Main" },
    });

    expect(screen.getByText("Workspaces")).toBeTruthy();
    const activeRow = screen.getByRole("button", { name: /Main.*Active/ });
    expect(screen.getByText("/tmp/main")).toBeTruthy();

    fireEvent.click(activeRow);
    expect(onSelectWorkspace).not.toHaveBeenCalled();
  });

  it("lists sessions that need you first with their state", () => {
    renderPalette({
      activityBySession: { "session-other": { state: "new-reply", needsYou: true } },
    });

    const sessionRows = screen.getAllByRole("button", { name: /Session in/ });
    expect(sessionRows[0]?.textContent).toContain("Session in other workspace");
    expect(sessionRows[0]?.textContent).toContain("New reply · gpt-4o · Other");
    expect(sessionRows[1]?.textContent).toContain("Session in active workspace");
  });

  it("jumps to the next session that needs you", () => {
    const onJumpToNextNeedsYou = vi.fn();
    const onClose = vi.fn();
    renderPalette({
      activityBySession: { "session-other": { state: "needs-approval", needsYou: true } },
      needsYouCount: 1,
      onJumpToNextNeedsYou,
      onClose,
    });

    fireEvent.change(screen.getByLabelText("Search commands"), {
      target: { value: "needs you" },
    });
    expect(screen.getByRole("button", { name: /Session in other workspace/ })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Session in active workspace/ })).toBeNull();

    const jump = screen.getByRole("button", { name: /Jump to next session that needs you/ });
    expect(jump.textContent).toContain("1 session needs you");
    fireEvent.click(jump);
    expect(onJumpToNextNeedsYou).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalled();
  });

  it("hides the jump command when no other session needs you", () => {
    renderPalette();
    fireEvent.change(screen.getByLabelText("Search commands"), {
      target: { value: "jump" },
    });

    expect(screen.queryByRole("button", { name: /Jump to next session/ })).toBeNull();
  });
});
