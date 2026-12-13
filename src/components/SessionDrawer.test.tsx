import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { ComponentProps } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Session } from "../types";
import { SessionDrawer } from "./SessionDrawer";

const baseDate = new Date("2026-06-19T12:00:00Z");

const sessions: Session[] = [
  {
    id: "session-main",
    title: "Current workspace",
    provider: "openai",
    model: "gpt-4o",
    timestamp: baseDate,
    messages: [],
    status: "idle",
    workspaceId: "workspace-main",
  },
  {
    id: "session-other",
    title: "Other workspace",
    provider: "openai",
    model: "gpt-4o",
    timestamp: new Date(baseDate.getTime() - 60 * 60 * 1000),
    messages: [],
    status: "idle",
    workspaceId: "workspace-other",
  },
];

function renderDrawer(overrides: Partial<ComponentProps<typeof SessionDrawer>> = {}) {
  return render(
    <SessionDrawer
      open
      sessions={sessions}
      activeSessionId="session-main"
      activeWorkspaceId="workspace-main"
      workspaceNames={{ "workspace-main": "Main", "workspace-other": "Other" }}
      onSelect={vi.fn()}
      onNewSession={vi.fn()}
      onClose={vi.fn()}
      {...overrides}
    />
  );
}

describe("SessionDrawer", () => {
  afterEach(() => {
    cleanup();
  });

  it("shows a workspace badge for sessions outside the active workspace", () => {
    renderDrawer();
    const badge = screen.getAllByText("Other");
    expect(badge.length).toBe(1);
    expect(screen.queryByText("Main")).toBeNull();
  });

  it("calls onSelect for clicked session", () => {
    const onSelect = vi.fn();
    renderDrawer({ onSelect });

    fireEvent.click(screen.getByRole("button", { name: /^Current workspace/ }));

    expect(onSelect).toHaveBeenCalledTimes(1);
    expect(onSelect).toHaveBeenCalledWith(sessions[0]);
  });

  it("calls onArchiveSessions for the row archive action", () => {
    const onArchiveSessions = vi.fn();
    renderDrawer({ onArchiveSessions });

    fireEvent.click(screen.getByRole("button", { name: "Archive Current workspace" }));

    expect(onArchiveSessions).toHaveBeenCalledTimes(1);
    expect(onArchiveSessions).toHaveBeenCalledWith([sessions[0]]);
  });

  it("shows archived sessions with restore and permanent delete actions", () => {
    const onRestoreArchivedSessions = vi.fn();
    const onDeleteArchivedSessions = vi.fn();
    renderDrawer({
      sessions: [],
      archivedSessions: [sessions[1]],
      showArchived: true,
      onShowArchivedChange: vi.fn(),
      onRestoreArchivedSessions,
      onDeleteArchivedSessions,
    });

    fireEvent.click(screen.getByRole("button", { name: "Restore Other workspace" }));
    fireEvent.click(screen.getByRole("button", { name: "Delete Other workspace permanently" }));

    expect(onRestoreArchivedSessions).toHaveBeenCalledWith([sessions[1]]);
    expect(onDeleteArchivedSessions).toHaveBeenCalledWith([sessions[1]]);
  });

  it("archives selected visible sessions", () => {
    const onArchiveSessions = vi.fn();
    renderDrawer({ onArchiveSessions });

    fireEvent.click(screen.getByRole("button", { name: "Select visible" }));
    fireEvent.click(screen.getByRole("button", { name: "Archive selected" }));

    expect(onArchiveSessions).toHaveBeenCalledTimes(1);
    expect(onArchiveSessions).toHaveBeenCalledWith(sessions);
  });

  it("imports archived session JSON from the archive panel", () => {
    const onImportArchivedSessions = vi.fn();
    renderDrawer({
      sessions: [],
      archivedSessions: [sessions[1]],
      showArchived: true,
      onShowArchivedChange: vi.fn(),
      onImportArchivedSessions,
    });

    fireEvent.click(screen.getByRole("button", { name: /Import archive/ }));
    fireEvent.change(screen.getByLabelText("Archive import JSON"), {
      target: { value: '{"version":1,"sessions":[]}' },
    });
    fireEvent.click(screen.getByRole("button", { name: "Import" }));

    expect(onImportArchivedSessions).toHaveBeenCalledWith('{"version":1,"sessions":[]}');
  });

  it("defers rendering session rows while closed and paginates large lists when open", () => {
    const manySessions: Session[] = Array.from({ length: 120 }, (_, i) => ({
      id: `session-${i}`,
      title: `Session ${i}`,
      provider: "openai",
      model: "gpt-4o",
      timestamp: new Date(baseDate.getTime() - i * 60_000),
      messages: [],
      status: "idle",
      workspaceId: "workspace-main",
    }));

    const { container, rerender } = render(
      <SessionDrawer
        open={false}
        sessions={manySessions}
        activeSessionId="session-0"
        activeWorkspaceId="workspace-main"
        workspaceNames={{ "workspace-main": "Main" }}
        onSelect={vi.fn()}
        onNewSession={vi.fn()}
        onClose={vi.fn()}
      />
    );
    expect(container.querySelectorAll(".session-row").length).toBe(0);

    rerender(
      <SessionDrawer
        open
        sessions={manySessions}
        activeSessionId="session-0"
        activeWorkspaceId="workspace-main"
        workspaceNames={{ "workspace-main": "Main" }}
        onSelect={vi.fn()}
        onNewSession={vi.fn()}
        onClose={vi.fn()}
      />
    );
    expect(container.querySelectorAll(".session-row").length).toBe(80);
    fireEvent.click(screen.getByRole("button", { name: /Show 40 more \(40 remaining\)/ }));
    expect(container.querySelectorAll(".session-row").length).toBe(120);
  });
});
