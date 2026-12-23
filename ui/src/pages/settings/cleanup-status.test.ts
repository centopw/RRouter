import assert from "node:assert/strict";
import { test } from "node:test";
import {
  captureCleanupLine,
  draftFrom,
  dueLine,
  errorText,
  keptDays,
  lastRunLine,
  latestRun,
  limitLine,
  patchFrom,
  relative,
  removedFor,
  removedText,
  sweepOutcome,
  tookText,
  type CleanupRun,
  type RetentionStatus,
} from "./cleanup-status";

const NOW = 1_767_000_000;

function run(overrides: Partial<CleanupRun> = {}): CleanupRun {
  return {
    started_at: NOW - 7_200,
    finished_at: NOW - 7_196,
    trigger: "automatic",
    removed: { usage: 12, captures: 3 },
    errors: {},
    ...overrides,
  };
}

function status(overrides: Partial<RetentionStatus> = {}): RetentionStatus {
  return {
    limits: {
      usage: { days: 30, source: "settings" },
      attempts: { days: 30, source: "usage" },
      captures: { days: 7, source: "settings" },
      audit: { days: 0, source: "default" },
      system_logs: { days: 0, source: "default" },
    },
    active: false,
    next_due_at: NOW + 3_900,
    runs: [run()],
    ...overrides,
  };
}

test("the latest run is the newest one, whatever order the server sent", () => {
  const older = run({ started_at: NOW - 90_000 });
  const newest = run({ started_at: NOW - 60 });
  assert.equal(latestRun([older, newest])?.started_at, NOW - 60);
  assert.equal(latestRun([newest, older])?.started_at, NOW - 60);
  assert.equal(latestRun([]), null);
});

test("a run that deleted nothing says so instead of listing zeros", () => {
  assert.equal(removedText({ usage: 0, captures: 0 }), "Nothing was old enough to delete");
  assert.equal(removedText({}), "Nothing was old enough to delete");
  assert.equal(removedText({ usage: 12, captures: 1 }), "12 usage rows · 1 captured body");
  assert.equal(removedText({ system_logs: 900 }), "900 log lines");
  assert.equal(removedText({ attempts: 1 }), "1 attempt");
});

test("errors are named in plain words, one per kind", () => {
  assert.deepEqual(errorText({}), []);
  assert.deepEqual(errorText({ captures: "the table is locked" }), ["captured bodies: the table is locked"]);
  assert.deepEqual(errorText({ usage: "timed out", audit: "not permitted" }), [
    "usage rows: timed out",
    "audit events: not permitted",
  ]);
});

test("times are read against a clock the caller passes in", () => {
  assert.equal(relative(NOW - 10, NOW), "just now");
  assert.equal(relative(NOW - 600, NOW), "10 min ago");
  assert.equal(relative(NOW - 7_200, NOW), "2 h ago");
  assert.equal(relative(NOW - 172_800, NOW), "2 d ago");
  assert.equal(relative(NOW + 500, NOW), "just now");
});

test("the next clean-up is due, soon, or not scheduled", () => {
  assert.equal(dueLine(null, NOW), "No clean-up is scheduled");
  assert.equal(dueLine(NOW - 10, NOW), "A clean-up is due and the next check runs within five minutes");
  assert.equal(dueLine(NOW, NOW), "A clean-up is due and the next check runs within five minutes");
  assert.equal(dueLine(NOW + 3_900, NOW), "Next clean-up in 1h 5m");
  assert.equal(dueLine(NOW + 20, NOW), "Next clean-up in 1m");
});

test("a restart does not hide a run that is already due", () => {
  const restarted = status({
    next_due_at: NOW - 3_600,
    runs: [run({ started_at: NOW - 90_000, finished_at: NOW - 89_996 })],
  });
  assert.match(dueLine(restarted.next_due_at, NOW), /due/i);
  assert.equal(lastRunLine(latestRun(restarted.runs), NOW), "Automatic 1 d ago, took 4s");
});

test("the last-run line names the trigger and how long it took", () => {
  assert.equal(lastRunLine(null, NOW), "No clean-up has run yet");
  assert.equal(lastRunLine(run(), NOW), "Automatic 2 h ago, took 4s");
  assert.equal(lastRunLine(run({ trigger: "manual" }), NOW), "Run by hand 2 h ago, took 4s");
  assert.equal(tookText(run({ started_at: NOW - 200, finished_at: NOW - 95 })), "1m");
});

