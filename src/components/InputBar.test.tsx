import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { ComponentProps } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type ModelPreferences, useModelPreferences } from "../hooks/useModelPreferences";
import { modelOptionId } from "../types";
import { InputBar } from "./InputBar";

let mockSkills: Array<{
  name: string;
  description: string;
  source: string;
  scripts: string[];
  user_invocable: boolean;
}> = [];

vi.mock("../hooks/useSkills", () => ({
  useSkills: () => ({ skills: mockSkills, reloadSkills: vi.fn() }),
}));

const models = [
  {
    id: modelOptionId("openai", "gpt-5.5"),
    name: "gpt-5.5",
    provider: "openai",
    model: "gpt-5.5",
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

function emptyModelPreferences(overrides: Partial<ModelPreferences> = {}): ModelPreferences {
  return {
    favorites: new Set(),
    hidden: new Set(),
    onToggleFavorite: vi.fn(),
    onToggleHidden: vi.fn(),
    ...overrides,
  };
}

function renderInputBar(overrides: Partial<ComponentProps<typeof InputBar>> = {}) {
  return render(
    <div data-testid="input-boundary">
      <InputBar
        models={models}
        selectedModel={modelOptionId("openai", "gpt-5.5")}
        selectedVariant={null}
        modelPreferences={emptyModelPreferences()}
        onModelChange={vi.fn()}
        onVariantChange={vi.fn()}
        onSend={vi.fn()}
        {...overrides}
      />
    </div>
  );
}

function domRect({
  left,
  top,
  width,
  height,
}: {
  left: number;
  top: number;
  width: number;
  height: number;
}) {
  return {
    left,
    top,
    right: left + width,
    bottom: top + height,
    width,
    height,
    x: left,
    y: top,
    toJSON: () => ({}),
  } as DOMRect;
}

describe("InputBar", () => {
  afterEach(() => {
    mockSkills = [];
    cleanup();
  });

  const labeledModel = {
    ...models[0],
    id: modelOptionId("opencode_go", "glm-5.3"),
    name: "glm-5.3",
    provider: "opencode_go",
    providerLabel: "OpenCode Go",
    model: "glm-5.3",
  };

  it("shows provider labels in the composer, model picker, and variant picker", () => {
    const onModelChange = vi.fn();
    renderInputBar({
      models: [labeledModel],
      selectedModel: labeledModel.id,
      onModelChange,
    });

    expect(screen.getByText("OpenCode Go")).toBeTruthy();
    expect(screen.queryByText("opencode_go")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Select model" }));
    fireEvent.click(screen.getByRole("option", { name: "glm-5.3 OpenCode Go" }));
    expect(onModelChange).toHaveBeenCalledWith(labeledModel.id);

    fireEvent.click(screen.getByRole("button", { name: "Select variant" }));
    expect(screen.getByText("Provider default · OpenCode Go")).toBeTruthy();
  });

  it.each(["OpenCode Go", "opencode_go"])("searches provider labels and IDs with %s", (query) => {
    renderInputBar({ models: [...models, labeledModel] });
    fireEvent.click(screen.getByRole("button", { name: "Select model" }));
    fireEvent.change(screen.getByLabelText("Search models"), { target: { value: query } });

    expect(screen.getAllByRole("option")).toHaveLength(1);
    expect(screen.getByRole("option", { name: "glm-5.3 OpenCode Go" })).toBeTruthy();
  });

  it("shows provider labels for hidden models", () => {
    renderInputBar({
      models: [...models, labeledModel],
      modelPreferences: emptyModelPreferences({ hidden: new Set([labeledModel.id]) }),
    });
    fireEvent.click(screen.getByRole("button", { name: "Select model" }));
    fireEvent.click(screen.getByRole("button", { name: "Show 1 hidden model" }));

    expect(screen.getByText("OpenCode Go")).toBeTruthy();
    expect(screen.queryByText("opencode_go")).toBeNull();
  });

  it.each([
    "Enter",
    "click",
    "Escape",
  ])("restores trigger focus after closing with %s", (action) => {
    renderInputBar();
    const trigger = screen.getByRole("button", { name: "Select model" });
    fireEvent.click(trigger);
    const search = screen.getByLabelText("Search models");
    expect(document.activeElement).toBe(search);

    if (action === "click") {
      fireEvent.click(screen.getAllByRole("option")[0]);
    } else {
      fireEvent.keyDown(search, { key: action });
    }

    expect(screen.queryByRole("listbox")).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  it("reopens the picker with the current model pre-selected", () => {
    renderInputBar({ selectedModel: modelOptionId("anthropic", "claude-sonnet-4") });
    const trigger = screen.getByRole("button", { name: "Select model" });

    fireEvent.click(trigger);
    const search = screen.getByLabelText("Search models");
    expect(search.getAttribute("aria-activedescendant")).toBe("model-option-1");

    fireEvent.keyDown(search, { key: "ArrowUp" });
    expect(search.getAttribute("aria-activedescendant")).toBe("model-option-0");
    fireEvent.keyDown(search, { key: "Escape" });

    fireEvent.click(trigger);
    expect(screen.getByLabelText("Search models").getAttribute("aria-activedescendant")).toBe(
      "model-option-1"
    );
  });

  it("scrolls the pre-selected model into view when opening the picker", () => {
    const scrolledRows: string[] = [];
    const scrollSpy = vi
      .spyOn(HTMLElement.prototype, "scrollIntoView")
      .mockImplementation(function scrollIntoView(this: HTMLElement) {
        scrolledRows.push(this.textContent ?? "");
      });

    try {
      renderInputBar({ selectedModel: modelOptionId("anthropic", "claude-sonnet-4") });
      fireEvent.click(screen.getByRole("button", { name: "Select model" }));

      expect(scrolledRows.some((text) => text.includes("claude-sonnet-4"))).toBe(true);
    } finally {
      scrollSpy.mockRestore();
    }
  });

  it("navigates from the displayed highlight after earlier rows are hidden", () => {
    const manyModels = Array.from({ length: 5 }, (_, index) => ({
      id: modelOptionId("openai", `model-${index}`),
      name: `model-${index}`,
      provider: "openai",
      model: `model-${index}`,
      configured: true,
    }));
    const onModelChange = vi.fn();
    function ModelPicker() {
      const preferences = useModelPreferences();
      return (
        <InputBar
          models={manyModels}
          selectedModel={manyModels[0].id}
          modelPreferences={preferences}
          onModelChange={onModelChange}
          onVariantChange={vi.fn()}
          onSend={vi.fn()}
        />
      );
    }
    render(<ModelPicker />);
    fireEvent.click(screen.getByRole("button", { name: "Select model" }));
    const search = screen.getByLabelText("Search models");
    for (let i = 0; i < 4; i += 1) fireEvent.keyDown(search, { key: "ArrowDown" });
    fireEvent.click(screen.getByRole("button", { name: "Hide model-0 from picker" }));
    fireEvent.click(screen.getByRole("button", { name: "Hide model-1 from picker" }));

    search.focus();
    fireEvent.keyDown(search, { key: "ArrowUp" });
    fireEvent.keyDown(search, { key: "Enter" });

    expect(onModelChange).toHaveBeenCalledWith(manyModels[3].id);
  });

  it.each([
    { selectionPending: true },
    { selectedModel: "openai::unavailable" },
  ])("keeps the draft editable but blocks sending with %o", (props) => {
    const onSend = vi.fn();
    renderInputBar({ ...props, onSend });
    const input = screen.getByRole("textbox", { name: "Message input" });
    expect(input.hasAttribute("disabled")).toBe(false);
    fireEvent.change(input, { target: { value: "still writing" } });
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    expect(onSend).not.toHaveBeenCalled();
    expect(screen.getByDisplayValue("still writing")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Select model" }).hasAttribute("disabled")).toBe(
      false
    );
  });

  it("hides the variant picker for models without variants", () => {
    renderInputBar({ selectedModel: modelOptionId("anthropic", "claude-sonnet-4") });

    expect(screen.queryByRole("button", { name: "Select variant" })).toBeNull();
  });

  it("shows non-deprecated variants for the selected model", () => {
    renderInputBar();

    fireEvent.click(screen.getByRole("button", { name: "Select variant" }));

    expect(screen.getByRole("option", { name: /Default/ })).toBeTruthy();
    expect(screen.getByRole("option", { name: /Reasoning High/ })).toBeTruthy();
    expect(screen.queryByRole("option", { name: /Legacy Hidden/ })).toBeNull();
  });

  it("keeps a deprecated selected variant visible in the picker label", () => {
    renderInputBar({ selectedVariant: "legacy-hidden" });

    expect(screen.getByText("Legacy Hidden")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Select variant" }));

    expect(screen.queryByRole("option", { name: /Legacy Hidden/ })).toBeNull();
  });

  it("calls onVariantChange with a variant id and null for Default", () => {
    const onVariantChange = vi.fn();
    renderInputBar({ onVariantChange });

    fireEvent.click(screen.getByRole("button", { name: "Select variant" }));
    fireEvent.click(screen.getByRole("option", { name: /Reasoning High/ }));

    expect(onVariantChange).toHaveBeenCalledWith("reasoning-high");

    cleanup();
    renderInputBar({ selectedVariant: "reasoning-high", onVariantChange });

    fireEvent.click(screen.getByRole("button", { name: "Select variant" }));
    fireEvent.click(screen.getByRole("option", { name: /Default/ }));

    expect(onVariantChange).toHaveBeenCalledWith(null);
  });

  it("keeps the variant menu inside its visible overflow boundary", () => {
    renderInputBar();
    const boundary = screen.getByTestId("input-boundary");
    boundary.style.overflow = "hidden";
    vi.spyOn(boundary, "getBoundingClientRect").mockReturnValue(
      domRect({ left: 0, top: 100, width: 280, height: 500 })
    );

    const trigger = screen.getByRole("button", { name: "Select variant" });
    const anchor = trigger.parentElement as HTMLDivElement;
    vi.spyOn(anchor, "getBoundingClientRect").mockReturnValue(
      domRect({ left: 12, top: 500, width: 192, height: 40 })
    );

    fireEvent.click(trigger);

    const menu = screen.getByRole("listbox");
    expect(menu.style.left).toBe("-4px");
    expect(menu.style.width).toBe("264px");
    expect(menu.style.maxHeight).toBe("288px");
    expect(menu.style.bottom).toBe("calc(100% + 0.5rem)");
  });

  it("ignores overflow ancestors that generate no box (e.g. display: contents)", () => {
    renderInputBar();
    const boundary = screen.getByTestId("input-boundary");
    boundary.style.overflow = "hidden";
    vi.spyOn(boundary, "getBoundingClientRect").mockReturnValue(
      domRect({ left: 0, top: 0, width: 0, height: 0 })
    );

    fireEvent.click(screen.getByRole("button", { name: "Select variant" }));

    const menu = screen.getByRole("listbox");
    expect(Number.parseInt(menu.style.width, 10)).toBeGreaterThan(0);
  });

  it("renders Stop control when isStreaming is true and calls onCancelStream on click", () => {
    const onCancelStream = vi.fn();
    renderInputBar({ isStreaming: true, onCancelStream });

    expect(screen.queryByRole("button", { name: "Send message" })).toBeNull();
    const stopButton = screen.getByRole("button", { name: "Stop streaming" });
    expect(stopButton).toBeTruthy();

    fireEvent.click(stopButton);
    expect(onCancelStream).toHaveBeenCalledTimes(1);
  });

  it("renders Send (not Stop) when not streaming", () => {
    const onCancelStream = vi.fn();
    renderInputBar({ isStreaming: false, onCancelStream });

    expect(screen.getByRole("button", { name: "Send message" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Stop streaming" })).toBeNull();
  });

  it("filters the model list as the user types", () => {
    renderInputBar();

    fireEvent.click(screen.getByRole("button", { name: "Select model" }));
    expect(screen.getAllByRole("option")).toHaveLength(2);

    fireEvent.change(screen.getByLabelText("Search models"), { target: { value: "sonnet" } });

    const options = screen.getAllByRole("option");
    expect(options).toHaveLength(1);
    expect(options[0].textContent).toContain("claude-sonnet-4");
  });

  it("matches the filter against provider names and multiple tokens", () => {
    renderInputBar();
    fireEvent.click(screen.getByRole("button", { name: "Select model" }));

    fireEvent.change(screen.getByLabelText("Search models"), {
      target: { value: "anthropic sonnet" },
    });

    const options = screen.getAllByRole("option");
    expect(options).toHaveLength(1);
    expect(options[0].textContent).toContain("claude-sonnet-4");
  });

  it("shows an empty-filter state when nothing matches", () => {
    renderInputBar();
    fireEvent.click(screen.getByRole("button", { name: "Select model" }));

    fireEvent.change(screen.getByLabelText("Search models"), {
      target: { value: "does-not-exist" },
    });

    const options = screen.queryAllByRole("option");
    expect(options).toHaveLength(1);
    expect(options[0].getAttribute("aria-disabled")).toBe("true");
    expect(screen.getByText("No matching models.")).toBeTruthy();
  });

  it("sorts favorite models to the top of the list", () => {
    renderInputBar({
      modelPreferences: emptyModelPreferences({
        favorites: new Set([modelOptionId("anthropic", "claude-sonnet-4")]),
      }),
    });

    fireEvent.click(screen.getByRole("button", { name: "Select model" }));

    const options = screen.getAllByRole("option");
    expect(options[0].textContent).toContain("claude-sonnet-4");
    expect(options[1].textContent).toContain("gpt-5.5");
  });

  it("calls onToggleFavorite when the star is clicked without closing the menu", () => {
    const onToggleFavorite = vi.fn();
    const onModelChange = vi.fn();
    renderInputBar({
      modelPreferences: emptyModelPreferences({ onToggleFavorite }),
      onModelChange,
    });

    fireEvent.click(screen.getByRole("button", { name: "Select model" }));
    fireEvent.click(screen.getByRole("button", { name: "Add claude-sonnet-4 to favorites" }));

    expect(onToggleFavorite).toHaveBeenCalledWith(modelOptionId("anthropic", "claude-sonnet-4"));
    expect(onModelChange).not.toHaveBeenCalled();
    expect(screen.getByRole("listbox")).toBeTruthy();
  });

  it("moves hidden models into a collapsible hidden section", () => {
    const onToggleHidden = vi.fn();
    renderInputBar({
      modelPreferences: emptyModelPreferences({
        hidden: new Set([modelOptionId("openai", "gpt-5.5")]),
        onToggleHidden,
      }),
    });

    fireEvent.click(screen.getByRole("button", { name: "Select model" }));

    const options = screen.getAllByRole("option");
    expect(options).toHaveLength(1);
    expect(options[0].textContent).toContain("claude-sonnet-4");
    expect(screen.queryByText("gpt-5.5")).toBeTruthy(); // still the trigger label

    fireEvent.click(screen.getByRole("button", { name: /Show 1 hidden model/ }));
    fireEvent.click(screen.getByRole("button", { name: "Show gpt-5.5 in picker" }));

    expect(onToggleHidden).toHaveBeenCalledWith(modelOptionId("openai", "gpt-5.5"));
  });

  it("calls onToggleHidden when the eye is clicked without selecting", () => {
    const onToggleHidden = vi.fn();
    const onModelChange = vi.fn();
    renderInputBar({
      modelPreferences: emptyModelPreferences({ onToggleHidden }),
      onModelChange,
    });

    fireEvent.click(screen.getByRole("button", { name: "Select model" }));
    fireEvent.click(screen.getByRole("button", { name: "Hide claude-sonnet-4 from picker" }));

    expect(onToggleHidden).toHaveBeenCalledWith(modelOptionId("anthropic", "claude-sonnet-4"));
    expect(onModelChange).not.toHaveBeenCalled();
    expect(screen.getByRole("listbox")).toBeTruthy();
  });

  it("selects the first filtered model with Enter", () => {
    const onModelChange = vi.fn();
    renderInputBar({ onModelChange });

    fireEvent.click(screen.getByRole("button", { name: "Select model" }));
    const search = screen.getByLabelText("Search models");
    fireEvent.change(search, { target: { value: "sonnet" } });
    fireEvent.keyDown(search, { key: "Enter" });

    expect(onModelChange).toHaveBeenCalledWith(modelOptionId("anthropic", "claude-sonnet-4"));
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it("moves the highlight with arrow keys before Enter selects", () => {
    const onModelChange = vi.fn();
    renderInputBar({ onModelChange });

    fireEvent.click(screen.getByRole("button", { name: "Select model" }));
    const search = screen.getByLabelText("Search models");
    fireEvent.keyDown(search, { key: "ArrowDown" });
    fireEvent.keyDown(search, { key: "Enter" });

    expect(onModelChange).toHaveBeenCalledWith(modelOptionId("anthropic", "claude-sonnet-4"));
  });

  it("filters slash command menu with both code-review and review-animations when user types /review", () => {
    mockSkills = [
      {
        name: "code-review",
        description: "Review pull requests and code changes",
        source: "Workspace",
        scripts: [],
        user_invocable: true,
      },
      {
        name: "review-animations",
        description: "Audit and polish UI animations",
        source: "Workspace",
        scripts: [],
        user_invocable: true,
      },
      {
        name: "tdd",
        description: "Test-driven development",
        source: "Workspace",
        scripts: [],
        user_invocable: true,
      },
    ];

    renderInputBar();

    const textarea = screen.getByRole("textbox", { name: "Message input" });
    fireEvent.change(textarea, { target: { value: "/review" } });

    expect(screen.getByRole("button", { name: /\/code-review/ })).toBeTruthy();
    expect(screen.getByRole("button", { name: /\/review-animations/ })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /\/tdd/ })).toBeNull();
  });

  it("autocompletes top filtered skill on Tab press", () => {
    mockSkills = [
      {
        name: "review-animations",
        description: "Audit animations",
        source: "Workspace",
        scripts: [],
        user_invocable: true,
      },
      {
        name: "code-review",
        description: "Review pull requests",
        source: "Workspace",
        scripts: [],
        user_invocable: true,
      },
    ];

    renderInputBar();

    const textarea = screen.getByRole("textbox", { name: "Message input" }) as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "/rev" } });
    fireEvent.keyDown(textarea, { key: "Tab" });

    expect(textarea.value).toBe("/review-animations");
    const chip = screen.getByText("Skill selected");
    expect(chip.getAttribute("data-active")).toBe("true");
    fireEvent.change(textarea, { target: { value: "regular prompt" } });
    expect(chip.getAttribute("data-active")).toBe("false");
  });

  it("closes slash command menu when typing arguments with space", () => {
    mockSkills = [
      {
        name: "code-review",
        description: "Review pull requests",
        source: "Workspace",
        scripts: [],
        user_invocable: true,
      },
    ];

    renderInputBar();

    const textarea = screen.getByRole("textbox", { name: "Message input" });
    fireEvent.change(textarea, { target: { value: "/code-review" } });
    expect(screen.getByRole("button", { name: /\/code-review/ })).toBeTruthy();

    fireEvent.change(textarea, { target: { value: "/code-review please check this" } });
    expect(screen.queryByRole("button", { name: /\/code-review/ })).toBeNull();
  });

  describe("agents", () => {
    const testAgents = [
      {
        name: "bug-bounty",
        description: "Black-box bounty researcher",
        source: "Workspace" as const,
        tools: [],
        skills: [],
        network: true,
      },
      {
        name: "code-review",
        description: "Orchestrated multi-angle code reviewer",
        source: "BuiltIn" as const,
        tools: [],
        skills: [],
        network: false,
        orchestration: "code_review" as const,
      },
    ];

    it("renders the agent picker and reports selection changes", () => {
      const onAgentChange = vi.fn();
      renderInputBar({ agents: testAgents, onAgentChange });

      const select = screen.getByRole("combobox", { name: "Select agent" });
      fireEvent.change(select, { target: { value: "bug-bounty" } });
      expect(onAgentChange).toHaveBeenCalledWith("bug-bounty");

      fireEvent.change(select, { target: { value: "" } });
      expect(onAgentChange).toHaveBeenCalledWith(null);
    });

    it("displays all available agents including orchestrators when typing @", () => {
      renderInputBar({ agents: testAgents });

      const textarea = screen.getByRole("textbox", { name: "Message input" });
      fireEvent.change(textarea, { target: { value: "@" } });

      expect(screen.getByText("Available agents")).toBeTruthy();
      expect(screen.getByRole("button", { name: /@bug-bounty/ })).toBeTruthy();
      const reviewButton = screen.getByRole("button", { name: /@code-review/ });
      expect(reviewButton).toBeTruthy();
      expect(reviewButton.textContent).toContain("Orchestrator");
      expect(reviewButton.textContent).toContain("Built-in");
    });

    it("filters agents by description as well as name", () => {
      renderInputBar({ agents: testAgents });

      const textarea = screen.getByRole("textbox", { name: "Message input" });
      fireEvent.change(textarea, { target: { value: "@orchestrator" } });

      expect(screen.getByRole("button", { name: /@code-review/ })).toBeTruthy();
      expect(screen.queryByRole("button", { name: /@bug-bounty/ })).toBeNull();
    });

    it("shows mention autocomplete for a leading @ and inserts the selection", () => {
      renderInputBar({ agents: testAgents });

      const textarea = screen.getByRole("textbox", {
        name: "Message input",
      }) as HTMLTextAreaElement;
      fireEvent.change(textarea, { target: { value: "@bug" } });

      fireEvent.click(screen.getByRole("button", { name: /@bug-bounty/ }));
      expect(textarea.value).toBe("@bug-bounty ");
    });

    it("supports arrow key navigation and Enter selection in the @ menu", () => {
      const onSend = vi.fn();
      renderInputBar({ agents: testAgents, onSend });

      const textarea = screen.getByRole("textbox", {
        name: "Message input",
      }) as HTMLTextAreaElement;
      fireEvent.change(textarea, { target: { value: "@" } });

      fireEvent.keyDown(textarea, { key: "ArrowDown" });
      fireEvent.keyDown(textarea, { key: "Enter" });

      expect(textarea.value).toBe("@code-review ");
      expect(onSend).not.toHaveBeenCalled();

      fireEvent.keyDown(textarea, { key: "Enter" });
      expect(onSend).toHaveBeenCalledWith("@code-review", undefined, {
        name: "code-review",
        task: "",
      });
    });

    it("shows agents for @ after whitespace mid-prompt and delegates on send", () => {
      const onSend = vi.fn();
      renderInputBar({ agents: testAgents, onSend });

      const textarea = screen.getByRole("textbox", {
        name: "Message input",
      }) as HTMLTextAreaElement;
      fireEvent.change(textarea, { target: { value: "PR #342 @" } });

      fireEvent.click(screen.getByRole("button", { name: /@code-review/ }));
      expect(textarea.value).toBe("PR #342 @code-review ");

      fireEvent.keyDown(textarea, { key: "Enter" });
      expect(onSend).toHaveBeenCalledWith("PR #342 @code-review", undefined, {
        name: "code-review",
        task: "PR #342",
      });
    });

    it("does not open @ menu inside non-whitespace identifiers like emails", () => {
      renderInputBar({ agents: testAgents });

      const textarea = screen.getByRole("textbox", { name: "Message input" });
      fireEvent.change(textarea, { target: { value: "user@example" } });

      expect(screen.queryByText("Available agents")).toBeNull();
    });

    it("replaces the full mention token when completing with the caret mid-token", () => {
      renderInputBar({ agents: testAgents });

      const textarea = screen.getByRole("textbox", {
        name: "Message input",
      }) as HTMLTextAreaElement;
      fireEvent.change(textarea, {
        target: { value: "@code-review PR #342", selectionStart: 6 },
      });
      textarea.setSelectionRange(6, 6);
      fireEvent.click(textarea);

      fireEvent.click(screen.getByRole("button", { name: /@code-review/ }));
      expect(textarea.value).toBe("@code-review  PR #342");
    });

    it("does not open @ menu when editing at index 0 before a trailing mention", () => {
      renderInputBar({ agents: testAgents });

      const textarea = screen.getByRole("textbox", {
        name: "Message input",
      }) as HTMLTextAreaElement;
      fireEvent.change(textarea, {
        target: { value: "check @code-review", selectionStart: 0 },
      });

      expect(screen.queryByText("Available agents")).toBeNull();
    });

    it("shows empty guidance and reload trigger when typing @ with no agents", () => {
      const onReloadAgents = vi.fn();
      renderInputBar({ agents: [], onReloadAgents });

      const textarea = screen.getByRole("textbox", { name: "Message input" });
      fireEvent.change(textarea, { target: { value: "@" } });

      expect(screen.getByText(/No agents available\./)).toBeTruthy();
      fireEvent.click(screen.getByRole("button", { name: "Reload agents" }));
      expect(onReloadAgents).toHaveBeenCalled();
    });

    it("sends a leading @mention as a delegated agent task", () => {
      const onSend = vi.fn();
      renderInputBar({ agents: testAgents, onSend });

      const textarea = screen.getByRole("textbox", { name: "Message input" });
      fireEvent.change(textarea, {
        target: { value: "@bug-bounty enumerate the login endpoints" },
      });
      fireEvent.keyDown(textarea, { key: "Enter" });

      expect(onSend).toHaveBeenCalledWith("@bug-bounty enumerate the login endpoints", undefined, {
        name: "bug-bounty",
        task: "enumerate the login endpoints",
      });
    });

    it("sends a normal message when the @mention matches no agent", () => {
      const onSend = vi.fn();
      renderInputBar({ agents: testAgents, onSend });

      const textarea = screen.getByRole("textbox", { name: "Message input" });
      fireEvent.change(textarea, { target: { value: "@nobody do a thing" } });
      fireEvent.keyDown(textarea, { key: "Enter" });

      expect(onSend).toHaveBeenCalledWith("@nobody do a thing");
    });
  });
});

afterEach(cleanup);

it("previews a clipboard image and sends it separately from text", async () => {
  const onSend = vi.fn();
  renderInputBar({ onSend });
  const input = screen.getByRole("textbox");
  fireEvent.change(input, { target: { value: "What is this?" } });
  fireEvent.paste(input, {
    clipboardData: { files: [new File(["abc"], "shot.png", { type: "image/png" })] },
  });
  await screen.findByAltText("Pasted attachment");
  fireEvent.keyDown(input, { key: "Enter" });
  expect(onSend).toHaveBeenCalledWith(
    "What is this?",
    undefined,
    undefined,
    "data:image/png;base64,YWJj"
  );
  expect(screen.queryByAltText("Pasted attachment")).toBeNull();
});

it("leaves text paste alone and lets the user remove an image before sending", async () => {
  const onSend = vi.fn();
  renderInputBar({ onSend });
  const input = screen.getByRole("textbox");
  expect(fireEvent.paste(input, { clipboardData: { files: [] } })).toBe(true);
  fireEvent.paste(input, {
    clipboardData: { files: [new File(["abc"], "shot.png", { type: "image/png" })] },
  });
  fireEvent.click(await screen.findByText("Remove image"));
  fireEvent.keyDown(input, { key: "Enter" });
  expect(onSend).not.toHaveBeenCalled();
});

it("sends an image without typed text", async () => {
  const onSend = vi.fn();
  renderInputBar({ onSend });
  const input = screen.getByRole("textbox");
  fireEvent.paste(input, {
    clipboardData: { files: [new File(["abc"], "shot.png", { type: "image/png" })] },
  });
  await screen.findByAltText("Pasted attachment");
  fireEvent.keyDown(input, { key: "Enter" });
  expect(onSend).toHaveBeenCalledWith(
    "Describe this image.",
    undefined,
    undefined,
    "data:image/png;base64,YWJj"
  );
});

it.each([
  [
    "oversized",
    [new File([new Uint8Array(5 * 1024 * 1024 + 1)], "large.png", { type: "image/png" })],
  ],
  ["unsupported", [new File(["abc"], "shot.gif", { type: "image/gif" })]],
  ["multiple", ["a", "b"].map((name) => new File([name], name, { type: "image/png" }))],
] as const)("rejects %s clipboard images", (_, files) => {
  const onSend = vi.fn();
  renderInputBar({ onSend });
  const input = screen.getByRole("textbox");
  fireEvent.paste(input, { clipboardData: { files } });
  expect(screen.getByRole("alert").textContent).toMatch(/5 MiB|one image/);
  fireEvent.keyDown(input, { key: "Enter" });
  expect(onSend).not.toHaveBeenCalled();
});
