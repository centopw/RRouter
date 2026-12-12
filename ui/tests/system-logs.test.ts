import assert from "node:assert/strict";
import { test } from "node:test";
import {
  beginPause,
  createCursorState,
  drainStaged,
  pausedPollQuery,
  pollAction,
  resetCursors,
  runPausedPoll,
  stageSnapshot,
  syncCursor,
  type SystemLogEntry,
  type SystemLogSnapshot,
} from "../src/pages/system-logs-state.ts";

function makeEntries(startId: number, count: number): SystemLogEntry[] {
  return Array.from({ length: count }, (_, index) => {
    const id = startId + index;
    return {
      id,
      ts: 1_700_000_000_000 + id * 10,
      level: "INFO",
      target: "rrouter::gateway",
      message: `event ${id}`,
    };
  });
}

test("sequential paused polls advance after and transfer each new entry once (10 ticks x 100 entries = 1000 vs 5500)", async () => {
  const ring: SystemLogEntry[] = makeEntries(1, 50);
  const cursor = createCursorState(50);
  beginPause(cursor);

  const inFlight = { current: false };
  const queries: string[] = [];
  let totalTransferred = 0;
  let lastPendingCount = 0;

  let nextId = 51;
  for (let tick = 0; tick < 10; tick += 1) {
    ring.push(...makeEntries(nextId, 100));
    nextId += 100;

    await runPausedPoll({
      inFlight,
      cursor,
      capacity: 2000,
      isPaused: () => true,
      fetchSnapshot: async (query) => {
        queries.push(query);
        const params = new URLSearchParams(query);
        const after = Number(params.get("after") ?? "0");
        const limit = Number(params.get("limit") ?? "2000");
        const entries = ring.filter((entry) => entry.id > after).slice(-limit);
        totalTransferred += entries.length;
        return { enabled: true, entries, capacity: 2000 };
      },
      onDisabled: () => {
        assert.fail("should not disable");
      },
      onStaged: (count) => {
        lastPendingCount = count;
      },
    });
  }

  assert.equal(queries.length, 10);
  assert.deepEqual(queries, [
    "after=50&limit=2000",
    "after=150&limit=2000",
    "after=250&limit=2000",
    "after=350&limit=2000",
    "after=450&limit=2000",
    "after=550&limit=2000",
    "after=650&limit=2000",
    "after=750&limit=2000",
    "after=850&limit=2000",
    "after=950&limit=2000",
  ]);
  assert.equal(totalTransferred, 1000);
  assert.equal(lastPendingCount, 1000);
  assert.equal(cursor.stagedLastId, 1050);
  assert.equal(cursor.lastId, 50);
});

test("in-flight live poll landing after pause advances stagedLastId", () => {
  const cursor = createCursorState(10);
  beginPause(cursor);

  const count = stageSnapshot(cursor, makeEntries(11, 5));
  assert.equal(count, 5);
  assert.equal(cursor.stagedLastId, 15);
  assert.equal(cursor.lastId, 10);
  assert.equal(pausedPollQuery(cursor, 2000), "after=15&limit=2000");
});

test("overlapping paused polls are skipped while one is in flight and errors release the lock", async () => {
  const cursor = createCursorState(100);
  beginPause(cursor);
  const inFlight = { current: false };
  let calls = 0;
  let release!: (snapshot: SystemLogSnapshot) => void;

  const first = runPausedPoll({
    inFlight,
    cursor,
    capacity: 2000,
    isPaused: () => true,
    fetchSnapshot: () => {
      calls += 1;
      return new Promise<SystemLogSnapshot>((resolve) => {
        release = resolve;
      });
    },
    onDisabled: () => {
      assert.fail("should not disable");
    },
    onStaged: () => {},
  });

  const skipped = await runPausedPoll({
    inFlight,
    cursor,
    capacity: 2000,
    isPaused: () => true,
    fetchSnapshot: async () => {
      calls += 1;
      return { enabled: true, entries: [], capacity: 2000 };
    },
    onDisabled: () => {},
    onStaged: () => {},
  });

  assert.equal(skipped, false);
  assert.equal(calls, 1);

  release({ enabled: true, entries: makeEntries(101, 2), capacity: 2000 });
  assert.equal(await first, true);
  assert.equal(inFlight.current, false);
  assert.equal(cursor.stagedLastId, 102);

  await assert.rejects(
    runPausedPoll({
      inFlight,
      cursor,
      capacity: 2000,
      isPaused: () => true,
      fetchSnapshot: async () => {
        throw new Error("network down");
      },
      onDisabled: () => {},
      onStaged: () => {},
    }),
    /network down/,
  );
  assert.equal(inFlight.current, false);
});

