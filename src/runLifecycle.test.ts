import { describe, expect, it } from "vitest";
import { RunLifecycle } from "./runLifecycle";

describe("RunLifecycle", () => {
  it("tracks active runs by session in insertion order", () => {
    const lifecycle = new RunLifecycle();
    lifecycle.start("run-a", "session-a");
    lifecycle.start("run-b", "session-b");
    lifecycle.start("run-c", null);

    expect(lifecycle.isActive("run-a")).toBe(true);
    expect(lifecycle.isActive("missing")).toBe(false);
    expect(lifecycle.sessionOf("run-a")).toBe("session-a");
    expect(lifecycle.sessionOf("run-c")).toBeNull();
    expect(lifecycle.sessionOf("missing")).toBeUndefined();
    expect(lifecycle.activeRuns()).toEqual(["run-a", "run-b", "run-c"]);
  });

  it("selects the latest active run for a session", () => {
    const lifecycle = new RunLifecycle();
    lifecycle.start("older", "session-a");
    lifecycle.start("other", "session-b");
    lifecycle.start("newer", "session-a");

    expect(lifecycle.latestRunForSession("session-a")).toBe("newer");
    lifecycle.terminate("newer");
    expect(lifecycle.latestRunForSession("session-a")).toBe("older");
    expect(lifecycle.latestRunForSession("missing")).toBeNull();
  });

  it("makes terminal transitions exactly-once and absorbing", () => {
    const lifecycle = new RunLifecycle();
    lifecycle.start("run", "session");

    expect(lifecycle.terminate("run")).toBe(true);
    expect(lifecycle.isActive("run")).toBe(false);
    expect(lifecycle.terminate("run")).toBe(false);
    expect(lifecycle.terminate("unknown")).toBe(false);

    lifecycle.start("run", "session");
    expect(lifecycle.isActive("run")).toBe(false);
  });

  it("terminates every active run for a session once", () => {
    const lifecycle = new RunLifecycle();
    lifecycle.start("a1", "session-a");
    lifecycle.start("b1", "session-b");
    lifecycle.start("a2", "session-a");

    expect(lifecycle.terminateSession("session-a")).toEqual(["a1", "a2"]);
    expect(lifecycle.activeRuns()).toEqual(["b1"]);
    expect(lifecycle.terminateSession("session-a")).toEqual([]);
  });

  it("routes completed runs and forgets them after verification", () => {
    const lifecycle = new RunLifecycle();
    lifecycle.complete("run", "session", "message");

    expect(lifecycle.completedTarget("run")).toEqual({
      sessionId: "session",
      messageId: "message",
    });
    lifecycle.forgetCompleted("run");
    expect(lifecycle.completedTarget("run")).toBeUndefined();
  });

  it("caps remembered completed runs at fifty by default", () => {
    const lifecycle = new RunLifecycle();
    for (let index = 0; index < 51; index += 1) {
      lifecycle.complete(`run-${index}`, "session", `message-${index}`);
    }

    expect(lifecycle.completedTarget("run-0")).toBeUndefined();
    expect(lifecycle.completedTarget("run-1")).toBeDefined();
    expect(lifecycle.completedTarget("run-50")).toBeDefined();
  });
});
