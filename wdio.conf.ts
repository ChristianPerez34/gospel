import { resolve } from "node:path";

const binaryPath = resolve("src-tauri/target/debug/gospel");
const workspaceDir = process.env.GOSPEL_E2E_WORKSPACE_DIR;
const appArgs = workspaceDir ? ["--dir", workspaceDir] : [];

export const config = {
  runner: "local",
  specs: ["./e2e/**/*.spec.ts"],
  maxInstances: 1,
  capabilities: [
    {
      browserName: "tauri",
      "tauri:options": {
        application: binaryPath,
        args: appArgs,
      },
    },
  ],
  services: [
    [
      "@wdio/tauri-service",
      {
        appBinaryPath: binaryPath,
        appArgs,
        driverProvider: "embedded",
        embeddedPort: Number(process.env.TAURI_WEBDRIVER_PORT ?? 4445),
        autoDownloadEdgeDriver: false,
        startTimeout: 90000,
        statusPollTimeout: 5000,
      },
    ],
  ],
  logLevel: "warn",
  bail: 0,
  waitforTimeout: 15000,
  connectionRetryTimeout: 120000,
  connectionRetryCount: 1,
  framework: "mocha",
  reporters: ["spec"],
  mochaOpts: {
    ui: "bdd",
    timeout: 90000,
  },
};
