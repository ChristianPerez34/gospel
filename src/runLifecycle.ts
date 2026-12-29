export interface CompletedRunTarget {
  sessionId: string | null;
  messageId: string;
}

/** Control-plane ownership for in-flight streaming runs. A run leaves the
 * active map exactly once; later terminal transitions report false. */
export class RunLifecycle {
  private readonly active = new Map<string, string | null>();
  private readonly terminal = new Set<string>();
  private readonly completed = new Map<string, CompletedRunTarget>();

  constructor(private readonly maxCompletedRuns = 50) {}

  start(runId: string, sessionId: string | null): void {
    // Run ids are UUIDs; retaining the terminal tombstone makes the state
    // genuinely absorbing instead of letting a duplicate id resurrect a run.
    if (this.terminal.has(runId)) return;
    this.active.set(runId, sessionId);
  }

  isActive(runId: string): boolean {
    return this.active.has(runId);
  }

  sessionOf(runId: string): string | null | undefined {
    return this.active.get(runId);
  }

  activeRuns(): string[] {
    return [...this.active.keys()];
  }

  latestRunForSession(sessionId: string | null): string | null {
    let latest: string | null = null;
    for (const [runId, mapped] of this.active) {
      if (mapped === sessionId) latest = runId;
    }
    return latest;
  }

  terminate(runId: string): boolean {
    if (!this.active.delete(runId)) return false;
    this.terminal.add(runId);
    return true;
  }

  terminateSession(sessionId: string | null): string[] {
    const terminated: string[] = [];
    for (const [runId, mapped] of this.active) {
      if (mapped !== sessionId) continue;
      this.active.delete(runId);
      this.terminal.add(runId);
      terminated.push(runId);
    }
    return terminated;
  }

  complete(runId: string, sessionId: string | null, messageId: string): void {
    this.completed.set(runId, { sessionId, messageId });
    if (this.completed.size > this.maxCompletedRuns) {
      const oldest = this.completed.keys().next().value;
      if (oldest !== undefined) this.completed.delete(oldest);
    }
  }

  completedTarget(runId: string): CompletedRunTarget | undefined {
    return this.completed.get(runId);
  }

  forgetCompleted(runId: string): void {
    this.completed.delete(runId);
  }
}
