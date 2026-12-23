import assert from "node:assert/strict";
import { test } from "node:test";
import {
  SUGGESTED_CAPTURE_DAYS,
  effectiveCaptureRetention,
  saveNotice,
  retentionHeadline,
  retentionOrigin,
  retentionWarning,
} from "./capture-retention";

test("a limit of its own wins over the usage window", () => {
  assert.deepEqual(effectiveCaptureRetention(7, 30), { days: 7, source: "own" });
  assert.deepEqual(effectiveCaptureRetention(90, null), { days: 90, source: "own" });
});

test("a limit of 0 means keep forever even when usage history trims", () => {
  assert.deepEqual(effectiveCaptureRetention(0, 30), { days: null, source: "own" });
});

test("no limit of its own follows the usage window", () => {
  assert.deepEqual(effectiveCaptureRetention(null, 30), { days: 30, source: "usage" });
  assert.deepEqual(effectiveCaptureRetention(undefined, 1), { days: 1, source: "usage" });
});

test("no limit anywhere means keep forever", () => {
  assert.deepEqual(effectiveCaptureRetention(null, null), { days: null, source: "usage" });
  assert.deepEqual(effectiveCaptureRetention(null, 0), { days: null, source: "usage" });
  assert.deepEqual(effectiveCaptureRetention(undefined, undefined), { days: null, source: "usage" });
});

test("the headline names the limit in days, or says there is none", () => {
  assert.equal(retentionHeadline(effectiveCaptureRetention(7, 30)), "Kept 7 days");
  assert.equal(retentionHeadline(effectiveCaptureRetention(1, null)), "Kept 1 day");
  assert.equal(retentionHeadline(effectiveCaptureRetention(0, 30)), "Kept with no limit");
  assert.equal(retentionHeadline(effectiveCaptureRetention(null, null)), "Kept with no limit");
});

test("the origin says where the limit came from", () => {
  assert.match(retentionOrigin(effectiveCaptureRetention(7, 30)), /your own limit/i);
  assert.match(retentionOrigin(effectiveCaptureRetention(0, 30)), /never delete/i);
  assert.match(retentionOrigin(effectiveCaptureRetention(null, 30)), /usage history: 30 days/i);
  assert.match(retentionOrigin(effectiveCaptureRetention(null, 1)), /usage history: 1 day/i);
  assert.match(retentionOrigin(effectiveCaptureRetention(null, null)), /keep everything/i);
});

test("the warning appears only when nothing ever deletes the captures", () => {
  assert.equal(retentionWarning(effectiveCaptureRetention(7, 30), true), null);
  assert.equal(retentionWarning(effectiveCaptureRetention(null, 30), true), null);
  const own = retentionWarning(effectiveCaptureRetention(0, 30), true);
  const inherited = retentionWarning(effectiveCaptureRetention(null, null), true);
  assert.ok(own && inherited);
  assert.match(own.title, /never deleted/i);
  assert.match(own.body, /limit for captured bodies is 0/i);
  assert.match(own.body, /stays in this gateway's database/i);
  assert.match(own.body, /until a limit is set/i);
  assert.doesNotMatch(own.body, /2\.2 GB/);
  assert.match(inherited.body, /usage history keeps everything/i);
  assert.notEqual(own.body, inherited.body);
  assert.equal(own.action, `Fill in ${SUGGESTED_CAPTURE_DAYS} days`);
  assert.equal(own.action, "Fill in 7 days");
});

test("the warning speaks in the conditional while capture is off", () => {
  const off = retentionWarning(effectiveCaptureRetention(null, null), false);
  assert.ok(off);
  assert.match(off.title, /with capture on/i);
  assert.match(off.body, /would stay in this gateway's database/i);
  assert.doesNotMatch(off.body, /\bstays\b/);
  const on = retentionWarning(effectiveCaptureRetention(null, null), true);
  assert.ok(on);
  assert.match(on.body, /stays in this gateway's database/i);
});

test("the save notice names what saving a limit deletes", () => {
  assert.equal(
    saveNotice(effectiveCaptureRetention(7, 30)),
    "Saving keeps 7 days of captures. Older captures are deleted at the next daily cleanup, and that cannot be undone.",
  );
  assert.match(saveNotice(effectiveCaptureRetention(1, null)), /keeps a day of captures/);
  assert.equal(
    saveNotice(effectiveCaptureRetention(null, 30)),
    "Saving follows usage history and keeps 30 days of captures. Older captures are deleted at the next daily cleanup, and that cannot be undone.",
  );
  assert.equal(saveNotice(effectiveCaptureRetention(0, 30)), "Saving keeps every capture until you delete it by hand.");
  assert.equal(saveNotice(effectiveCaptureRetention(null, null)), "Saving keeps every capture until you delete it by hand.");
});
