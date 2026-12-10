import assert from "node:assert/strict";
import { test } from "node:test";
import {
  ATTRIBUTION_GROUPS,
  attributionEmptyLabel,
  attributionErrorRate,
  attributionGroupLabel,
  attributionQuery,
  attributionRow,
  attributionRows,
  attributionTokens,
  hasAttributionFilters,
} from "../src/pages/usage/attribution-model.ts";

test("attribution query names the dimension and trims each filter", () => {
  const query = new URLSearchParams(
    attributionQuery({
      hours: 24,
      group: "tag",
      session: " sess-1 ",
      endUser: "",
      tag: "team alpha",
    }),
  );
  assert.equal(query.get("group_by"), "tag");
  assert.equal(query.get("hours"), "24");
  assert.equal(query.get("session_id"), "sess-1");
  assert.equal(query.get("end_user"), null);
  assert.equal(query.get("tag"), "team alpha");
});

test("attribution query omits hours when the range is unbounded", () => {
  const query = new URLSearchParams(
    attributionQuery({ hours: null, group: "end_user", session: "", endUser: "", tag: "" }),
  );
  assert.equal(query.has("hours"), false);
  assert.equal(query.get("group_by"), "end_user");
  assert.equal(query.toString(), "group_by=end_user");
});

test("filters report activity only for non-blank values", () => {
  const base = { hours: 24, group: "session" as const, session: "", endUser: "", tag: "" };
  assert.equal(hasAttributionFilters(base), false);
  assert.equal(hasAttributionFilters({ ...base, tag: "   " }), false);
  assert.equal(hasAttributionFilters({ ...base, endUser: "ana" }), true);
});

test("attribution rows coerce numeric fields and keep a null value", () => {
  const rows = attributionRows({
    data: [
      { value: null, requests: "5", errors: 1, input_tokens: 10, output_tokens: 4 },
      { value: "sess-2", requests: 2 },
      null,
      "junk",
    ],
  });
  assert.equal(rows.length, 2);
  const [first, second] = rows;
  assert.ok(first);
  assert.ok(second);
  assert.equal(first.value, null);
  assert.equal(first.requests, 5);
  assert.equal(first.errors, 1);
  assert.equal(first.cost_micros, 0);
  assert.equal(attributionTokens(first), 14);
  assert.equal(attributionErrorRate(first), 20);
  assert.equal(second.value, "sess-2");
  assert.equal(second.errors, 0);
});

test("a malformed body yields no rows", () => {
  assert.deepEqual(attributionRows(null), []);
  assert.deepEqual(attributionRows({ data: "nope" }), []);
  assert.deepEqual(attributionRows([1, 2]), []);
  assert.equal(attributionRow(12), null);
});

test("every group names its dimension and its unattributed label", () => {
  assert.deepEqual(
    ATTRIBUTION_GROUPS.map((item) => item.id),
    ["session", "end_user", "tag"],
  );
  assert.equal(attributionGroupLabel("end_user"), "End users");
  assert.equal(attributionEmptyLabel("tag"), "No tag");
});
