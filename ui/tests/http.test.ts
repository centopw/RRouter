import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import {
  ADMIN_REQUIRED_EVENT,
  adminToken,
  api,
  ApiError,
  download,
  setAdminToken,
  SIGN_IN_REQUIRED_EVENT,
  verifyAdminToken,
} from "../src/lib/http.ts";

const originalFetch = globalThis.fetch;
const originalWindow = Object.getOwnPropertyDescriptor(globalThis, "window");
afterEach(() => {
  globalThis.fetch = originalFetch;
  if (originalWindow) Object.defineProperty(globalThis, "window", originalWindow);
  else Reflect.deleteProperty(globalThis, "window");
});

function dashboard() {
  const events = new EventTarget();
  const storage = new Map<string, string>();
  Object.defineProperty(globalThis, "window", { configurable: true, value: Object.assign(events, {
    sessionStorage: {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => { storage.set(key, value); },
      removeItem: (key: string) => { storage.delete(key); },
    },
  }) });
  return events;
}

const unauthorized = () => Response.json({ error: { message: "Sign in to continue" } }, { status: 401 });

test("a rejected login stays on its form", async () => {
  const events = dashboard();
  const seen: string[] = [];
  events.addEventListener(SIGN_IN_REQUIRED_EVENT, () => seen.push("redirect"));
  globalThis.fetch = async (url) => { seen.push(String(url)); return unauthorized(); };
  await assert.rejects(api.post("/api/auth/login", { password: "wrong" }), /Sign in to continue/);
  assert.deepEqual(seen, ["/api/auth/login"]);
});

test("concurrent queries and CSV export share a refresh, including a late 401", async () => {
  dashboard();
  let count = 0;
  let refreshes = 0;
  let sendLate!: () => void;
  const lateResponse = new Promise<void>((resolve) => { sendLate = resolve; });
  globalThis.fetch = async (url) => {
    if (url === "/api/auth/refresh") {
      refreshes += 1;
      return new Response(null, { status: 204 });
    }
    const request = ++count;
    if (request === 3) await lateResponse;
    if (request <= 3) return unauthorized();
    return url === "/api/usage/export.csv"
      ? new Response("a,b\n", { headers: { "content-disposition": 'attachment; filename="usage.csv"' } })
      : Response.json({ ok: true });
  };
  const a = api.get("/api/usage");
  const b = download("/api/usage/export.csv");
  const late = api.get("/api/auth/me");
  const [result, file] = await Promise.all([a, b]);
  sendLate();
  assert.deepEqual(await late, { ok: true });
  assert.deepEqual(result, { ok: true });
  assert.equal(file.filename, "usage.csv");
  assert.equal(await file.blob.text(), "a,b\n");
  assert.equal(count, 6);
  assert.equal(refreshes, 1);
});

test("a temporary refresh failure preserves the current screen", async () => {
  const events = dashboard();
  let redirected = false;
  events.addEventListener(SIGN_IN_REQUIRED_EVENT, () => { redirected = true; });
  globalThis.fetch = async (url) => url === "/api/auth/refresh"
    ? Response.json({ error: { message: "Database unavailable" } }, { status: 503 })
    : unauthorized();
  await assert.rejects(api.get("/api/connections"), (error: unknown) =>
    error instanceof ApiError && error.status === 503 && error.message === "Database unavailable");
  assert.equal(redirected, false);
});

test("a confirmed expired session requests sign-in", async () => {
  const events = dashboard();
  let redirected = false;
  events.addEventListener(SIGN_IN_REQUIRED_EVENT, () => { redirected = true; });
  globalThis.fetch = async () => unauthorized();
  await assert.rejects(api.get("/api/usage"), /Sign in to continue/);
  assert.equal(redirected, true);
});

test("an HTML response from a proxy reaches query error handling", async () => {
  dashboard();
  globalThis.fetch = async () => new Response("<html>Unexpected login page</html>");
  await assert.rejects(api.get("/api/models"), /unreadable response/);
});

test("fetchResponse clears a rejected admin token on 401 and dispatches admin-required", async () => {
  const events = dashboard();
  const seen: string[] = [];
  events.addEventListener(ADMIN_REQUIRED_EVENT, () => seen.push("admin-required"));
  events.addEventListener(SIGN_IN_REQUIRED_EVENT, () => seen.push("sign-in-required"));
  setAdminToken("stale-token");
  globalThis.fetch = async (url, init) => {
    seen.push(String(url));
    assert.equal(new Headers(init?.headers).get("x-admin-token"), "stale-token");
    return unauthorized();
  };
  await assert.rejects(api.get("/api/system"), (error: unknown) =>
    error instanceof ApiError && error.status === 401);
  assert.equal(adminToken(), null);
  assert.deepEqual(seen, ["/api/system", "admin-required"]);
});

test("verifyAdminToken rejects invalid tokens without storing them or dispatching auth events", async () => {
  const events = dashboard();
  const seen: string[] = [];
  events.addEventListener(ADMIN_REQUIRED_EVENT, () => seen.push("admin-required"));
  events.addEventListener(SIGN_IN_REQUIRED_EVENT, () => seen.push("sign-in-required"));
  globalThis.fetch = async (url, init) => {
    seen.push(String(url));
    assert.equal(init?.method, "GET");
    assert.equal(new Headers(init?.headers).get("x-admin-token"), "bad-token");
    return unauthorized();
  };
  await assert.rejects(verifyAdminToken("bad-token"), (error: unknown) =>
    error instanceof ApiError && error.status === 401);
  assert.equal(adminToken(), null);
  assert.deepEqual(seen, ["/api/system"]);
});

test("verifyAdminToken resolves on 200 without storing the token", async () => {
  dashboard();
  globalThis.fetch = async (url, init) => {
    assert.equal(url, "/api/system");
    assert.equal(new Headers(init?.headers).get("x-admin-token"), "good-token");
    return Response.json({ ok: true });
  };
  await verifyAdminToken("good-token");
  assert.equal(adminToken(), null);
});
