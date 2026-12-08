import { describe, expect, it } from "vitest";
import { BROWSER_PRESETS, presetErrors, presetRequest } from "./browserPresets";
import { splitCommandLine } from "./mcpSources";

describe("browserPresets", () => {
  it("ships the two maintained bridges, no Gospel-hosted relay", () => {
    expect(BROWSER_PRESETS.map((preset) => preset.id)).toEqual([
      "playwright-extension",
      "chrome-devtools-autoconnect",
    ]);
  });

  it("every preset passes draft validation", () => {
    for (const preset of BROWSER_PRESETS) {
      expect(presetErrors(preset)).toEqual([]);
    }
  });

  it("playwright preset pins the extension mode and declares the token secret", () => {
    const preset = BROWSER_PRESETS.find((item) => item.id === "playwright-extension")!;
    const request = presetRequest(preset);
    expect(request.transport).toBe("stdio");
    expect(request.command).toBe("npx");
    expect(request.args).toContain("--extension");
    expect(request.secretEnv).toEqual([{ key: "PLAYWRIGHT_MCP_EXTENSION_TOKEN", value: "" }]);
    // Token is optional (browser approval is the fallback), so the request
    // must stay valid with an empty secret value.
    expect(presetErrors(preset)).toEqual([]);
  });

  it("chrome-devtools preset auto-connects with telemetry opted out", () => {
    const preset = BROWSER_PRESETS.find(
      (item) => item.id === "chrome-devtools-autoconnect"
    )!;
    const request = presetRequest(preset);
    const argv = splitCommandLine(
      [request.command, ...(request.args ?? [])].join(" ")
    );
    expect(argv).toContain("--autoConnect");
    expect(argv).toContain("--no-usage-statistics");
    expect(argv).toContain("--no-performance-crux");
  });
});
