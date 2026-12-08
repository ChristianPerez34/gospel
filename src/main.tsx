import { isTauri } from "@tauri-apps/api/core";
import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { AutonomyPolicyProvider } from "./hooks/useAutonomyPolicy";
import { WorkspacesProvider } from "./hooks/useWorkspaces";
import { installClipboardPolyfill } from "./lib/clipboard";

// Streamdown's code-block copy button calls navigator.clipboard.writeText
// directly with no fallback, which fails in the Tauri WebView. Patch it
// once at startup so code blocks (and every other caller) copy reliably.
installClipboardPolyfill();

async function renderApp() {
  const rootElement = document.getElementById("root") as HTMLElement;
  const hasDevDatasetParam =
    typeof window !== "undefined" && new URLSearchParams(window.location.search).has("data");

  if (import.meta.env.DEV && (!isTauri() || hasDevDatasetParam)) {
    const { BreakUiDevRoot } = await import("./dev/BreakUiDevRoot");
    ReactDOM.createRoot(rootElement).render(
      <React.StrictMode>
        <BreakUiDevRoot />
      </React.StrictMode>
    );
    return;
  }

  ReactDOM.createRoot(rootElement).render(
    <React.StrictMode>
      <AutonomyPolicyProvider>
        <WorkspacesProvider>
          <App />
        </WorkspacesProvider>
      </AutonomyPolicyProvider>
    </React.StrictMode>
  );
}

void renderApp();
