import { requestFromDraft, rowId, validationErrors } from "./mcpSources";
import type { ServerDraft } from "./mcpSources";
import type { CreateMcpServerRequest } from "../types";

/**
 * One-click MCP bridges to the user's real browser. Each preset fills a
 * `CreateMcpServerRequest` for the existing Settings add flow
 * (create + trust + enable) — no new backend surface.
 *
 * Neither preset is hosted by Gospel: the Playwright bridge is maintained
 * by Microsoft, the DevTools server by the Chrome team.
 */
export interface BrowserPreset {
  id: "playwright-extension" | "chrome-devtools-autoconnect";
  title: string;
  description: string;
  setupHint: string;
  draft: () => ServerDraft;
}

export const BROWSER_PRESETS: BrowserPreset[] = [
  {
    id: "playwright-extension",
    title: "Real browser via Playwright",
    description:
      "Drive your open Chrome/Edge tabs with logins intact. Needs the Playwright MCP Bridge extension.",
    setupHint:
      "Install the Playwright MCP Bridge extension, optionally paste its token below to skip per-connection approval.",
    draft: () => ({
      sourceText: "",
      transport: "stdio",
      displayName: "Playwright browser",
      nameTouched: true,
      commandLine: "npx -y @playwright/mcp@latest --extension",
      url: "",
      env: [
        { id: rowId(), key: "PLAYWRIGHT_MCP_EXTENSION_TOKEN", value: "", secret: true },
      ],
      headers: [],
      showAdvanced: true,
    }),
  },
  {
    id: "chrome-devtools-autoconnect",
    title: "Real browser via Chrome DevTools",
    description:
      "Attach to your running Chrome 144+ with logins intact. No extension; Chrome asks once per connection.",
    setupHint:
      "Enable remote debugging at chrome://inspect/#remote-debugging first. Telemetry is opted out below.",
    draft: () => ({
      sourceText: "",
      transport: "stdio",
      displayName: "Chrome DevTools browser",
      nameTouched: true,
      commandLine:
        "npx -y chrome-devtools-mcp@latest --autoConnect --no-usage-statistics --no-performance-crux",
      url: "",
      env: [],
      headers: [],
      showAdvanced: false,
    }),
  },
];

/** The exact request the Settings add flow will send for a preset. */
export function presetRequest(preset: BrowserPreset): CreateMcpServerRequest {
  return requestFromDraft(preset.draft());
}

/** Preset requests must survive the same validation as hand-typed drafts. */
export function presetErrors(preset: BrowserPreset): string[] {
  return validationErrors(preset.draft());
}
