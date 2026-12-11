import { useState } from "react";
import App from "../App";
import { AutonomyPolicyProvider } from "../hooks/useAutonomyPolicy";
import { WorkspacesProvider } from "../hooks/useWorkspaces";
import {
  BREAK_UI_MODES,
  type BreakUiMode,
  installBreakUiMockIPC,
  readBreakUiModeFromUrl,
} from "./breakUiFixtures";

/**
 * Dev-only harness that mounts the app against selectable boundary fixtures
 * (`Demo`, `Worst case`, `Empty`, `One`, `1,000 rows`) and syncs `?data=` in
 * the URL so reloads preserve the selected dataset.
 */
export function BreakUiDevRoot() {
  const [mode, setMode] = useState<BreakUiMode>(() => {
    const initial = readBreakUiModeFromUrl();
    installBreakUiMockIPC(initial);
    return initial;
  });
  // PROTOTYPE: keep the throwaway thinking-variant switcher from colliding
  // with this harness switcher while evaluating ?thinkingPreview=1.
  const thinkingPrototypeArmed =
    new URLSearchParams(window.location.search).has("thinking") ||
    new URLSearchParams(window.location.search).has("thinkingPreview");

  const selectMode = (next: BreakUiMode) => {
    if (next === mode) return;
    const url = new URL(window.location.href);
    url.searchParams.set("data", next);
    window.history.replaceState(null, "", url.toString());
    installBreakUiMockIPC(next);
    setMode(next);
  };

  return (
    <>
      <AutonomyPolicyProvider key={`policy-${mode}`}>
        <WorkspacesProvider key={`ws-${mode}`}>
          <App key={mode} />
        </WorkspacesProvider>
      </AutonomyPolicyProvider>
      <nav
        aria-label="Break UI dataset switcher"
        style={{
          position: "fixed",
          bottom: 10,
          left: "50%",
          transform: "translateX(-50%)",
          zIndex: 9999,
          display: thinkingPrototypeArmed ? "none" : "inline-flex",
          alignItems: "center",
          gap: 2,
          padding: 3,
          borderRadius: 9999,
          background: "#e5e7eb",
          boxShadow: "0 4px 14px rgba(0, 0, 0, 0.28)",
          fontFamily: "system-ui, -apple-system, sans-serif",
          fontSize: 11,
          lineHeight: 1,
          maxWidth: "calc(100vw - 16px)",
          overflowX: "auto",
        }}
      >
        {BREAK_UI_MODES.map((item) => {
          const active = item.id === mode;
          return (
            <button
              key={item.id}
              type="button"
              aria-pressed={active}
              onClick={() => selectMode(item.id)}
              style={{
                border: 0,
                borderRadius: 9999,
                padding: "5px 10px",
                whiteSpace: "nowrap",
                cursor: "pointer",
                fontFamily: "inherit",
                fontSize: "inherit",
                fontWeight: active ? 600 : 500,
                background: active ? "#ffffff" : "transparent",
                color: active ? "#111827" : "#4b5563",
                boxShadow: active ? "0 1px 2px rgba(0, 0, 0, 0.14)" : "none",
              }}
            >
              {item.label}
            </button>
          );
        })}
      </nav>
    </>
  );
}
