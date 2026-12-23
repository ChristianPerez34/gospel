import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SkillOptPanel } from "./SkillOptPanel";

const adopt = vi.fn();
const optimize = vi.fn();

const defaultSkills: Array<Record<string, unknown>> = [
  {
    name: "tdd",
    staged: true,
    has_rejected: false,
    current_mean: 0.5,
    candidate_mean: 1.0,
    preview: "Always watch it fail.",
    diff: "+ Always watch it fail.",
  },
  { name: "diagnose", staged: false, has_rejected: true },
];

const stagedState = vi.hoisted(() => ({
  skills: [] as Array<Record<string, unknown>>,
}));

vi.mock("../hooks/useStagedSkills", () => ({
  useStagedSkills: () => ({
    stagedSkills: stagedState.skills,
    loading: false,
    optimizing: false,
    error: "selection split is empty",
    harvest: { skill: "tdd", trainCount: 4, selectionCount: 1 },
    previewHarvest: vi.fn(),
    adopt,
    optimize,
    reload: vi.fn(),
  }),
}));

describe("SkillOptPanel", () => {
  beforeEach(() => {
    stagedState.skills = structuredClone(defaultSkills);
    adopt.mockReset();
    adopt.mockResolvedValue(undefined);
    optimize.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  it("adopts a staged skill without offering adopt for rejects-only entries", () => {
    render(<SkillOptPanel workspacePath="/tmp/gospel" provider="openai" model="gpt-5.5" />);

    fireEvent.click(screen.getByRole("button", { name: "Adopt tdd" }));
    expect(adopt).toHaveBeenCalledWith("tdd");
    expect(screen.queryByRole("button", { name: "Adopt diagnose" })).toBeNull();
    expect(screen.getByText("diagnose")).toBeTruthy();
    expect(screen.getByText(/0\.50 → 1\.00/)).toBeTruthy();
    expect(screen.getByText("+ Always watch it fail.")).toBeTruthy();
    expect(screen.getByRole("alert").textContent).toContain("selection split is empty");
  });

  it("optimizes the named skill with the session model", () => {
    render(<SkillOptPanel workspacePath="/tmp/gospel" provider="openai" model="gpt-5.5" />);

    fireEvent.change(screen.getByLabelText("Skill to optimize"), {
      target: { value: "tdd" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Optimize tdd" }));

    expect(optimize).toHaveBeenCalledWith("tdd", {
      provider: "openai",
      model: "gpt-5.5",
      variant: null,
    });
  });

  it("hides Adopt and shows unverified label when staged scores are absent or gate did not pass", () => {
    stagedState.skills = [
      {
        name: "tampered",
        staged: true,
        has_rejected: false,
        current_mean: null,
        candidate_mean: null,
        preview: "changed bytes",
        diff: null,
      },
      {
        name: "not-better",
        staged: true,
        has_rejected: false,
        current_mean: 0.8,
        candidate_mean: 0.4,
        preview: "worse",
        diff: "+ worse",
      },
    ];

    render(<SkillOptPanel workspacePath="/tmp/gospel" provider="openai" model="gpt-5.5" />);

    expect(screen.queryByText(/Ready to adopt/)).toBeNull();
    expect(screen.getAllByText(/Unverified staged file/).length).toBe(2);
    expect(screen.queryByRole("button", { name: "Adopt tampered" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Adopt not-better" })).toBeNull();
    expect(screen.getByText("+ worse")).toBeTruthy();
  });

  it("handles a rejected adopt promise without unhandled rejection", async () => {
    adopt.mockRejectedValueOnce(new Error("staged skill does not match a gate-accepted candidate"));

    render(<SkillOptPanel workspacePath="/tmp/gospel" provider="openai" model="gpt-5.5" />);
    fireEvent.click(screen.getByRole("button", { name: "Adopt tdd" }));

    await waitFor(() => expect(adopt).toHaveBeenCalledTimes(1));
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
});