test("the capture line reports what the last clean-up did to captures", () => {
  assert.equal(captureCleanupLine(status({ runs: [] }), NOW), "No clean-up has run yet");
  assert.equal(captureCleanupLine(status({ active: true }), NOW), "A clean-up is running now");
  assert.equal(
    captureCleanupLine(status(), NOW),
    "The last clean-up, 2 h ago, removed 3 captured bodies",
  );
  assert.equal(
    captureCleanupLine(status({ runs: [run({ removed: { captures: 1 } })] }), NOW),
    "The last clean-up, 2 h ago, removed 1 captured body",
  );
  assert.equal(
    captureCleanupLine(status({ runs: [run({ removed: { usage: 5 } })] }), NOW),
    "The last clean-up, 2 h ago, removed no captured bodies",
  );
  assert.equal(
    captureCleanupLine(status({ runs: [run({ errors: { captures: "the table is locked" } })] }), NOW),
    "The last clean-up could not delete old captures: the table is locked",
  );
});

test("a failed capture step is reported even when other kinds were removed", () => {
  const failed = run({ removed: { usage: 40, captures: 0 }, errors: { captures: "the table is locked" } });
  assert.equal(removedFor(failed, "captures"), 0);
  assert.match(captureCleanupLine(status({ runs: [failed] }), NOW), /could not delete old captures/);
});

test("a manual sweep is split into counts and errors", () => {
  const ok = sweepOutcome({ usage: 4, captures: 12, attempts: 0 });
  assert.equal(ok.removed, "4 usage rows · 12 captured bodies");
  assert.deepEqual(ok.errors, []);
  const partial = sweepOutcome({ usage: 4, errors: { captures: "the table is locked" } });
  assert.equal(partial.removed, "4 usage rows");
  assert.deepEqual(partial.errors, ["captured bodies: the table is locked"]);
  const nothing = sweepOutcome({});
  assert.equal(nothing.removed, "Nothing was old enough to delete");
  assert.deepEqual(nothing.errors, []);
});

test("a limit line says how many days are kept and where the number came from", () => {
  assert.equal(limitLine({ days: 30, source: "settings" }), "30 days kept · set here");
  assert.equal(limitLine({ days: 1, source: "config" }), "1 day kept · from the config file");
  assert.equal(limitLine({ days: 30, source: "usage" }), "30 days kept · follows the usage window");
  assert.equal(limitLine({ days: 0, source: "default" }), "nothing is deleted · the built-in default");
});

test("0 means keep, anything above means delete after that many days", () => {
  assert.equal(keptDays({ days: 0, source: "settings" }), null);
  assert.equal(keptDays({ days: 1, source: "settings" }), 1);
  assert.equal(keptDays({ days: 7, source: "usage" }), 7);
});

test("an unset day field stays empty, a stored 0 stays 0", () => {
  assert.equal(draftFrom({}).usage_retention_days, "");
  assert.equal(draftFrom({ usage_retention_days: 0 }).usage_retention_days, "0");
  assert.equal(draftFrom({ usage_retention_days: 30 }).usage_retention_days, "30");
});

test("saving one recording switch sends that switch and nothing else", () => {
  const base = draftFrom({ usage_retention_days: 30, attempts_retention_days: 30 });
  const draft = { ...base, record_audit: false };
  assert.deepEqual(patchFrom(draft, base), { record_audit: false });
});

test("a field nobody touched is never sent, even when settings holds no value for it", () => {
  const base = draftFrom({});
  assert.equal(patchFrom(base, base), null);
  assert.equal(patchFrom({ ...base, record_attempts: true }, base), null);
});

test("an emptied field is sent as null so the gateway inherits again", () => {
  const base = draftFrom({ usage_retention_days: 30 });
  assert.deepEqual(patchFrom({ ...base, usage_retention_days: "" }, base), {
    usage_retention_days: null,
  });
});

test("only the changed day fields travel, and an invalid one blocks the save", () => {
  const base = draftFrom({ usage_retention_days: 30, audit_retention_days: 90 });
  assert.deepEqual(patchFrom({ ...base, audit_retention_days: "14" }, base), {
    audit_retention_days: 14,
  });
  assert.equal(patchFrom({ ...base, audit_retention_days: "soon" }, base), null);
  assert.equal(patchFrom({ ...base, usage_retention_days: "4000" }, base), null);
});
