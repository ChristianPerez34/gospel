import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";

export interface ToastData {
  id: string;
  type: "error" | "success" | "info";
  message: string;
  action?: {
    label: string;
    onClick: () => void;
  };
  secondaryAction?: {
    label: string;
    onClick: () => void;
  };
  autoDismissMs?: number;
}

interface ToastProps {
  toast: ToastData;
  onDismiss: (id: string) => void;
}

const TYPE_STYLES = {
  error: "border-status-error",
  success: "border-status-success",
  info: "border-accent-structure",
};

const ICON_STYLES = {
  error: "text-status-error",
  success: "text-status-success",
  info: "text-accent-structure",
};

function getPrefersReducedMotion(): boolean {
  if (typeof window === "undefined" || !window.matchMedia) {
    return false;
  }
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

export function Toast({ toast, onDismiss }: ToastProps) {
  const [isDismissing, setIsDismissing] = useState(false);
  const isDismissingRef = useRef(false);
  const dismissedRef = useRef(false);
  const safetyTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  const hasAction = Boolean(toast.action);
  const hasSecondaryAction = Boolean(toast.secondaryAction);
  const shouldAutoDismiss = Boolean(
    toast.autoDismissMs && toast.autoDismissMs > 0 && !hasAction && !hasSecondaryAction
  );

  const [isPaused, setIsPaused] = useState(
    () => typeof document !== "undefined" && document.hidden
  );
  const hoveredRef = useRef(false);
  const focusedRef = useRef(false);
  const remainingMsRef = useRef(toast.autoDismissMs ?? 0);
  const timerStartRef = useRef<number | null>(null);

  const finishDismiss = useCallback(() => {
    if (dismissedRef.current) return;
    dismissedRef.current = true;
    if (safetyTimerRef.current) {
      clearTimeout(safetyTimerRef.current);
      safetyTimerRef.current = undefined;
    }
    onDismiss(toast.id);
  }, [toast.id, onDismiss]);

  const triggerDismiss = useCallback(() => {
    if (isDismissingRef.current || dismissedRef.current) return;
    isDismissingRef.current = true;

    if (getPrefersReducedMotion()) {
      finishDismiss();
      return;
    }

    setIsDismissing(true);
    safetyTimerRef.current = setTimeout(() => {
      finishDismiss();
    }, 200);
  }, [finishDismiss]);

  const syncPauseState = useCallback(() => {
    const hidden = typeof document !== "undefined" && document.hidden;
    setIsPaused(hoveredRef.current || focusedRef.current || hidden);
  }, []);

  useEffect(() => {
    remainingMsRef.current = toast.autoDismissMs ?? 0;
  }, [toast.autoDismissMs]);

  useEffect(() => {
    if (!shouldAutoDismiss || typeof document === "undefined") return;
    document.addEventListener("visibilitychange", syncPauseState);
    return () => document.removeEventListener("visibilitychange", syncPauseState);
  }, [shouldAutoDismiss, syncPauseState]);

  useEffect(() => {
    if (!shouldAutoDismiss || isPaused || isDismissingRef.current) return;
    const remaining = Math.max(0, remainingMsRef.current);
    timerStartRef.current = Date.now();
    const timer = setTimeout(() => {
      remainingMsRef.current = 0;
      triggerDismiss();
    }, remaining);
    return () => {
      clearTimeout(timer);
      if (timerStartRef.current !== null) {
        const elapsed = Date.now() - timerStartRef.current;
        remainingMsRef.current = Math.max(0, remainingMsRef.current - elapsed);
        timerStartRef.current = null;
      }
    };
  }, [shouldAutoDismiss, isPaused, triggerDismiss]);

  useEffect(() => {
    return () => {
      if (safetyTimerRef.current) {
        clearTimeout(safetyTimerRef.current);
      }
    };
  }, []);

  const handleTransitionEnd = (e: React.TransitionEvent<HTMLDivElement>) => {
    if (e.target === e.currentTarget && isDismissingRef.current) {
      finishDismiss();
    }
  };

  return (
    <div className="toast-stack-item" data-dismissing={isDismissing ? "true" : undefined}>
      <div className="toast-stack-item-clip">
        <div
          className={`toast-notification relative flex items-center gap-2.5 py-2.5 px-3.5 bg-surface-elevated border rounded-md shadow-[var(--shadow-floating)] pointer-events-auto max-w-[min(380px,calc(100vw-2rem))] ${TYPE_STYLES[toast.type]}`}
          role="alert"
          onTransitionEnd={handleTransitionEnd}
          onMouseEnter={() => {
            hoveredRef.current = true;
            syncPauseState();
          }}
          onMouseLeave={() => {
            hoveredRef.current = false;
            syncPauseState();
          }}
          onFocus={() => {
            focusedRef.current = true;
            syncPauseState();
          }}
          onBlur={(e) => {
            if (!e.currentTarget.contains(e.relatedTarget)) {
              focusedRef.current = false;
              syncPauseState();
            }
          }}
        >
          <div className={`shrink-0 flex items-center ${ICON_STYLES[toast.type]}`}>
            {toast.type === "error" && (
              <svg
                width="14"
                height="14"
                viewBox="0 0 14 14"
                fill="currentColor"
                aria-hidden="true"
              >
                <circle cx="7" cy="7" r="6" fill="none" stroke="currentColor" strokeWidth="1.2" />
                <line
                  x1="7"
                  y1="4"
                  x2="7"
                  y2="7.5"
                  stroke="currentColor"
                  strokeWidth="1.2"
                  strokeLinecap="round"
                />
                <circle cx="7" cy="10" r="0.6" />
              </svg>
            )}
            {toast.type === "success" && (
              <svg
                width="14"
                height="14"
                viewBox="0 0 14 14"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.5"
                strokeLinecap="round"
                aria-hidden="true"
              >
                <path d="M3 7L6 10L11 4" />
              </svg>
            )}
            {toast.type === "info" && (
              <svg
                width="14"
                height="14"
                viewBox="0 0 14 14"
                fill="currentColor"
                aria-hidden="true"
              >
                <circle cx="7" cy="7" r="6" fill="none" stroke="currentColor" strokeWidth="1.2" />
                <circle cx="7" cy="4.5" r="0.6" />
                <line
                  x1="7"
                  y1="6.5"
                  x2="7"
                  y2="10"
                  stroke="currentColor"
                  strokeWidth="1.2"
                  strokeLinecap="round"
                />
              </svg>
            )}
          </div>
          <span className="min-w-0 flex-1 text-[13px] text-text-secondary leading-snug [overflow-wrap:anywhere]">
            {toast.message}
          </span>
          <div className="flex gap-1.5 shrink-0">
            {toast.action && (
              <Button
                variant="secondary"
                size="xs"
                onClick={(e) => {
                  e.stopPropagation();
                  toast.action!.onClick();
                  triggerDismiss();
                }}
              >
                {toast.action.label}
              </Button>
            )}
            {toast.secondaryAction && (
              <Button
                variant="outline"
                size="xs"
                onClick={(e) => {
                  e.stopPropagation();
                  toast.secondaryAction!.onClick();
                  triggerDismiss();
                }}
              >
                {toast.secondaryAction.label}
              </Button>
            )}
            <Button
              variant="ghost"
              size="icon-xs"
              onClick={triggerDismiss}
              aria-label="Dismiss notification"
            >
              <span aria-hidden="true">×</span>
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}

interface ToastContainerProps {
  toasts: ToastData[];
  onDismiss: (id: string) => void;
}

export function ToastContainer({ toasts, onDismiss }: ToastContainerProps) {
  if (toasts.length === 0) return null;

  return (
    <div className="fixed bottom-[calc(5rem+env(safe-area-inset-bottom,0px))] right-[max(1rem,env(safe-area-inset-right,0px))] z-[--z-toast] flex flex-col pointer-events-none">
      {toasts.map((toast) => (
        <Toast key={toast.id} toast={toast} onDismiss={onDismiss} />
      ))}
    </div>
  );
}

let toastIdCounter = 0;
const SESSION_ID = Math.random().toString(36).slice(2, 9);

export function useToasts() {
  const [toasts, setToasts] = useState<ToastData[]>([]);

  const addToast = useCallback((data: Omit<ToastData, "id">) => {
    const id = `toast-${SESSION_ID}-${++toastIdCounter}`;
    setToasts((prev) => [...prev, { ...data, id }]);
  }, []);

  const dismissToast = useCallback((id: string) => {
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const showError = useCallback(
    (
      message: string,
      actions?:
        | ToastData["action"]
        | { primary: ToastData["action"]; secondary: ToastData["action"] }
    ) => {
      const toastData: Omit<ToastData, "id"> = {
        type: "error",
        message,
        autoDismissMs: 5000,
      };
      if (actions && "primary" in actions) {
        toastData.action = actions.primary;
        toastData.secondaryAction = actions.secondary;
      } else if (actions) {
        toastData.action = actions;
      }
      addToast(toastData);
    },
    [addToast]
  );

  const showSuccess = useCallback(
    (message: string) => {
      addToast({ type: "success", message, autoDismissMs: 3000 });
    },
    [addToast]
  );

  const showInfo = useCallback(
    (message: string) => {
      addToast({ type: "info", message, autoDismissMs: 4000 });
    },
    [addToast]
  );

  return { toasts, dismissToast, addToast, showError, showSuccess, showInfo };
}
