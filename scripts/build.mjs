import { mkdtempSync, renameSync, rmSync } from "node:fs";

function run(...args) {
  return Bun.spawn([process.execPath, "run", ...args], { stdout: "inherit", stderr: "inherit" })
    .exited;
}

const check = run("typecheck");
const args = process.argv.slice(2);
if (args.length) {
  // Let Vite handle custom destinations and watch mode as before.
  process.exitCode = (await check) || (await run("vite", "build", ...args));
} else {
  // Keep the last good dist intact until both commands succeed.
  const stage = mkdtempSync(".dist-");
  const output = `${stage}/dist`;
  try {
    const [types, bundle] = await Promise.all([check, run("vite", "build", "--outDir", output)]);
    process.exitCode = types || bundle;
    if (!process.exitCode) {
      rmSync("dist", { recursive: true, force: true });
      renameSync(output, "dist");
    }
  } finally {
    rmSync(stage, { recursive: true, force: true });
  }
}
