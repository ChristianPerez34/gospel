import {
  Check,
  ChevronDown,
  Cpu,
  Eye,
  EyeOff,
  GitBranch,
  Search,
  Send,
  Square,
  Star,
} from "lucide-react";
import {
  type CSSProperties,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import type { ModelPreferences } from "../hooks/useModelPreferences";
import { variantChoices } from "../hooks/useModelSelection";
import { useSkills } from "../hooks/useSkills";
import { pluralizeCount } from "../lib/format";
import type { AgentSummary, ModelOption } from "../types";
import { filterSkills } from "../utils/skillSearch";
import {
  AgentMentionMenu,
  extractDelegatedAgent,
  filterAgents,
  findActiveMention,
  replaceActiveMention,
} from "./AgentMentionMenu";
import { SlashCommandMenu } from "./SlashCommandMenu";

interface InputBarProps {
  models: ModelOption[];
  selectedModel: string;
  selectedVariant?: string | null;
  selectionPending?: boolean;
  modelPreferences: ModelPreferences;
  onModelChange: (modelId: string) => void;
  onVariantChange: (variant: string | null) => void;
  agents?: AgentSummary[];
  selectedAgentId?: string | null;
  onAgentChange?: (agentId: string | null) => void;
  onReloadAgents?: () => void;
  onSend: (
    message: string,
    invokedSkill?: { name: string; args?: string },
    delegatedAgent?: { name: string; task: string },
    image?: string
  ) => void;
  onCancelStream?: () => void;
  isStreaming?: boolean;
  disabled?: boolean;
  unavailableMessage?: string;
  unavailableDetail?: string;
  unavailableActionLabel?: string;
  onUnavailableAction?: () => void;
  workspacePath?: string;
}

const SLASH_REGEX = /^\/([a-zA-Z0-9-]+)(?:[ \t]+([\s\S]*))?$/;
const EMPTY_AGENTS: AgentSummary[] = [];
const VARIANT_MENU_MAX_WIDTH = 352;
const VARIANT_MENU_MAX_HEIGHT = 288;
const MENU_GAP = 8;
const MENU_EDGE_INSET = 8;
const MENU_MIN_USEFUL_HEIGHT = 160;

type VariantMenuPlacement = "above" | "below";

interface VariantMenuLayout {
  left: number;
  width: number;
  maxHeight: number;
  placement: VariantMenuPlacement;
}

function clipsOverflow(value: string) {
  return value
    .split(" ")
    .some((part) => part === "auto" || part === "clip" || part === "hidden" || part === "scroll");
}

function getVisibleBounds(anchor: HTMLElement) {
  const viewport = window.visualViewport;
  const viewportLeft = viewport?.offsetLeft ?? 0;
  const viewportTop = viewport?.offsetTop ?? 0;
  const bounds = {
    left: viewportLeft,
    right: viewportLeft + (viewport?.width ?? window.innerWidth),
    top: viewportTop,
    bottom: viewportTop + (viewport?.height ?? window.innerHeight),
  };

  let ancestor = anchor.parentElement;
  while (ancestor) {
    const style = window.getComputedStyle(ancestor);
    const rect = ancestor.getBoundingClientRect();
    // display: contents ancestors generate no box, so their rect is meaningless.
    if (style.display === "contents" || rect.width === 0 || rect.height === 0) {
      ancestor = ancestor.parentElement;
      continue;
    }
    const clipsX = clipsOverflow(style.overflowX) || clipsOverflow(style.overflow);
    const clipsY = clipsOverflow(style.overflowY) || clipsOverflow(style.overflow);

    if (clipsX) {
      bounds.left = Math.max(bounds.left, rect.left);
      bounds.right = Math.min(bounds.right, rect.right);
    }
    if (clipsY) {
      bounds.top = Math.max(bounds.top, rect.top);
      bounds.bottom = Math.min(bounds.bottom, rect.bottom);
    }

    ancestor = ancestor.parentElement;
  }

  return bounds;
}

function getVariantMenuLayout(anchor: HTMLElement): VariantMenuLayout {
  const anchorRect = anchor.getBoundingClientRect();
  const bounds = getVisibleBounds(anchor);
  const availableWidth = Math.max(0, bounds.right - bounds.left - MENU_EDGE_INSET * 2);
  const width = Math.min(VARIANT_MENU_MAX_WIDTH, availableWidth);
  const minimumLeft = bounds.left + MENU_EDGE_INSET;
  const maximumLeft = Math.max(minimumLeft, bounds.right - MENU_EDGE_INSET - width);
  const viewportLeft = Math.min(Math.max(anchorRect.left, minimumLeft), maximumLeft);
  const spaceAbove = Math.max(0, anchorRect.top - MENU_GAP - (bounds.top + MENU_EDGE_INSET));
  const spaceBelow = Math.max(0, bounds.bottom - MENU_EDGE_INSET - anchorRect.bottom - MENU_GAP);
  const placement: VariantMenuPlacement =
    spaceAbove >= Math.min(MENU_MIN_USEFUL_HEIGHT, VARIANT_MENU_MAX_HEIGHT) ||
    spaceAbove >= spaceBelow
      ? "above"
      : "below";

  return {
    left: viewportLeft - anchorRect.left,
    width,
    maxHeight: Math.min(VARIANT_MENU_MAX_HEIGHT, placement === "above" ? spaceAbove : spaceBelow),
    placement,
  };
}

export function InputBar({
  models,
  selectedModel,
  selectedVariant = null,
  selectionPending = false,
  modelPreferences,
  onModelChange,
  onVariantChange,
  agents = EMPTY_AGENTS,
  selectedAgentId = null,
  onAgentChange,
  onReloadAgents,
  onSend,
  onCancelStream,
  isStreaming = false,
  disabled = false,
  unavailableMessage = "No available models",
  unavailableDetail,
  unavailableActionLabel = "Open Settings",
  onUnavailableAction,
  workspacePath,
}: InputBarProps) {
  const [value, setValue] = useState("");
  const [modelOpen, setModelOpen] = useState(false);
  const [variantOpen, setVariantOpen] = useState(false);
  const [variantMenuLayout, setVariantMenuLayout] = useState<VariantMenuLayout | null>(null);
  const [modelQuery, setModelQuery] = useState("");
  const [showHiddenModels, setShowHiddenModels] = useState(false);
  const [activeOptionIndex, setActiveOptionIndex] = useState(0);
  const [slashFilter, setSlashFilter] = useState("");
  const [showSlashMenu, setShowSlashMenu] = useState(false);
  const [caretIndex, setCaretIndex] = useState(0);
  const [activeMentionIndex, setActiveMentionIndex] = useState(0);
  const [mentionDismissed, setMentionDismissed] = useState(false);
  const [unknownSkill, setUnknownSkill] = useState<string | null>(null);
  const [image, setImage] = useState<string>();
  const [reading, setReading] = useState(false);
  const [imageError, setImageError] = useState<string>();
  const sendText = value.trim() || (image ? "Describe this image." : "");

  function pasteImage(event: React.ClipboardEvent<HTMLTextAreaElement>) {
    const files = Array.from(event.clipboardData.files ?? []).filter((file) =>
      file.type.startsWith("image/")
    );
    const item = Array.from(event.clipboardData.items ?? []).find(
      (item) => item.kind === "file" && item.type.startsWith("image/")
    );
    if (!files.length && !item) return;
    event.preventDefault();
    const file = files[0] ?? item?.getAsFile();
    if (image || reading || files.length > 1) return setImageError("Attach one image at a time.");
    if (
      !file?.size ||
      !["image/png", "image/jpeg", "image/webp"].includes(file.type) ||
      file.size > 5 * 1024 * 1024
    ) {
      return setImageError("Paste a PNG, JPEG or WebP image up to 5 MiB.");
    }
    setReading(true);
    setImageError(undefined);
    const reader = new FileReader();
    reader.onloadend = () => {
      setReading(false);
      if (typeof reader.result === "string") setImage(reader.result);
      else setImageError("Could not read the pasted image.");
    };
    reader.readAsDataURL(file);
  }

  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const pickerRef = useRef<HTMLDivElement>(null);
  const variantPickerRef = useRef<HTMLDivElement>(null);
  const modelTriggerRef = useRef<HTMLButtonElement>(null);
  const modelSearchRef = useRef<HTMLInputElement>(null);
  const modelOptionRefs = useRef<Array<HTMLDivElement | null>>([]);
  const selectedFromMenu = useRef(false);
  const pickedMentionAgentRef = useRef<string | null>(null);

  const { skills, reloadSkills } = useSkills(workspacePath);

  const currentModel = models.find((m) => m.id === selectedModel);
  const { variants, currentVariant } = variantChoices(currentModel, selectedVariant);
  const selectedModelFallbackLabel = selectedModel
    ? selectedModel.split("::").slice(1).join(" · ")
    : "";
  const noModels = models.length === 0;
  const stopStream = isStreaming ? onCancelStream : undefined;
  const slashName = value.trimStart().split("\n", 1)[0].match(SLASH_REGEX)?.[1]?.toLowerCase();
  const activeSkill = useMemo(
    () => slashName && skills.find((skill) => skill.name.toLowerCase() === slashName),
    [skills, slashName]
  );
  const sendDisabled =
    reading || disabled || !currentModel || currentModel.configured === false || selectionPending;
  const variantDisabled = disabled || currentModel?.configured === false;
  const currentModelConfigured = currentModel?.configured !== false;
  const modelStatus = selectionPending
    ? "Saving model…"
    : !currentModel && !noModels
      ? "Select an available model"
      : currentModelConfigured
        ? (currentModel?.providerLabel ?? currentModel?.provider)
        : "Not configured";

  const sortedVisibleModels = useMemo(() => {
    const visible = models.filter((option) => !modelPreferences.hidden.has(option.id));
    visible.sort(
      (a, b) =>
        Number(modelPreferences.favorites.has(b.id)) - Number(modelPreferences.favorites.has(a.id))
    );
    return visible;
  }, [models, modelPreferences]);

  const { visibleModels, hiddenModels } = useMemo(() => {
    const tokens = modelQuery.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const matches = (option: ModelOption) => {
      if (tokens.length === 0) return true;
      const haystack =
        `${option.name} ${option.provider} ${option.providerLabel ?? ""} ${option.model}`.toLowerCase();
      return tokens.every((token) => haystack.includes(token));
    };
    return {
      visibleModels: sortedVisibleModels.filter(matches),
      hiddenModels: models.filter(
        (option) => modelPreferences.hidden.has(option.id) && matches(option)
      ),
    };
  }, [models, modelQuery, modelPreferences, sortedVisibleModels]);

  const activeOptionIndexClamped = Math.min(
    activeOptionIndex,
    Math.max(visibleModels.length - 1, 0)
  );

  const activeMention = useMemo(() => findActiveMention(value, caretIndex), [value, caretIndex]);
  const mentionFilter = activeMention?.query ?? "";
  const showMentionMenu = !mentionDismissed && activeMention !== null;

  const filteredAgents = useMemo(
    () => filterAgents(agents, mentionFilter),
    [agents, mentionFilter]
  );

  const activeMentionIndexClamped = Math.min(
    activeMentionIndex,
    Math.max(filteredAgents.length - 1, 0)
  );

  const selectModelFromMenu = useCallback(
    (option: ModelOption) => {
      if (option.configured === false) return;
      onModelChange(option.id);
      setModelOpen(false);
      modelTriggerRef.current?.focus();
    },
    [onModelChange]
  );

  const stepActiveOption = useCallback(
    (direction: 1 | -1) => {
      setActiveOptionIndex((index) => {
        let next = Math.min(index, Math.max(visibleModels.length - 1, 0));
        for (let steps = 0; steps < visibleModels.length; steps += 1) {
          next += direction;
          if (next < 0 || next >= visibleModels.length) break;
          if (visibleModels[next].configured !== false) return next;
        }
        return index;
      });
    },
    [visibleModels]
  );

  const handleModelSearchKeyDown = useCallback(
    (event: React.KeyboardEvent) => {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        stepActiveOption(1);
        return;
      }
      if (event.key === "ArrowUp") {
        event.preventDefault();
        stepActiveOption(-1);
        return;
      }
      if (event.key === "Enter") {
        event.preventDefault();
        const target = visibleModels[activeOptionIndexClamped];
        if (target) selectModelFromMenu(target);
      }
    },
    [visibleModels, activeOptionIndexClamped, selectModelFromMenu, stepActiveOption]
  );

  useEffect(() => {
    if (selectedFromMenu.current) {
      selectedFromMenu.current = false;
      return;
    }

    const firstLine = value.split("\n")[0] ?? "";
    if (firstLine.startsWith("/")) {
      const hasSpace = /\s/.test(firstLine);
      const match = firstLine.match(/^\/([a-zA-Z0-9-]*)/);
      if (match && !hasSpace) {
        setSlashFilter(match[1]);
        setShowSlashMenu(true);
        setUnknownSkill(null);
      } else {
        setShowSlashMenu(false);
      }
    } else {
      setShowSlashMenu(false);
      setSlashFilter("");
      setUnknownSkill(null);
    }
  }, [value]);

  useEffect(() => {
    if (!modelOpen && !variantOpen) return;
    const closeMenus = () => {
      setModelOpen(false);
      setVariantOpen(false);
    };
    const handlePointerDown = (event: MouseEvent) => {
      if (pickerRef.current?.contains(event.target as Node)) return;
      closeMenus();
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        closeMenus();
        if (modelOpen) modelTriggerRef.current?.focus();
      }
    };
    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [modelOpen, variantOpen]);

  useEffect(() => {
    if (!modelOpen) return;
    modelSearchRef.current?.focus();
  }, [modelOpen]);

  useEffect(() => {
    if (!modelOpen) return;
    modelOptionRefs.current[activeOptionIndexClamped]?.scrollIntoView?.({ block: "nearest" });
  }, [modelOpen, activeOptionIndexClamped]);

  useLayoutEffect(() => {
    if (!variantOpen || !variantPickerRef.current) return;

    const anchor = variantPickerRef.current;
    const updateLayout = () => setVariantMenuLayout(getVariantMenuLayout(anchor));
    updateLayout();

    const resizeObserver =
      typeof ResizeObserver === "undefined" ? null : new ResizeObserver(updateLayout);
    resizeObserver?.observe(anchor);
    if (pickerRef.current) resizeObserver?.observe(pickerRef.current);

    window.addEventListener("resize", updateLayout);
    window.addEventListener("scroll", updateLayout, true);
    window.visualViewport?.addEventListener("resize", updateLayout);
    window.visualViewport?.addEventListener("scroll", updateLayout);

    return () => {
      resizeObserver?.disconnect();
      window.removeEventListener("resize", updateLayout);
      window.removeEventListener("scroll", updateLayout, true);
      window.visualViewport?.removeEventListener("resize", updateLayout);
      window.visualViewport?.removeEventListener("scroll", updateLayout);
    };
  }, [variantOpen]);

  const variantMenuStyle: CSSProperties | undefined = variantMenuLayout
    ? {
        left: variantMenuLayout.left,
        width: variantMenuLayout.width,
        maxHeight: variantMenuLayout.maxHeight,
        top: variantMenuLayout.placement === "below" ? "calc(100% + 0.5rem)" : "auto",
        bottom: variantMenuLayout.placement === "above" ? "calc(100% + 0.5rem)" : "auto",
        transformOrigin: variantMenuLayout.placement === "above" ? "bottom left" : "top left",
      }
    : undefined;

  const handleSlashSelect = useCallback((name: string) => {
    selectedFromMenu.current = true;
    setValue((current) => {
      const lines = current.split("\n");
      const firstLine = lines[0] ?? "";
      const updatedFirstLine = firstLine.replace(/^\/[a-zA-Z0-9-]*/, `/${name}`);
      return [updatedFirstLine, ...lines.slice(1)].join("\n");
    });
    setShowSlashMenu(false);
    setSlashFilter("");
    setUnknownSkill(null);
    textareaRef.current?.focus();
  }, []);

  const handleMentionSelect = useCallback(
    (name: string) => {
      const targetMention = activeMention ?? findActiveMention(value, value.length);
      if (!targetMention) return;
      const { value: nextValue, caretIndex: nextCaret } = replaceActiveMention(
        value,
        targetMention,
        name
      );
      pickedMentionAgentRef.current = name;
      setValue(nextValue);
      setCaretIndex(nextCaret);
      setActiveMentionIndex(0);
      setMentionDismissed(true);
      const textarea = textareaRef.current;
      textarea?.focus();
      if (textarea && typeof requestAnimationFrame !== "undefined") {
        requestAnimationFrame(() => {
          textarea.setSelectionRange?.(nextCaret, nextCaret);
        });
      }
    },
    [activeMention, value]
  );

  const send = useCallback(
    (...args: Parameters<InputBarProps["onSend"]>) => {
      if (image) onSend(args[0], args[1], args[2], image);
      else onSend(...args);
      setImage(undefined);
      setImageError(undefined);
    },
    [image, onSend]
  );

  const doSend = useCallback(
    (text: string) => {
      const firstLine = text.split("\n")[0] ?? text;
      const rest = text.split("\n").slice(1).join("\n").trim();
      const match = firstLine.match(SLASH_REGEX);
      if (match) {
        const skillName = match[1];
        const args = match[2]?.trim();
        const knownSkill = skills.find((s) => s.name.toLowerCase() === skillName.toLowerCase());
        if (knownSkill) {
          const promptMessage = [args, rest].filter(Boolean).join("\n");
          send(promptMessage || "", { name: knownSkill.name, args: args || undefined });
        } else {
          setUnknownSkill(skillName);
          return;
        }
      } else {
        const delegated = extractDelegatedAgent(text, agents, pickedMentionAgentRef.current);
        if (delegated) {
          send(text, undefined, delegated);
        } else {
          send(text);
        }
      }
      pickedMentionAgentRef.current = null;
      setValue("");
      setCaretIndex(0);
      setActiveMentionIndex(0);
      setUnknownSkill(null);
      setMentionDismissed(false);
      if (textareaRef.current) {
        textareaRef.current.style.height = "auto";
      }
    },
    [agents, skills, send]
  );

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent) => {
      if (showMentionMenu) {
        if (e.key === "ArrowDown" && filteredAgents.length > 0) {
          e.preventDefault();
          setActiveMentionIndex((current) => (current + 1) % filteredAgents.length);
          return;
        }

        if (e.key === "ArrowUp" && filteredAgents.length > 0) {
          e.preventDefault();
          setActiveMentionIndex(
            (current) => (current - 1 + filteredAgents.length) % filteredAgents.length
          );
          return;
        }

        if ((e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) && filteredAgents.length > 0) {
          const target = filteredAgents[activeMentionIndexClamped]?.name;
          if (target) {
            e.preventDefault();
            handleMentionSelect(target);
            return;
          }
        }

        if (e.key === "Escape") {
          e.preventDefault();
          setMentionDismissed(true);
          return;
        }
      }

      if (e.key === "Tab" && showSlashMenu) {
        const firstLine = value.split("\n")[0] ?? "";
        const match = firstLine.match(/^\/([a-zA-Z0-9-]*)/);
        if (match) {
          const lower = match[1].toLowerCase();
          const exact = skills.find((s) => s.name.toLowerCase() === lower);
          if (!exact) {
            const { filtered, suggestion } = filterSkills(skills, lower);
            const target = filtered[0]?.name ?? suggestion;
            if (target) {
              e.preventDefault();
              handleSlashSelect(target);
              return;
            }
          }
        }
      }

      if (e.key === "Escape" && unknownSkill) {
        e.preventDefault();
        if (sendDisabled) return;
        send(value);
        setValue("");
        setUnknownSkill(null);
        if (textareaRef.current) {
          textareaRef.current.style.height = "auto";
        }
        return;
      }

      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        if (sendText && !sendDisabled) {
          doSend(sendText);
        }
      }
    },
    [
      value,
      sendDisabled,
      sendText,
      doSend,
      showSlashMenu,
      skills,
      handleSlashSelect,
      unknownSkill,
      send,
      showMentionMenu,
      filteredAgents,
      activeMentionIndexClamped,
      handleMentionSelect,
    ]
  );
  const handleInput = useCallback((e: React.ChangeEvent<HTMLTextAreaElement>) => {
    const el = e.target;
    const nextValue = el.value;
    const nextCaret = el.selectionStart ?? nextValue.length;
    setValue(nextValue);
    setCaretIndex(nextCaret);
    setActiveMentionIndex(0);
    setMentionDismissed(false);
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 200)}px`;
  }, []);

  const syncCaret = useCallback((e: React.SyntheticEvent<HTMLTextAreaElement>) => {
    const pos = e.currentTarget.selectionStart;
    if (typeof pos === "number") {
      setCaretIndex(pos);
    }
  }, []);

  const handleKeyUp = useCallback(
    (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
      if (
        e.key === "ArrowUp" ||
        e.key === "ArrowDown" ||
        e.key === "Enter" ||
        e.key === "Tab" ||
        e.key === "Escape"
      ) {
        return;
      }
      syncCaret(e);
    },
    [syncCaret]
  );

  return (
    <div className="input-bar bg-surface-elevated border-t border-surface-overlay flex shrink-0 flex-col gap-2 p-3 z-[--z-sticky-input]">
      <div className="composer-shell flex w-full max-w-[1040px] flex-col gap-2 self-center">
        <div className="relative">
          <SlashCommandMenu
            skills={skills}
            filter={slashFilter}
            visible={showSlashMenu}
            onSelect={handleSlashSelect}
            onReload={reloadSkills}
          />
          <AgentMentionMenu
            agents={agents}
            filteredAgents={filteredAgents}
            query={mentionFilter}
            visible={showMentionMenu}
            activeIndex={activeMentionIndexClamped}
            onActiveIndexChange={setActiveMentionIndex}
            onSelect={handleMentionSelect}
            onReload={onReloadAgents}
          />
        </div>
        {unknownSkill && (
          <div className="px-3 text-caption text-status-error">
            Unknown skill: <span className="font-mono">/{unknownSkill}</span>. Press Esc to send
            anyway.
          </div>
        )}
        <div className="composer-deck min-h-[--input-min-height] rounded-lg p-2">
          <div className="composer-control-strip flex flex-col gap-2 border-b border-surface-overlay/80 pb-2 md:flex-row md:items-center md:justify-between">
            <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2" ref={pickerRef}>
              <div className="relative min-w-0 max-w-full flex-[1_1_12rem]">
                <Button
                  ref={modelTriggerRef}
                  variant="outline"
                  size="default"
                  className="composer-control-button h-10 w-full min-w-0 justify-start gap-2 rounded-md px-2.5"
                  onClick={() => {
                    if (!modelOpen) {
                      const selectedIndex = sortedVisibleModels.findIndex(
                        (option) => option.id === selectedModel
                      );
                      setModelQuery("");
                      setShowHiddenModels(false);
                      setActiveOptionIndex(Math.max(selectedIndex, 0));
                    }
                    setModelOpen((open) => !open);
                    setVariantOpen(false);
                  }}
                  disabled={disabled && models.length > 0}
                  aria-expanded={modelOpen}
                  aria-label="Select model"
                >
                  <Cpu className="size-3.5 shrink-0 text-text-muted" aria-hidden="true" />
                  <span className="flex min-w-0 flex-1 flex-col items-start leading-tight">
                    <span className="text-[10px] font-medium uppercase tracking-[0.12em] text-text-muted">
                      Model
                    </span>
                    <span
                      className="max-w-full truncate font-mono text-caption text-text-primary"
                      title={currentModel?.name || selectedModelFallbackLabel || undefined}
                    >
                      {currentModel?.name || selectedModelFallbackLabel || unavailableMessage}
                    </span>
                  </span>
                  <ChevronDown className="size-3.5 shrink-0 text-text-muted" aria-hidden="true" />
                </Button>
                {modelOpen && (!disabled || noModels) && (
                  <div className="model-menu absolute bottom-full start-0 mb-2 flex max-h-[320px] w-96 max-w-[calc(100vw-2rem)] origin-bottom-left rtl:origin-bottom-right flex-col overflow-hidden rounded-lg border border-surface-overlay bg-surface-elevated z-(--z-dropdowns)">
                    {models.length === 0 ? (
                      <div className="flex flex-col gap-1 overflow-y-auto overscroll-contain p-3 text-body-sm text-text-muted">
                        <strong className="font-medium text-text-primary">
                          {unavailableMessage}
                        </strong>
                        {unavailableDetail && <span>{unavailableDetail}</span>}
                        {onUnavailableAction && (
                          <button
                            className="hit-target self-start text-caption text-accent-structure"
                            type="button"
                            onClick={onUnavailableAction}
                          >
                            {unavailableActionLabel}
                          </button>
                        )}
                      </div>
                    ) : (
                      <>
                        <div className="border-b border-surface-overlay p-2">
                          <div className="relative flex items-center">
                            <Search
                              className="pointer-events-none absolute left-2.5 size-3.5 text-text-muted"
                              aria-hidden="true"
                            />
                            <input
                              ref={modelSearchRef}
                              role="combobox"
                              aria-autocomplete="list"
                              aria-expanded="true"
                              aria-controls="model-menu-listbox"
                              aria-activedescendant={
                                visibleModels.length > 0
                                  ? `model-option-${activeOptionIndexClamped}`
                                  : undefined
                              }
                              aria-label="Search models"
                              className="h-8 w-full rounded-md border border-transparent bg-surface-base pl-8 pr-2.5 font-body text-body-sm text-text-primary outline-none transition-colors duration-150 ease-out-quart placeholder:text-text-muted focus:border-accent-action"
                              placeholder="Search models"
                              value={modelQuery}
                              enterKeyHint="search"
                              autoCapitalize="none"
                              autoCorrect="off"
                              spellCheck={false}
                              onChange={(event) => {
                                // Search changes intentionally reset keyboard selection.
                                setModelQuery(event.target.value);
                                setActiveOptionIndex(0);
                              }}
                              onKeyDown={handleModelSearchKeyDown}
                            />
                          </div>
                        </div>
                        <div className="flex-1 overflow-y-auto overscroll-contain">
                          <div id="model-menu-listbox" role="listbox" aria-label="Models">
                            {visibleModels.map((m, index) => {
                              const isActive = m.id === selectedModel;
                              const isDisabled = m.configured === false;
                              const isFavorite = modelPreferences.favorites.has(m.id);
                              const isHighlighted = index === activeOptionIndexClamped;
                              return (
                                <div
                                  key={m.id}
                                  ref={(el) => {
                                    modelOptionRefs.current[index] = el;
                                  }}
                                  className={`group flex min-h-11 w-full items-center gap-0.5 px-2 ${
                                    isHighlighted ? "bg-surface-overlay" : ""
                                  }`}
                                >
                                  <button
                                    type="button"
                                    id={`model-option-${index}`}
                                    onMouseEnter={() => setActiveOptionIndex(index)}
                                    className={`flex min-w-0 flex-1 flex-wrap items-baseline justify-between gap-x-3 gap-y-0.5 rounded-sm px-1 py-2 text-left ${
                                      isDisabled
                                        ? "cursor-not-allowed opacity-40"
                                        : "cursor-pointer active:bg-surface-overlay"
                                    }`}
                                    role="option"
                                    aria-selected={isActive}
                                    aria-disabled={isDisabled || undefined}
                                    tabIndex={-1}
                                    disabled={isDisabled}
                                    onClick={() => selectModelFromMenu(m)}
                                  >
                                    <span className="min-w-0 max-w-full [overflow-wrap:anywhere] text-body-sm leading-snug text-text-primary">
                                      {m.name}
                                    </span>
                                    <span className="flex min-w-0 max-w-full items-center gap-1.5 font-mono text-caption text-text-muted">
                                      <span className="truncate">
                                        {m.providerLabel ?? m.provider}
                                      </span>
                                      {m.configured === false && (
                                        <span className="shrink-0 text-caption uppercase tracking-[0.03em] text-status-error">
                                          Not configured
                                        </span>
                                      )}
                                      {isActive && (
                                        <Check
                                          className="size-3.5 shrink-0 text-accent-action"
                                          aria-hidden="true"
                                        />
                                      )}
                                    </span>
                                  </button>
                                  <button
                                    type="button"
                                    className="flex size-7 shrink-0 items-center justify-center rounded-md text-text-muted transition-[color,transform,scale] duration-150 ease-out-quart hover:text-text-primary active:scale-95"
                                    aria-label={
                                      isFavorite
                                        ? `Remove ${m.name} from favorites`
                                        : `Add ${m.name} to favorites`
                                    }
                                    aria-pressed={isFavorite}
                                    title={
                                      isFavorite ? "Remove from favorites" : "Add to favorites"
                                    }
                                    onClick={(event) => {
                                      event.stopPropagation();
                                      modelPreferences.onToggleFavorite(m.id);
                                    }}
                                  >
                                    <Star
                                      className={`size-3.5 ${isFavorite ? "fill-current text-accent-structure" : ""}`}
                                      aria-hidden="true"
                                    />
                                  </button>
                                  <button
                                    type="button"
                                    className="flex size-7 shrink-0 items-center justify-center rounded-md text-text-muted transition-[color,transform,scale] duration-150 ease-out-quart hover:text-text-primary active:scale-95"
                                    aria-label={`Hide ${m.name} from picker`}
                                    title="Hide from picker"
                                    onClick={(event) => {
                                      event.stopPropagation();
                                      modelPreferences.onToggleHidden(m.id);
                                    }}
                                  >
                                    <Eye className="size-3.5" aria-hidden="true" />
                                  </button>
                                </div>
                              );
                            })}
                            {visibleModels.length === 0 && (
                              <div
                                className="px-3 py-4 text-body-sm text-text-muted"
                                role="option"
                                aria-selected={false}
                                aria-disabled="true"
                                tabIndex={-1}
                              >
                                {modelQuery.trim() ? "No matching models." : "No visible models."}
                              </div>
                            )}
                          </div>
                          {hiddenModels.length > 0 && (
                            <div className="border-t border-surface-overlay">
                              <button
                                type="button"
                                className="flex min-h-9 w-full cursor-pointer items-center justify-between px-3 text-caption text-text-muted transition-colors duration-150 ease-out-quart hover:text-text-secondary"
                                onClick={() => setShowHiddenModels((open) => !open)}
                                aria-expanded={showHiddenModels}
                              >
                                <span>
                                  {showHiddenModels ? "Hide" : "Show"}{" "}
                                  {pluralizeCount(hiddenModels.length, "hidden model")}
                                </span>
                                <ChevronDown
                                  className={`size-3.5 transition-transform duration-150 ease-out-quart ${showHiddenModels ? "rotate-180" : ""}`}
                                  aria-hidden="true"
                                />
                              </button>
                              {showHiddenModels &&
                                hiddenModels.map((m) => (
                                  <div
                                    key={m.id}
                                    className="flex min-h-9 w-full items-center gap-1 px-2 opacity-50"
                                  >
                                    <div className="flex min-w-0 flex-1 flex-wrap items-baseline justify-between gap-x-2 gap-y-0.5 px-1">
                                      <span className="min-w-0 max-w-full [overflow-wrap:anywhere] text-body-sm leading-snug text-text-primary">
                                        {m.name}
                                      </span>
                                      <span className="min-w-0 max-w-full truncate font-mono text-caption text-text-muted">
                                        {m.providerLabel ?? m.provider}
                                      </span>
                                    </div>
                                    <button
                                      type="button"
                                      className="flex size-7 shrink-0 items-center justify-center rounded-md text-text-muted transition-[color,transform,scale] duration-150 ease-out-quart hover:text-text-primary active:scale-95"
                                      aria-label={`Show ${m.name} in picker`}
                                      title="Show in picker"
                                      onClick={() => modelPreferences.onToggleHidden(m.id)}
                                    >
                                      <EyeOff className="size-3.5" aria-hidden="true" />
                                    </button>
                                  </div>
                                ))}
                            </div>
                          )}
                        </div>
                      </>
                    )}
                  </div>
                )}
              </div>
              {agents.length > 0 && (
                <div className="min-w-[min(10rem,100%)] max-w-full flex-1 sm:flex-none">
                  <label className="flex min-h-10 w-full flex-col justify-center rounded-md border border-surface-overlay bg-surface-base px-2.5 py-1">
                    <span className="text-[10px] font-medium uppercase tracking-[0.12em] text-text-muted">
                      Agent
                    </span>
                    <select
                      className="w-full bg-transparent font-mono text-caption text-text-primary outline-none"
                      value={selectedAgentId ?? ""}
                      onChange={(event) => onAgentChange?.(event.target.value || null)}
                      disabled={disabled}
                      aria-label="Select agent"
                    >
                      <option value="">General</option>
                      {agents.map((agent) => (
                        <option key={agent.name} value={agent.name}>
                          {agent.name}
                        </option>
                      ))}
                    </select>
                  </label>
                </div>
              )}
              {variants.length > 0 && (
                <div
                  ref={variantPickerRef}
                  className="relative min-w-[min(10rem,100%)] max-w-full flex-1 sm:flex-none"
                >
                  <Button
                    variant="outline"
                    size="default"
                    className="composer-control-button h-10 w-full justify-start gap-2 rounded-md px-2.5 sm:w-48"
                    onClick={() => {
                      setVariantOpen((open) => !open);
                      setModelOpen(false);
                    }}
                    disabled={variantDisabled}
                    aria-expanded={variantOpen}
                    aria-label="Select variant"
                  >
                    <GitBranch className="size-3.5 shrink-0 text-text-muted" aria-hidden="true" />
                    <span className="flex min-w-0 flex-1 flex-col items-start leading-tight">
                      <span className="text-[10px] font-medium uppercase tracking-[0.12em] text-text-muted">
                        Variant
                      </span>
                      <span className="max-w-full truncate font-mono text-caption text-text-primary">
                        {currentVariant?.name || "Default"}
                      </span>
                    </span>
                    <ChevronDown className="size-3.5 shrink-0 text-text-muted" aria-hidden="true" />
                  </Button>
                  {variantOpen && !variantDisabled && (
                    <div
                      className="model-menu variant-menu absolute overflow-y-auto rounded-lg border border-surface-overlay bg-surface-elevated z-(--z-dropdowns)"
                      style={variantMenuStyle}
                      role="listbox"
                    >
                      {variants.map((variant) => {
                        const isActive = selectedVariant === variant.id;
                        const isDisabled = currentModel?.configured === false;
                        const baseClass =
                          "variant-option flex w-full flex-col items-start gap-1 px-3 py-2.5 text-left";
                        const activeClass = isActive ? " bg-surface-overlay" : "";
                        const disabledClass = isDisabled
                          ? " opacity-40 cursor-not-allowed hover:bg-transparent"
                          : " hover:bg-surface-overlay active:bg-surface-overlay";
                        return (
                          <button
                            type="button"
                            key={variant.id ?? "default"}
                            className={`${baseClass}${activeClass}${disabledClass}`}
                            role="option"
                            aria-selected={isActive}
                            disabled={isDisabled}
                            onClick={() => {
                              if (currentModel?.configured !== false) {
                                onVariantChange(variant.id);
                              }
                              setVariantOpen(false);
                            }}
                          >
                            <span className="flex w-full min-w-0 items-center justify-between gap-3">
                              <span className="truncate text-body-sm font-medium text-text-primary">
                                {variant.name}
                              </span>
                              {currentModel?.configured === false && (
                                <span className="text-caption uppercase tracking-[0.03em] text-status-error">
                                  Not configured
                                </span>
                              )}
                            </span>
                            <span className="w-full min-w-0 max-w-[34ch] text-body-sm leading-snug text-text-muted [overflow-wrap:anywhere]">
                              {variant.description}
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              )}
            </div>
            <span
              className="composer-skill-chip rounded-md bg-surface-overlay px-2 py-1 text-caption text-text-secondary"
              data-active={Boolean(activeSkill)}
              aria-hidden={!activeSkill}
            >
              Skill selected
            </span>
            {!noModels && (
              <span
                role="status"
                className={
                  currentModel && !selectionPending
                    ? "hidden min-w-0 items-center gap-2 text-caption text-text-muted md:flex"
                    : `text-caption ${selectionPending ? "text-text-muted" : "text-status-warning"}`
                }
              >
                {currentModel && !selectionPending && (
                  <span
                    className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                      currentModelConfigured ? "bg-status-success" : "bg-status-warning"
                    }`}
                    aria-hidden="true"
                  />
                )}
                <span
                  className={currentModel && !selectionPending ? "truncate font-mono" : undefined}
                >
                  {modelStatus}
                </span>
              </span>
            )}
          </div>
          {reading && <span role="status">Reading image…</span>}
          {image && (
            <div className="flex items-center gap-2 pt-2">
              <img
                src={image}
                alt="Pasted attachment"
                className="size-16 rounded-md object-contain"
              />
              <button
                type="button"
                className="p-2 text-text-secondary hover:text-text-primary"
                onClick={() => {
                  setImage(undefined);
                  setImageError(undefined);
                  textareaRef.current?.focus();
                }}
              >
                Remove image
              </button>
            </div>
          )}
          {imageError && <div role="alert">{imageError}</div>}
          <div className="flex items-end gap-2 pt-2">
            <textarea
              ref={textareaRef}
              onPaste={pasteImage}
              className="composer-input min-h-12 max-h-[200px] flex-1 resize-none overflow-y-auto overscroll-contain rounded-md bg-transparent px-2 py-2 font-body text-body leading-relaxed text-text-primary placeholder:text-text-muted disabled:opacity-50"
              enterKeyHint="send"
              placeholder={
                noModels
                  ? unavailableMessage
                  : agents.length > 0
                    ? "Ask Gospel to work in this workspace — type @ for agents, / for skills"
                    : "Ask Gospel to work in this workspace"
              }
              value={value}
              onChange={handleInput}
              onClick={syncCaret}
              onKeyUp={handleKeyUp}
              onKeyDown={handleKeyDown}
              disabled={disabled || noModels}
              rows={1}
              aria-label="Message input"
            />
            <Button
              variant="default"
              size="icon"
              className={`size-10 rounded-md text-text-inverse hover:opacity-90 disabled:opacity-30 ${
                stopStream ? "bg-status-error" : "bg-accent-action"
              }`}
              disabled={!stopStream && (sendDisabled || !sendText)}
              onClick={() => {
                if (stopStream) stopStream();
                else if (sendText && !sendDisabled) doSend(sendText);
              }}
              aria-label={stopStream ? "Stop streaming" : "Send message"}
            >
              <span className="icon-swap" data-active={Boolean(stopStream)} aria-hidden="true">
                <Send className="size-4" />
                <Square className="size-4" />
              </span>
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}
