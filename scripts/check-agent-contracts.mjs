#!/usr/bin/env node
// Enforces AGENTS.md (b)-claims A1+A2: Bun as package manager and the
// `bun run test` (vitest) harness. Evidence: audit/agent-text-audit-20261207
// (ablation: full AGENTS.md wording beats trimmed variant by +10 median).
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";

const root = process.argv[2] ?? process.cwd();
const failures = [];
const ok = (cond, msg) => {
  if (!cond) failures.push(msg);
};

ok(existsSync(path.join(root, "bun.lock")), "bun.lock must exist (AGENTS.md A1)");
for (const f of ["package-lock.json", "yarn.lock", "pnpm-lock.yaml"]) {
  ok(!existsSync(path.join(root, f)), `${f} must not exist (AGENTS.md A1)`);
}

let pkg = {};
try {
  pkg = JSON.parse(readFileSync(path.join(root, "package.json"), "utf8"));
} catch {
  failures.push("package.json must parse");
}
ok(
  pkg?.scripts?.test === "vitest run",
  'package.json scripts.test must be "vitest run" (AGENTS.md A2)'
);
ok(existsSync(path.join(root, "src/test/setup.ts")), "src/test/setup.ts must exist (AGENTS.md A2)");

if (failures.length) {
  console.error(`FAIL\n- ${failures.join("\n- ")}`);
  process.exit(1);
}
console.log("PASS agent-contracts (A1+A2)");
