import { realpathSync } from "node:fs";

/* global browser, describe, it */
describe("Gospel real-app smoke loop", () => {
  it("boots the real window and serves commands over real Tauri IPC", async () => {
    const settingsButton = await browser.$('button[aria-label="Settings"]');
    await settingsButton.waitForDisplayed({ timeout: 30000 });

    const expectedWorkspace = realpathSync(process.env.GOSPEL_E2E_WORKSPACE_DIR ?? "");
    const workspaces = await browser.tauri.execute(({ core }) => core.invoke("list_workspaces"));
    if (!Array.isArray(workspaces)) {
      throw new Error(`Expected array from list_workspaces, got ${JSON.stringify(workspaces)}`);
    }
    const ours = workspaces.find((ws) => ws?.path === expectedWorkspace);
    if (!ours) {
      throw new Error(
        `Connected app does not have our isolated workspace ${expectedWorkspace}: ${JSON.stringify(workspaces)}`
      );
    }
  });

  it("opens and closes Settings from a real DOM click", async () => {
    const settingsButton = await browser.$('button[aria-label="Settings"]');
    await settingsButton.waitForClickable({ timeout: 15000 });
    await settingsButton.click();

    const dialog = await browser.$('[role="dialog"][aria-labelledby="studio-harness-title"]');
    await dialog.waitForDisplayed({ timeout: 10000 });

    const closeButton = await browser.$('button[title="Close Settings (Esc)"]');
    await closeButton.waitForClickable({ timeout: 5000 });
    await closeButton.click();

    await dialog.waitForDisplayed({ reverse: true, timeout: 10000 });
  });

  it("persists command mutations in real SQLite across a webview reload", async () => {
    const initial = await browser.tauri.execute(({ core }) => core.invoke("get_model_preferences"));
    const marker = JSON.stringify({
      provider: "openai",
      model: "gpt-4o",
      e2eMarker: "persisted-across-reload",
    });

    try {
      await browser.tauri.execute(
        ({ core }, value) => core.invoke("set_model_preferences", { value }),
        marker
      );

      const beforeReload = await browser.tauri.execute(({ core }) =>
        core.invoke("get_model_preferences")
      );
      if (beforeReload !== marker) {
        throw new Error(`set_model_preferences did not round-trip: ${beforeReload}`);
      }

      await browser.refresh();

      const settingsButton = await browser.$('button[aria-label="Settings"]');
      await settingsButton.waitForDisplayed({ timeout: 30000 });

      const afterReload = await browser.tauri.execute(({ core }) =>
        core.invoke("get_model_preferences")
      );
      if (afterReload !== marker) {
        throw new Error(`Expected persisted preferences after reload, got ${afterReload}`);
      }
    } finally {
      await browser.tauri.execute(
        ({ core }, value) => core.invoke("set_model_preferences", { value }),
        initial ?? ""
      );
    }
  });
});
