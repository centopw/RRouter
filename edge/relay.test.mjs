// Behaviour of the shared relay core, exercised against local sockets only.
//
// `cargo test` cannot execute JavaScript, and the deployed artifact is the one thing that
// must not fail after a deploy: these pin authentication, ordered failover, the
// first-byte gate, truncation handling, secret forwarding and the egress report.
//
//   node --test edge/relay.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import http from "node:http";
import zlib from "node:zlib";

import "./relay.js";

const { handleRelay } = globalThis.__rrouterEdgeRelay;
const KEY = "test-secret";
const RELAY_ORIGIN = "http://127.0.0.1:1";

/** A local upstream whose per-request behaviour the test supplies; closed with the test. */
async function upstream(t, handler) {
  const server = http.createServer((request, response) => {
    const chunks = [];
    request.on("data", (chunk) => chunks.push(chunk));
    request.on("end", () => handler({ request, response, body: Buffer.concat(chunks).toString("utf8") }));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise((resolve) => server.close(resolve)));
  const { port } = server.address();
  return { url: `http://127.0.0.1:${port}/v1`, origin: `http://127.0.0.1:${port}` };
}

function env(overrides) {
  return { PROXY_KEY: KEY, ...overrides };
}

function chat(body, headers) {
  return new Request(`${RELAY_ORIGIN}/v1/chat/completions`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Bearer ${KEY}`, ...(headers || {}) },
    body: JSON.stringify(body || { model: "m", messages: [] }),
  });
}

function json(response, status) {
  response.writeHead(status, { "content-type": "application/json" });
  return (payload) => response.end(JSON.stringify(payload));
}

test("health is open, reports configuration and the probed egress address", async (t) => {
  const echo = await upstream(t, ({ response }) => json(response, 200)({ ip: "203.0.113.9" }));
  const response = await handleRelay(
    new Request(`${RELAY_ORIGIN}/health`),
    env({ EGRESS_ECHO: `${echo.origin}/echo`, UPSTREAMS: JSON.stringify([echo.url]) }),
  );
  const body = await response.json();
  assert.equal(response.status, 200);
  assert.equal(body.ok, true);
  assert.equal(body.configured, true);
  assert.equal(body.upstreams, 1);
  assert.equal(body.egress[0].ip, "203.0.113.9");
  assert.equal(body.targets, true);
  assert.equal(body.keys, true, "the pool leases only relays that honour x-edge-key");
});

test("a relay pinned to UPSTREAMS never claims the key capability", async (t) => {
  const chain = await upstream(t, ({ response }) => json(response, 200)({}));
  const pinned = await handleRelay(
    new Request(`${RELAY_ORIGIN}/health`),
    env({ UPSTREAMS: JSON.stringify([chain.url]), ALLOW_TARGETS: "0" }),
  );
  const body = await pinned.json();
  assert.equal(body.targets, false);
  assert.equal(body.keys, false, "targets and keys are the same switch");
  const open = await handleRelay(
    new Request(`${RELAY_ORIGIN}/health`),
    env({ UPSTREAMS: JSON.stringify([chain.url]) }),
  );
  const openBody = await open.json();
  assert.equal(openBody.targets, true);
  assert.equal(openBody.keys, true);
});

test("an unset PROXY_KEY refuses traffic instead of relaying it", async () => {
  const response = await handleRelay(chat({}), { UPSTREAMS: "[]" });
  assert.equal(response.status, 503);
  assert.equal((await response.json()).error.type, "edge_relay_unconfigured");
});

test("a missing or wrong bearer is refused", async () => {
  const envWithChain = env({ UPSTREAMS: JSON.stringify([{ url: "http://127.0.0.1:1/v1" }]) });
  const missing = await handleRelay(
    new Request(`${RELAY_ORIGIN}/v1/chat/completions`, { method: "POST", body: "{}" }),
    envWithChain,
  );
  assert.equal(missing.status, 401);
  const wrong = await handleRelay(
    new Request(`${RELAY_ORIGIN}/v1/chat/completions`, {
      method: "POST",
      headers: { authorization: "Bearer nope" },
      body: "{}",
    }),
    envWithChain,
  );
  assert.equal(wrong.status, 401);
});

test("a 429 member fails over to the next one and the trail names both", async (t) => {
  const throttled = await upstream(t, ({ response }) => json(response, 429)({ error: "rate limit" }));
  const healthy = await upstream(t, ({ response }) => json(response, 200)({ id: "ok", egress: "healthy" }));
  const response = await handleRelay(
    chat({}),
    env({ UPSTREAMS: JSON.stringify([{ url: throttled.url, name: "throttled" }, { url: healthy.url, name: "healthy" }]) }),
  );
  assert.equal(response.status, 200);
  assert.equal((await response.json()).egress, "healthy");
  assert.equal(response.headers.get("x-edge-upstream"), "healthy");
  const trail = JSON.parse(response.headers.get("x-edge-trail"));
  assert.equal(trail.length, 1);
  assert.equal(trail[0].status, 429);
});

test("a non-2xx that is not a throttle is the caller's answer, not a failover", async (t) => {
  let second = 0;
  const first = await upstream(t, ({ response }) => json(response, 400)({ error: { message: "bad model" } }));
  const secondUpstream = await upstream(t, ({ response }) => {
    second += 1;
    json(response, 200)({});
  });
  const response = await handleRelay(chat({ model: "nope" }), env({ UPSTREAMS: JSON.stringify([first.url, secondUpstream.url]) }));
  assert.equal(response.status, 400);
  assert.equal(second, 0);
});

test("a truncated non-stream body fails over instead of surfacing a broken 200", async (t) => {
  const truncated = await upstream(t, ({ response }) => {
    response.writeHead(200, { "content-type": "application/json", "content-length": "500" });
    response.write('{"id":');
    response.destroy();
  });
  const healthy = await upstream(t, ({ response }) => json(response, 200)({ id: "complete" }));
  const response = await handleRelay(chat({}), env({ UPSTREAMS: JSON.stringify([truncated.url, healthy.url]) }));
  assert.equal(response.status, 200);
  assert.equal((await response.json()).id, "complete");
});

test("a stream that dies before its first byte fails over and the survivor still streams", async (t) => {
  let died = 0;
  const dead = await upstream(t, ({ response }) => {
    died += 1;
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.flushHeaders();
    response.destroy();
  });
  const alive = await upstream(t, ({ response }) => {
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write("data: one\n\n");
    setTimeout(() => response.end("data: [DONE]\n\n"), 20);
  });
  const response = await handleRelay(
    chat({ stream: true }),
    env({ UPSTREAMS: JSON.stringify([{ url: dead.url, name: "dead" }, { url: alive.url, name: "alive" }]) }),
  );
  assert.equal(response.status, 200);
  assert.equal(died, 1);
  assert.match(await response.text(), /data: \[DONE\]/);
  assert.equal(response.headers.get("x-edge-upstream"), "alive");
});

test("the caller's bearer is forwarded, a member key overrides it, and neither leaks back", async (t) => {
  const seen = [];
  const echo = await upstream(t, ({ request, response }) => {
    seen.push(request.headers.authorization || null);
    json(response, 200)({});
  });
  const passthrough = await handleRelay(chat({}), env({ UPSTREAMS: JSON.stringify([echo.url]) }));
  assert.equal(passthrough.status, 200);
  const overridden = await handleRelay(chat({}), env({ UPSTREAMS: JSON.stringify([{ url: echo.url, key: "member-key" }]) }));
  assert.equal(overridden.status, 200);
  assert.deepEqual(seen, [`Bearer ${KEY}`, "Bearer member-key"]);
  assert.equal(passthrough.headers.get("authorization"), null);
});

test("upstream transfer headers are stripped from the relayed answer", async (t) => {
  const gzipped = await upstream(t, ({ response }) => {
    response.writeHead(200, { "content-type": "application/json", "content-encoding": "gzip" });
    response.end(zlib.gzipSync("{}"));
  });
  const response = await handleRelay(chat({}), env({ UPSTREAMS: JSON.stringify([gzipped.url]) }));
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("content-encoding"), null);
  assert.equal(await response.text(), "{}");
});

test("/v1/models merges the chain and deduplicates by id", async (t) => {
  const first = await upstream(t, ({ response }) => json(response, 200)({ object: "list", data: [{ id: "a" }, { id: "shared" }] }));
  const second = await upstream(t, ({ response }) =>
    json(response, 200)({ object: "list", data: [{ id: "shared" }, { id: "b" }] }),
  );
  const response = await handleRelay(
    new Request(`${RELAY_ORIGIN}/v1/models`, { headers: { authorization: `Bearer ${KEY}` } }),
    env({ UPSTREAMS: JSON.stringify([first.url, second.url]) }),
  );
  assert.equal(response.status, 200);
  const ids = (await response.json()).data.map((model) => model.id).sort();
  assert.deepEqual(ids, ["a", "b", "shared"]);
});

test("x-edge-target selects a passthrough upstream, and ALLOW_TARGETS=0 refuses it", async (t) => {
  const seen = [];
  const target = await upstream(t, ({ request, response }) => {
    seen.push(request.headers.authorization || null);
    json(response, 200)({ via: "target" });
  });
  const allowed = await handleRelay(
    chat({}, { "x-edge-target": target.origin + "/v1", "x-edge-key": "Bearer sk-attempt" }),
    env({ UPSTREAMS: "" }),
  );
  assert.equal(allowed.status, 200);
  assert.equal((await allowed.json()).via, "target");

  // A dispatcher-chosen target carries its own credential; the relay's PROXY_KEY (the
  // inbound bearer) must never travel upstream, and x-edge-key never leaks back either.
  assert.deepEqual(seen, ["Bearer sk-attempt"]);
  assert.equal(allowed.headers.get("x-edge-key"), null);

  // No attempt credential: the relay sends no authorization at all rather than its own.
  const anonymous = await handleRelay(
    chat({}, { "x-edge-target": target.origin + "/v1" }),
    env({ UPSTREAMS: "" }),
  );
  assert.equal(anonymous.status, 200);
  assert.deepEqual(seen, ["Bearer sk-attempt", null]);

  const refused = await handleRelay(
    chat({}, { "x-edge-target": target.origin + "/v1" }),
    env({ UPSTREAMS: "", ALLOW_TARGETS: "0" }),
  );
  assert.equal(refused.status, 503);
});

test("an empty chain with no target reports what is missing", async () => {
  const response = await handleRelay(chat({}), env({ UPSTREAMS: "" }));
  assert.equal(response.status, 503);
  assert.match((await response.json()).error.message, /UPSTREAMS is empty/);
});
