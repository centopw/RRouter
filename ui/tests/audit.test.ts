import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { AUDIT_PAGE_SIZE, listAudit } from "../src/lib/auth.ts";
import { qk } from "../src/lib/queries.ts";
import { categoryOf } from "../src/pages/audit.tsx";

const originalFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = originalFetch;
});

test("categoryOf classifies prefixes identically to server-side AuditCategory", () => {
  assert.equal(categoryOf("key_created"), "keys");
  assert.equal(categoryOf("key_updated"), "keys");
  assert.equal(categoryOf("key_deleted"), "keys");
  assert.equal(categoryOf("connection_created"), "providers");
  assert.equal(categoryOf("provider_created"), "providers");
  assert.equal(categoryOf("preset_created"), "routing");
  assert.equal(categoryOf("group_access_saved"), "routing");
  assert.equal(categoryOf("alias_created"), "routing");
  assert.equal(categoryOf("combo_updated"), "routing");
  assert.equal(categoryOf("model_disabled"), "routing");
  assert.equal(categoryOf("sign_in"), "auth");
  assert.equal(categoryOf("setup"), "auth");
  assert.equal(categoryOf("user_updated"), "auth");
  assert.equal(categoryOf("key"), "auth");
  assert.equal(categoryOf("keys"), "auth");
  assert.equal(categoryOf("KEY_created"), "auth");
});

test("listAudit encodes category, kind, before, and limit in query string", async () => {
  const seen: string[] = [];
  globalThis.fetch = async (url) => {
    seen.push(String(url));
    return Response.json({ data: [] });
  };

  await listAudit(undefined, undefined, AUDIT_PAGE_SIZE, "all");
  await listAudit(undefined, undefined, AUDIT_PAGE_SIZE, "keys");
  await listAudit("key_created", 42, 50, "keys");
  await listAudit(undefined, 99, AUDIT_PAGE_SIZE, "routing");

  assert.deepEqual(seen, [
    "/api/audit?limit=100",
    "/api/audit?limit=100&category=keys",
    "/api/audit?limit=50&category=keys&kind=key_created&before=42",
    "/api/audit?limit=100&category=routing&before=99",
  ]);
});

test("qk.auditPages separates cache keys by category and kind", () => {
  assert.deepEqual(qk.auditPages("all", ""), ["audit", "pages", "all", ""]);
  assert.deepEqual(qk.auditPages("keys", ""), ["audit", "pages", "keys", ""]);
  assert.deepEqual(qk.auditPages("keys", "key_created"), [
    "audit",
    "pages",
    "keys",
    "key_created",
  ]);
});
