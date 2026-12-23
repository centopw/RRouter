import assert from "node:assert/strict";
import { test } from "node:test";
import {
  SUGGESTED_CAPTURE_DAYS,
  effectiveCapture,
  saveNotice,
  retentionHeadline,
  retentionOrigin,
  retentionWarning,
} from "./capture-retention";

test("a limit of its own wins over anything inherited", () => {
  assert.deepEqual(effectiveCapture({ days: 7, source: "settings" }), { days: 7, source: "settings" });
  assert.deepEqual(effectiveCapture({ days: 90, source: "config" }), { days: 90, source: "config" });
});

test("a limit of 0 means keep forever, whatever its source", () => {
  assert.deepEqual(effectiveCapture({ days: 0, source: "settings" }), { days: null, source: "settings" });
  assert.deepEqual(effectiveCapture({ days: 0, source: "default" }), { days: null, source: "default" });
});

test("an inherited limit keeps the source it came from", () => {
  assert.deepEqual(effectiveCapture({ days: 30, source: "usage" }), { days: 30, source: "usage" });
  assert.deepEqual(effectiveCapture({ days: 30, source: "config" }), { days: 30, source: "config" });
});

test("the headline names the limit in days, or says there is none", () => {
  assert.equal(retentionHeadline(effectiveCapture({ days: 7, source: "settings" })), "Kept 7 days");
  assert.equal(retentionHeadline(effectiveCapture({ days: 1, source: "config" })), "Kept 1 day");
  assert.equal(retentionHeadline(effectiveCapture({ days: 0, source: "settings" })), "Kept with no limit");
  assert.equal(retentionHeadline(effectiveCapture({ days: 0, source: "default" })), "Kept with no limit");
});

test("the origin says where the limit really came from", () => {
  assert.match(retentionOrigin(effectiveCapture({ days: 7, source: "settings" })), /your own limit/i);
  assert.match(retentionOrigin(effectiveCapture({ days: 0, source: "settings" })), /never delete/i);
  assert.match(retentionOrigin(effectiveCapture({ days: 30, source: "usage" })), /usage history: 30 days/i);
  assert.match(retentionOrigin(effectiveCapture({ days: 1, source: "usage" })), /usage history: a day/i);
  assert.match(retentionOrigin(effectiveCapture({ days: 14, source: "config" })), /config file.*14 days/i);
  assert.match(retentionOrigin(effectiveCapture({ days: 0, source: "usage" })), /keep everything/i);
  assert.match(retentionOrigin(effectiveCapture({ days: 0, source: "default" })), /keeps everything/i);
});

test("a config-file limit is never described as a usage window", () => {
  const origin = retentionOrigin(effectiveCapture({ days: 14, source: "config" }));
  assert.doesNotMatch(origin, /usage history/);
});

test("the warning appears only when nothing ever deletes the captures", () => {
  assert.equal(retentionWarning(effectiveCapture({ days: 7, source: "settings" }), true), null);
  assert.equal(retentionWarning(effectiveCapture({ days: 30, source: "usage" }), true), null);
  const own = retentionWarning(effectiveCapture({ days: 0, source: "settings" }), true);
  const inherited = retentionWarning(effectiveCapture({ days: 0, source: "usage" }), true);
  const builtIn = retentionWarning(effectiveCapture({ days: 0, source: "default" }), true);
  const config = retentionWarning(effectiveCapture({ days: 0, source: "config" }), true);
  assert.ok(own && inherited && builtIn && config);
  assert.match(own.title, /never deleted/i);
  assert.match(own.body, /limit for captured bodies is 0/i);
  assert.match(own.body, /stays in this gateway's database/i);
  assert.match(own.body, /until a limit is set/i);
  assert.doesNotMatch(own.body, /2\.2 GB/);
  assert.match(inherited.body, /usage history keeps everything/i);
  assert.match(config.body, /config file keeps them/i);
  assert.notEqual(own.body, inherited.body);
  assert.notEqual(builtIn.body, own.body);
  assert.equal(own.action, `Fill in ${SUGGESTED_CAPTURE_DAYS} days`);
  assert.equal(own.action, "Fill in 7 days");
});

test("the warning speaks in the conditional while capture is off", () => {
  const off = retentionWarning(effectiveCapture({ days: 0, source: "default" }), false);
  assert.ok(off);
  assert.match(off.title, /with capture on/i);
  assert.match(off.body, /would stay in this gateway's database/i);
  assert.doesNotMatch(off.body, /\bstays\b/);
  const on = retentionWarning(effectiveCapture({ days: 0, source: "default" }), true);
  assert.ok(on);
  assert.match(on.body, /stays in this gateway's database/i);
});

test("the save notice names what saving a limit deletes", () => {
  assert.equal(
    saveNotice(effectiveCapture({ days: 7, source: "settings" })),
    "Saving keeps 7 days of captures. Older captures are deleted at the next clean-up, and that cannot be undone.",
  );
  assert.match(saveNotice(effectiveCapture({ days: 1, source: "settings" })), /keeps a day of captures/);
  assert.equal(
    saveNotice(effectiveCapture({ days: 30, source: "usage" })),
    "Saving follows usage history and keeps 30 days of captures. Older captures are deleted at the next clean-up, and that cannot be undone.",
  );
  assert.equal(
    saveNotice(effectiveCapture({ days: 0, source: "settings" })),
    "Saving keeps every capture until you delete it by hand.",
  );
  assert.equal(
    saveNotice(effectiveCapture({ days: 0, source: "default" })),
    "Saving keeps every capture until you delete it by hand.",
  );
});
