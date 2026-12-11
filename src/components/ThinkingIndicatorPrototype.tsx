import { type CSSProperties, useCallback, useState } from "react";
import { PrototypeVariantSwitcher } from "./PrototypeVariantSwitcher";

/**
 * PROTOTYPE — throwaway answer to: “What should Gospel's pre-stream thinking
 * state look like?” Three variants switchable with ?thinking=loom|aurora|orbit
 * on the existing chat route. Delete the losers and this comment after a win.
 */
export const THINKING_PROTOTYPE_VARIANTS = [
  { id: "loom", label: "Signal loom" },
  { id: "aurora", label: "Aurora draft" },
  { id: "orbit", label: "Orbital cognition" },
] as const;

export type ThinkingPrototypeVariant = (typeof THINKING_PROTOTYPE_VARIANTS)[number]["id"];

const DEFAULT_VARIANT: ThinkingPrototypeVariant = "loom";
const VARIANT_IDS = new Set<string>(THINKING_PROTOTYPE_VARIANTS.map((variant) => variant.id));
const LOOM_BARS = Array.from({ length: 40 }, (_, index) => ({
  id: `loom-bar-${index}`,
  index,
}));
const AURORA_TOKENS = [
  ["9px", "7px"],
  ["18px", "10px"],
  ["7px", "6px"],
  ["13px", "12px"],
  ["22px", "8px"],
  ["8px", "11px"],
  ["15px", "7px"],
  ["10px", "13px"],
  ["25px", "9px"],
  ["8px", "6px"],
  ["17px", "11px"],
  ["11px", "8px"],
  ["20px", "12px"],
  ["7px", "7px"],
  ["14px", "10px"],
  ["23px", "8px"],
  ["9px", "12px"],
  ["16px", "7px"],
].map(([width, height], index) => ({
  id: `aurora-token-${index}`,
  width,
  height,
  index,
}));

function searchParams() {
  return new URLSearchParams(window.location.search);
}

function readVariant(): ThinkingPrototypeVariant {
  const requested = searchParams().get("thinking") ?? DEFAULT_VARIANT;
  return VARIANT_IDS.has(requested) ? (requested as ThinkingPrototypeVariant) : DEFAULT_VARIANT;
}

export function thinkingPrototypeArmed() {
  if (!import.meta.env.DEV) return false;
  const params = searchParams();
  return params.has("thinking") || params.has("thinkingPreview");
}

export function thinkingPreviewPinned() {
  return import.meta.env.DEV && searchParams().has("thinkingPreview");
}

export function useThinkingPrototypeVariant() {
  const [variant, setVariant] = useState<ThinkingPrototypeVariant>(readVariant);
  const selectVariant = useCallback((next: string) => {
    if (!VARIANT_IDS.has(next)) return;
    setVariant(next as ThinkingPrototypeVariant);
    const url = new URL(window.location.href);
    url.searchParams.set("thinking", next);
    window.history.replaceState(null, "", url.toString());
  }, []);
  return [variant, selectVariant] as const;
}

export function ThinkingPrototypeSwitcher({
  current,
  onChange,
}: {
  current: string;
  onChange: (variant: string) => void;
}) {
  return (
    <PrototypeVariantSwitcher
      label="Thinking state"
      variants={THINKING_PROTOTYPE_VARIANTS}
      current={current}
      onChange={onChange}
    />
  );
}

function ScreenReaderStatus() {
  return <span className="sr-only">Thinking...</span>;
}

function ThinkingLabel() {
  return (
    <span className="thinking-prototype-label" aria-hidden="true">
      Thinking
      <span className="thinking-prototype-ellipsis">
        <i />
        <i />
        <i />
      </span>
    </span>
  );
}

function LoomThinking() {
  return (
    <div
      className="thinking-prototype thinking-loom"
      data-testid="thinking-prototype"
      data-variant="loom"
      role="status"
    >
      <ScreenReaderStatus />
      <div className="thinking-loom-copy">
        <ThinkingLabel />
      </div>
      <div className="thinking-loom-wave" aria-hidden="true">
        {LOOM_BARS.map((bar) => (
          <i key={bar.id} style={{ "--i": bar.index } as CSSProperties} />
        ))}
      </div>
      <span className="thinking-loom-scanline" aria-hidden="true" />
    </div>
  );
}

function AuroraThinking() {
  return (
    <div
      className="thinking-prototype thinking-aurora"
      data-testid="thinking-prototype"
      data-variant="aurora"
      role="status"
    >
      <ScreenReaderStatus />
      <div className="thinking-aurora-frame" aria-hidden="true">
        <div className="thinking-aurora-inner">
          <span className="thinking-aurora-beam" />
          <div className="thinking-aurora-heading">
            <span className="thinking-aurora-seed" />
            <ThinkingLabel />
          </div>
          <div className="thinking-aurora-compose-row">
            <div className="thinking-aurora-token-stream">
              {AURORA_TOKENS.map((token) => (
                <i
                  key={token.id}
                  style={
                    {
                      "--token-width": token.width,
                      "--token-height": token.height,
                      "--i": token.index,
                    } as CSSProperties
                  }
                />
              ))}
            </div>
            <span className="thinking-aurora-caret" />
          </div>
        </div>
      </div>
    </div>
  );
}

function OrbitThinking() {
  return (
    <div
      className="thinking-prototype thinking-orbit"
      data-testid="thinking-prototype"
      data-variant="orbit"
      role="status"
    >
      <ScreenReaderStatus />
      <div className="thinking-orbit-system" aria-hidden="true">
        <span className="thinking-orbit-core" />
        <span className="thinking-orbit-ring thinking-orbit-ring-one" />
        <span className="thinking-orbit-ring thinking-orbit-ring-two" />
        <span className="thinking-orbit-ring thinking-orbit-ring-three" />
      </div>
      <div className="thinking-orbit-readout">
        <ThinkingLabel />
        <svg
          className="thinking-orbit-sparkline"
          viewBox="0 0 560 36"
          preserveAspectRatio="none"
          aria-hidden="true"
          focusable="false"
        >
          <title>Decorative thinking waveform</title>
          <path
            className="thinking-orbit-path-base"
            pathLength={1}
            vectorEffect="non-scaling-stroke"
            d="M2 22 C 24 4, 42 34, 66 18 S 106 6, 132 23 S 172 34, 202 16 S 246 5, 278 20 S 324 33, 354 15 S 402 6, 432 20 S 492 30, 558 14"
          />
          <path
            className="thinking-orbit-path-pulse"
            pathLength={1}
            vectorEffect="non-scaling-stroke"
            d="M2 22 C 24 4, 42 34, 66 18 S 106 6, 132 23 S 172 34, 202 16 S 246 5, 278 20 S 324 33, 354 15 S 402 6, 432 20 S 492 30, 558 14"
          />
          <circle className="thinking-orbit-node thinking-orbit-node-a" cx="66" cy="18" r="2" />
          <circle className="thinking-orbit-node thinking-orbit-node-b" cx="202" cy="16" r="2" />
          <circle className="thinking-orbit-node thinking-orbit-node-c" cx="354" cy="15" r="2" />
          <circle className="thinking-orbit-node thinking-orbit-node-d" cx="492" cy="26" r="2" />
        </svg>
      </div>
    </div>
  );
}

export function ThinkingIndicatorPrototype({ variant }: { variant: ThinkingPrototypeVariant }) {
  if (variant === "aurora") return <AuroraThinking />;
  if (variant === "orbit") return <OrbitThinking />;
  return <LoomThinking />;
}
