import { useCallback, useEffect } from "react";

export interface PrototypeVariantOption {
  id: string;
  label: string;
}

interface PrototypeVariantSwitcherProps {
  label: string;
  variants: readonly PrototypeVariantOption[];
  current: string;
  onChange: (variant: string) => void;
}

function isTextEntryTarget(target: EventTarget | null) {
  return (
    target instanceof HTMLElement &&
    target.closest("input, textarea, select, [contenteditable='true']") !== null
  );
}

/** Dev-only floating control for throwaway UI prototypes. */
export function PrototypeVariantSwitcher({
  label,
  variants,
  current,
  onChange,
}: PrototypeVariantSwitcherProps) {
  const currentIndex = Math.max(
    variants.findIndex((variant) => variant.id === current),
    0
  );
  const currentVariant = variants[currentIndex];

  const cycle = useCallback(
    (direction: 1 | -1) => {
      const nextIndex = (currentIndex + direction + variants.length) % variants.length;
      onChange(variants[nextIndex].id);
    },
    [currentIndex, onChange, variants]
  );

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (isTextEntryTarget(event.target)) return;
      if (event.key === "ArrowLeft") {
        event.preventDefault();
        cycle(-1);
      } else if (event.key === "ArrowRight") {
        event.preventDefault();
        cycle(1);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [cycle]);

  if (import.meta.env.PROD || !currentVariant) return null;

  return (
    <nav className="prototype-variant-switcher" aria-label={`${label} prototype variants`}>
      <button type="button" onClick={() => cycle(-1)} aria-label="Previous prototype variant">
        ←
      </button>
      <div className="prototype-variant-switcher-label" aria-live="polite">
        <span>{currentVariant.id}</span>
        <strong>{currentVariant.label}</strong>
      </div>
      <button type="button" onClick={() => cycle(1)} aria-label="Next prototype variant">
        →
      </button>
    </nav>
  );
}
