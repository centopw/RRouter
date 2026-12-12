export type SystemLogEntry = {
  id: number;
  ts: number;
  level: string;
  target: string;
  message: string;
};

export type SystemLogSnapshot = {
  enabled: boolean;
  entries: SystemLogEntry[];
  capacity: number;
};

export type LogCursorState = {
  lastId: number;
  stagedLastId: number;
  staged: Map<number, SystemLogEntry>;
};

export type PollDecision = {
  schedule: boolean;
  immediate: "live" | "paused" | null;
  nextWasHidden: boolean;
};

export function createCursorState(lastId = 0): LogCursorState {
  return {
    lastId,
    stagedLastId: lastId,
    staged: new Map<number, SystemLogEntry>(),
  };
}

export function beginPause(state: LogCursorState): void {
  state.staged.clear();
  state.stagedLastId = state.lastId;
}

export function stageSnapshot(
  state: LogCursorState,
  entries: readonly SystemLogEntry[],
): number {
  let maxId = state.stagedLastId;
  for (const entry of entries) {
    state.staged.set(entry.id, entry);
    if (entry.id > maxId) maxId = entry.id;
  }
  state.stagedLastId = maxId;
  return state.staged.size;
}

export function pausedPollQuery(state: LogCursorState, capacity: number): string {
  return `after=${state.stagedLastId}&limit=${capacity}`;
}

export function syncCursor(state: LogCursorState, lastId: number): void {
  state.lastId = lastId;
  state.stagedLastId = lastId;
}

export function resetCursors(state: LogCursorState): void {
  state.staged.clear();
  state.lastId = 0;
  state.stagedLastId = 0;
}

export function drainStaged(state: LogCursorState): SystemLogEntry[] {
  const buffered = [...state.staged.values()].sort((a, b) => a.id - b.id);
  state.staged.clear();
  state.stagedLastId = state.lastId;
  return buffered;
}

export async function runPausedPoll(params: {
  inFlight: { current: boolean };
  cursor: LogCursorState;
  capacity: number;
  isPaused: () => boolean;
  fetchSnapshot: (query: string) => Promise<SystemLogSnapshot>;
  onDisabled: (snapshot: SystemLogSnapshot) => void;
  onStaged: (pendingCount: number) => void;
}): Promise<boolean> {
  if (params.inFlight.current) return false;
  params.inFlight.current = true;
  try {
    const snapshot = await params.fetchSnapshot(
      pausedPollQuery(params.cursor, params.capacity),
    );
    if (!snapshot.enabled) {
      params.onDisabled(snapshot);
      return true;
    }
    if (!params.isPaused()) return false;
    const pendingCount = stageSnapshot(params.cursor, snapshot.entries);
    params.onStaged(pendingCount);
    return true;
  } finally {
    params.inFlight.current = false;
  }
}

export function pollAction(input: {
  enabled: boolean | null;
  paused: boolean;
  pageVisible: boolean;
  wasHidden: boolean;
}): PollDecision {
  if (!input.pageVisible) {
    return { schedule: false, immediate: null, nextWasHidden: true };
  }
  if (!input.enabled) {
    return { schedule: false, immediate: null, nextWasHidden: false };
  }
  return {
    schedule: true,
    immediate: input.wasHidden ? (input.paused ? "paused" : "live") : null,
    nextWasHidden: false,
  };
}