test("unpausing mid-flight ignores stale paused poll response", async () => {
  const cursor = createCursorState(10);
  beginPause(cursor);
  const inFlight = { current: false };
  let paused = true;
  let stagedCalls = 0;

  const result = await runPausedPoll({
    inFlight,
    cursor,
    capacity: 2000,
    isPaused: () => paused,
    fetchSnapshot: async () => {
      paused = false;
      return { enabled: true, entries: makeEntries(11, 3), capacity: 2000 };
    },
    onDisabled: () => {
      assert.fail("should not disable");
    },
    onStaged: () => {
      stagedCalls += 1;
    },
  });

  assert.equal(result, false);
  assert.equal(stagedCalls, 0);
  assert.equal(cursor.staged.size, 0);
  assert.equal(cursor.stagedLastId, 10);
});

test("disabled snapshot while paused delegates to onDisabled and resets cursors", async () => {
  const cursor = createCursorState(40);
  beginPause(cursor);
  stageSnapshot(cursor, makeEntries(41, 4));
  const inFlight = { current: false };
  let disabledCalled = false;

  await runPausedPoll({
    inFlight,
    cursor,
    capacity: 2000,
    isPaused: () => true,
    fetchSnapshot: async () => ({ enabled: false, entries: [], capacity: 2000 }),
    onDisabled: (snapshot) => {
      disabledCalled = true;
      assert.equal(snapshot.enabled, false);
      resetCursors(cursor);
    },
    onStaged: () => {
      assert.fail("should not stage when disabled");
    },
  });

  assert.equal(disabledCalled, true);
  assert.equal(cursor.lastId, 0);
  assert.equal(cursor.stagedLastId, 0);
  assert.equal(cursor.staged.size, 0);
});

test("drainStaged and syncCursor keep cursors aligned on resume and resetCursors clears both", () => {
  const cursor = createCursorState(20);
  beginPause(cursor);
  stageSnapshot(cursor, [
    ...makeEntries(23, 2),
    ...makeEntries(21, 2),
  ]);

  assert.equal(cursor.lastId, 20);
  assert.equal(cursor.stagedLastId, 24);

  const drained = drainStaged(cursor);
  assert.deepEqual(
    drained.map((entry) => entry.id),
    [21, 22, 23, 24],
  );
  assert.equal(cursor.staged.size, 0);
  assert.equal(cursor.stagedLastId, 20);

  syncCursor(cursor, drained.at(-1)?.id ?? cursor.lastId);
  assert.equal(cursor.lastId, 24);
  assert.equal(cursor.stagedLastId, 24);

  resetCursors(cursor);
  assert.equal(cursor.lastId, 0);
  assert.equal(cursor.stagedLastId, 0);
  assert.equal(cursor.staged.size, 0);
});

test("pollAction suppresses ticks while hidden and triggers one immediate catch-up poll on return", () => {
  const initialMount = pollAction({
    enabled: true,
    paused: false,
    pageVisible: true,
    wasHidden: false,
  });
  assert.deepEqual(initialMount, {
    schedule: true,
    immediate: null,
    nextWasHidden: false,
  });

  let wasHidden = initialMount.nextWasHidden;
  let hiddenRequests = 0;
  for (let tick = 0; tick < 10; tick += 1) {
    const decision = pollAction({
      enabled: true,
      paused: false,
      pageVisible: false,
      wasHidden,
    });
    wasHidden = decision.nextWasHidden;
    if (decision.schedule || decision.immediate !== null) {
      hiddenRequests += 1;
    }
  }
  assert.equal(hiddenRequests, 0);
  assert.equal(wasHidden, true);

  const resumeLive = pollAction({
    enabled: true,
    paused: false,
    pageVisible: true,
    wasHidden,
  });
  assert.deepEqual(resumeLive, {
    schedule: true,
    immediate: "live",
    nextWasHidden: false,
  });

  const hideAgain = pollAction({
    enabled: true,
    paused: true,
    pageVisible: false,
    wasHidden: resumeLive.nextWasHidden,
  });
  assert.deepEqual(hideAgain, {
    schedule: false,
    immediate: null,
    nextWasHidden: true,
  });

  const resumePaused = pollAction({
    enabled: true,
    paused: true,
    pageVisible: true,
    wasHidden: hideAgain.nextWasHidden,
  });
  assert.deepEqual(resumePaused, {
    schedule: true,
    immediate: "paused",
    nextWasHidden: false,
  });

  const returnWhileDisabled = pollAction({
    enabled: false,
    paused: false,
    pageVisible: true,
    wasHidden: true,
  });
  assert.deepEqual(returnWhileDisabled, {
    schedule: false,
    immediate: null,
    nextWasHidden: false,
  });
});
