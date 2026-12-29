import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const wdioBin = join(rootDir, "node_modules", "@wdio", "cli", "bin", "wdio.js");

if (!existsSync(wdioBin)) {
  console.error("WebdriverIO CLI not found. Run `bun install` first.");
  process.exit(1);
}

async function freePort() {
  return new Promise((resolvePort, rejectPort) => {
    const server = createServer();
    server.once("error", rejectPort);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      if (!address || typeof address === "string") {
        server.close(() => rejectPort(new Error("Failed to allocate port")));
        return;
      }
      server.close(() => resolvePort(address.port));
    });
  });
}

// Always allocate fresh temp dirs; never accept an external data dir so tests
// cannot touch a developer's real Gospel databases or credentials. A fresh
// port per run lets parallel worktrees run E2E without cross-connecting.
const tempRoot = mkdtempSync(join(tmpdir(), "gospel-e2e-"));
const dataDir = join(tempRoot, "data");
const configDir = join(tempRoot, "config");
const workspaceDir = join(tempRoot, "workspace");
for (const dir of [dataDir, configDir, workspaceDir]) {
  mkdirSync(dir, { recursive: true });
}

let activeChild = null;
let signalExitCode = null;

function run(cmd, args, env) {
  return new Promise((resolveRun, rejectRun) => {
    const child = spawn(cmd, args, { cwd: rootDir, env, stdio: "inherit" });
    activeChild = child;
    child.on("error", rejectRun);
    child.on("exit", (code, signal) => {
      activeChild = null;
      resolveRun(signal ? 1 : (code ?? 1));
    });
  });
}

for (const [signal, code] of [
  ["SIGINT", 130],
  ["SIGTERM", 143],
]) {
  process.on(signal, () => {
    signalExitCode ??= code;
    if (activeChild) activeChild.kill(signal);
  });
}

const cleanEnv = { ...process.env, VITE_E2E: "0" };
let exitCode = 1;

try {
  console.log(
    "[e2e] Building E2E debug binary (first cold Rust build can take several minutes)..."
  );
  exitCode = await run(
    "bun",
    [
      "run",
      "tauri",
      "build",
      "--debug",
      "--no-bundle",
      "--features=e2e",
      "--config",
      "src-tauri/tauri.e2e.conf.json",
    ],
    { ...cleanEnv, VITE_E2E: "1" }
  );

  if (exitCode === 0 && !signalExitCode) {
    const port = await freePort();
    console.log(
      `[e2e] Running WebdriverIO smoke suite on 127.0.0.1:${port} (isolated temp profile)...`
    );
    exitCode = await run(process.execPath, [wdioBin, "run", "wdio.conf.ts"], {
      ...cleanEnv,
      GOSPEL_DATA_DIR: dataDir,
      XDG_CONFIG_HOME: configDir,
      GOSPEL_E2E_WORKSPACE_DIR: workspaceDir,
      TAURI_WEBDRIVER_PORT: String(port),
    });
  }
} finally {
  if (!signalExitCode) {
    // Leave a normal (non-WDIO) frontend in dist/ for subsequent local runs.
    await run("bun", ["run", "build"], cleanEnv).catch(() => {});
  }
  rmSync(tempRoot, { recursive: true, force: true });
}

process.exit(signalExitCode ?? exitCode);
