// Shared core of the bundled egress relay (`builtin:edge-worker`).
//
// One Fetch-API-only script, no imports, no dependencies. Each platform adapter in
// `edge/adapters/` is appended to this file by `egress_deploy` before upload, so the
// deployed artifact is always a single file:
//
//   relay.js + adapters/cloudflare.js  -> Cloudflare Workers (module worker)
//   relay.js + adapters/vercel.js      -> Vercel Node function at api/v1/[...path].js
//   relay.js + adapters/netlify.js     -> Netlify Edge Function
//
// What it does: an authenticated, unbuffered, ordered-failover pass-through to an
// OpenAI-compatible upstream chain. It selects no models and rewrites no payload — the
// dispatcher in RRouter owns routing; this process only changes the egress IP.
//
// Invariants that the tests in `edge/relay.test.mjs` pin:
//   * `/health` is open and reports the relay's *own* egress address, so duplicate
//     buckets (two workers in one account share an IPv6) are detectable;
//   * `/v1/*` refuses everything unless `PROXY_KEY` is set and presented;
//   * a 429/5xx or a body that never produced its first byte fails over to the next
//     member, and a non-stream response is only written after its body is complete,
//     so a half-written 200 never reaches the client;
//   * `authorization` is forwarded only when a key exists — Cloudflare's keyless
//     gateway 401s on a placeholder bearer;
//   * the inbound `authorization` header is never leaked back to the caller.

const RELAY_VERSION = "2";
const DEFAULT_ATTEMPT_TIMEOUT_MS = 150_000;
const EGRESS_CACHE_MS = 60_000;
const MAX_CHAIN = 8;
const EGRESS_PROBE_TIMEOUT_MS = 2_500;

/** Headers that must not be forwarded upstream: hop-by-hop, or platform identity. */
const HOP_AND_PLATFORM_HEADERS = new Set([
  "connection",
  "content-length",
  "keep-alive",
  "proxy-connection",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
  "host",
  "cookie",
  "cf-connecting-ip",
  "cf-connecting-ipv6",
  "cf-ipcountry",
  "cf-ray",
  "cf-visitor",
  "x-forwarded-for",
  "x-forwarded-host",
  "x-forwarded-proto",
  "x-real-ip",
  "x-nf-client-connection-ip",
]);

/** Upstream response headers that describe a transfer this relay has already decoded. */
const STRIPPED_RESPONSE_HEADERS = [
  "connection",
  "content-encoding",
  "content-length",
  "keep-alive",
  "set-cookie",
  "transfer-encoding",
];

/** Env is a plain object on Workers/Node, an accessor on Netlify Edge. */
function readEnv(env, name) {
  if (!env) return undefined;
  try {
    if (typeof env.get === "function") {
      const value = env.get(name);
      return value === undefined || value === null ? undefined : String(value);
    }
    const value = env[name];
    return value === undefined || value === null ? undefined : String(value);
  } catch {
    return undefined;
  }
}

function detectRuntime(env) {
  try {
    if (env && typeof env.get === "function") return "netlify-edge";
    if (globalThis.Netlify) return "netlify-edge";
    if (globalThis.Deno) return "deno";
    if (typeof navigator !== "undefined" && /Cloudflare-Workers/i.test(navigator.userAgent || "")) {
      return "cloudflare-workers";
    }
    if (typeof process !== "undefined" && process.env && process.env.VERCEL) return "vercel-node";
    return "unknown";
  } catch {
    return "unknown";
  }
}

/**
 * Parse `UPSTREAMS` into an ordered member list.
 *
 * Accepted forms, because operators write both by hand:
 *   ["https://a.example/v1", {"url": "https://b.example/v1", "key": "sk-…"}]
 *   https://a.example/v1|sk-…|ovh,https://b.example/v1|sk-…|kilo
 *
 * A member's `key`, when present, overrides the caller's bearer for that hop; without
 * one the caller's own key is forwarded (true pass-through).
 */
function parseChain(raw) {
  const text = String(raw || "").trim();
  if (!text) return { entries: [] };
  let parsed;
  try {
    if (text.startsWith("[")) {
      parsed = JSON.parse(text);
      if (!Array.isArray(parsed)) throw new Error("UPSTREAMS must be a JSON array");
    } else {
      parsed = text
        .split(",")
        .map((part) => part.trim())
        .filter(Boolean)
        .map((part) => {
          const [url, key, name] = part.split("|");
          return { url, key, name };
        });
    }
  } catch (error) {
    return { entries: [], error: `UPSTREAMS is not parseable: ${error && error.message}` };
  }
  const entries = [];
  for (const entry of parsed.slice(0, MAX_CHAIN)) {
    const normalized = typeof entry === "string" ? { url: entry } : entry || {};
    const url = String(normalized.url || "").replace(/\/+$/, "");
    if (!url) continue;
    if (!/^https?:\/\//i.test(url)) {
      return { entries: [], error: `UPSTREAMS member ${url} is not an http(s) URL` };
    }
    entries.push({
      url,
      key: normalized.key ? String(normalized.key) : undefined,
      name: normalized.name ? String(normalized.name) : hostOf(url),
    });
  }
  return { entries };
}

function hostOf(url) {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/** `https://x/v1` + `/v1/chat/completions` must not become `https://x/v1/v1/chat/...`. */
function upstreamUrl(base, path) {
  if (base.endsWith("/v1") && path.startsWith("/v1/")) return base + path.slice(3);
  if (base.endsWith("/v1") && path === "/v1") return base;
  return base + path;
}

/** Vercel serves the function at `/api/v1/*`; the wire path is `/v1/*` everywhere. */
function relayPath(pathname) {
  let path = pathname || "/";
  if (path.startsWith("/api/v1")) path = path.slice(4);
  if (path === "/v1/health") path = "/health";
  if (path.length > 1 && path.endsWith("/")) path = path.slice(0, -1);
  return path;
}

/**
 * The members this request may use, in order.
 *
 * A configured `UPSTREAMS` chain is the designed shape: the egress forwards to a fixed,
 * auditable set. `x-edge-target` is the passthrough shape the dispatcher needs when it
 * already selected a provider account and only wants a different source address; it is
 * accepted only while `ALLOW_TARGETS` is not disabled, and only with a bearer secret,
 * because it turns the relay into a general forwarder.
 */
function allowsTargets(env) {
  return !/^(0|false|no|off)$/i.test(String(readEnv(env, "ALLOW_TARGETS") ?? "1"));
}

function resolveChain(request, env) {
  const parsed = parseChain(readEnv(env, "UPSTREAMS"));
  if (parsed.error) return parsed;
  const target = allowsTargets(env) ? String(request.headers.get("x-edge-target") || "").trim() : "";
  if (target) {
    if (!/^https?:\/\//i.test(target)) {
      return { entries: [], error: "x-edge-target is not an http(s) URL" };
    }
    const url = target.replace(/\/+$/, "");
    // `target` marks the member as dispatcher-chosen: its credential arrives in
    // `x-edge-key`, never from the relay's own inbound authorization (which is PROXY_KEY).
    return { entries: [{ url, name: hostOf(url), target: true }] };
  }
  if (!parsed.entries.length) {
    return { entries: [], error: "UPSTREAMS is empty and the request carries no x-edge-target" };
  }
  return parsed;
}

/** `x-edge-key` is `Bearer <key>` from the dispatcher; a bare key is tolerated. */
function requestCredential(request) {
  const raw = String(request.headers.get("x-edge-key") || "").trim();
  if (!raw) return "";
  return bearerOf(raw) || raw;
}

function corsHeaders() {
  return {
    "access-control-allow-origin": "*",
    "access-control-allow-headers": "authorization, content-type, accept",
    "access-control-allow-methods": "GET, POST, OPTIONS",
    "access-control-max-age": "86400",
  };
}

function jsonResponse(status, body, extra) {
  const headers = new Headers({ "content-type": "application/json; charset=utf-8" });
  for (const [name, value] of Object.entries(corsHeaders())) headers.set(name, value);
  for (const [name, value] of Object.entries(extra || {})) headers.set(name, value);
  return new Response(JSON.stringify(body), { status, headers });
}

function errorBody(type, message, extra) {
  return { error: { type, message, ...(extra || {}) } };
}

function bearerOf(value) {
  const header = String(value || "");
  const prefix = header.slice(0, 7).toLowerCase();
  if (prefix !== "bearer ") return "";
  return header.slice(7).trim();
}

/** Length-safe comparison; the secret is short and the timing channel is worthless here,
 * but a constant-time compare costs nothing and this is a public endpoint. */
function sameSecret(a, b) {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let index = 0; index < a.length; index += 1) diff |= a.charCodeAt(index) ^ b.charCodeAt(index);
  return diff === 0;
}

function authorized(request, env) {
  const key = readEnv(env, "PROXY_KEY");
  if (!key) return false;
  return sameSecret(bearerOf(request.headers.get("authorization")), key);
}

// ------------------------------------------------------------------ egress identity

let egressCache = { at: 0, entries: null };

/**
 * The address this relay leaves from, as seen by someone else.
 *
 * Cloudflare's own `/cdn-cgi/trace` is tried first: a subrequest from the Worker is the
 * same phenomenon as the upstreams observe, so no third-party service is in the path.
 * `EGRESS_ECHO` overrides the fallback for other platforms. Failures are reported, never
 * fatal — `/health` staying green while the identity probe is down is deliberate, the
 * caller distinguishes `ok` from `egress: []`.
 */
async function probeEgress(request, env) {
  const candidates = [];
  try {
    candidates.push(new URL(request.url).origin + "/cdn-cgi/trace");
  } catch {
    // A malformed request URL is the platform's problem, not ours.
  }
  const echo = readEnv(env, "EGRESS_ECHO");
  if (echo) candidates.push(echo);
  candidates.push("https://api.ipify.org?format=json");

  let lastError = "egress probe failed";
  for (const candidate of candidates) {
    try {
      const response = await fetch(candidate, {
        headers: { accept: "text/plain, application/json" },
        signal: AbortSignal.timeout(EGRESS_PROBE_TIMEOUT_MS),
      });
      if (!response.ok) {
        lastError = `${candidate} answered ${response.status}`;
        continue;
      }
      const entries = parseEgressBody(await response.text());
      if (entries.length) return { entries };
      lastError = `${candidate} reported no address`;
    } catch (error) {
      lastError = `${candidate}: ${(error && error.message) || error}`;
    }
  }
  return { entries: [], error: lastError };
}

function parseEgressBody(text) {
  const trimmed = String(text || "").trim();
  if (!trimmed) return [];
  if (trimmed.startsWith("{")) {
    try {
      const body = JSON.parse(trimmed);
      const ip = typeof body.ip === "string" ? body.ip : typeof body.address === "string" ? body.address : "";
      if (!ip) return [];
      const entry = { ip };
      if (typeof body.colo === "string" && body.colo) entry.colo = body.colo;
      return [entry];
    } catch {
      return [];
    }
  }
  const fields = {};
  for (const line of trimmed.split("\n")) {
    const index = line.indexOf("=");
    if (index > 0) fields[line.slice(0, index).trim()] = line.slice(index + 1).trim();
  }
  if (!fields.ip) return [];
  const entry = { ip: fields.ip };
  if (fields.colo) entry.colo = fields.colo;
  return [entry];
}

async function reportedEgress(request, env) {
  const now = Date.now();
  if (egressCache.entries && now - egressCache.at < EGRESS_CACHE_MS) return egressCache;
  const result = await probeEgress(request, env);
  egressCache = { at: now, ...result };
  return egressCache;
}

// ------------------------------------------------------------------ transfer

function forwardHeaders(request, member) {
  const headers = new Headers();
  for (const [name, value] of request.headers) {
    const lower = name.toLowerCase();
    if (HOP_AND_PLATFORM_HEADERS.has(lower)) continue;
    if (lower === "authorization" || lower === "accept-encoding") continue;
    if (lower.startsWith("x-vercel-") || lower.startsWith("x-nf-") || lower.startsWith("x-edge-")) continue;
    headers.set(name, value);
  }
  headers.set("accept-encoding", "identity");
  // `member.key` is the operator's fixed chain override. A dispatcher-chosen member
  // carries this attempt's credential in `x-edge-key`; the inbound authorization is the
  // relay's own PROXY_KEY and must never travel upstream. A plain chain member keeps the
  // pass-through behaviour: the caller's key is forwarded.
  const key =
    member.key ||
    (member.target
      ? requestCredential(request)
      : bearerOf(request.headers.get("authorization")));
  // Absent, not "none": Cloudflare's keyless gateway 401s on any placeholder bearer.
  if (key) headers.set("authorization", `Bearer ${key}`);
  return headers;
}

function relayHeaders(upstream, member, trail, startedAt) {
  const headers = new Headers(upstream.headers);
  for (const name of STRIPPED_RESPONSE_HEADERS) headers.delete(name);
  for (const [name, value] of Object.entries(corsHeaders())) headers.set(name, value);
  headers.set("x-edge-upstream", member.name || hostOf(member.url));
  headers.set("x-edge-ms", String(Date.now() - startedAt));
  headers.set("x-edge-trail", JSON.stringify(trail));
  headers.set("x-edge-version", RELAY_VERSION);
  return headers;
}

/** Re-yield the gated first chunk, then pass the rest through without buffering it. */
function restOfStream(first, reader) {
  return new ReadableStream({
    start(controller) {
      controller.enqueue(first);
    },
    async pull(controller) {
      const chunk = await reader.read();
      if (chunk.done) controller.close();
      else controller.enqueue(chunk.value);
    },
    cancel(reason) {
      return reader.cancel(reason).catch(() => {});
    },
  });
}

async function withAttemptTimeout(timeoutMs, work) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    return await work(controller.signal);
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Ordered failover over the chain.
 *
 * Failover happens only before the client has a status line: a network error, 429, 5xx,
 * or a body that fails before its first byte. A 4xx that is not a throttle is the
 * client's answer and is returned as-is; rewriting it into another attempt would spend
 * a second member on a request that cannot succeed.
 */
async function passThrough(request, env, chain, path, search) {
  const startedAt = Date.now();
  const timeoutMs = Number(readEnv(env, "ATTEMPT_TIMEOUT_MS")) || DEFAULT_ATTEMPT_TIMEOUT_MS;
  const method = request.method || "GET";
  const payload = method === "GET" || method === "HEAD" ? undefined : await request.arrayBuffer();
  let streaming = false;
  const contentType = String(request.headers.get("content-type") || "").toLowerCase();
  if (payload && contentType.includes("json")) {
    try {
      streaming = JSON.parse(new TextDecoder().decode(payload)).stream === true;
    } catch {
      streaming = false;
    }
  }

  const trail = [];
  for (const member of chain) {
    const attemptAt = Date.now();
    const target = upstreamUrl(member.url, path) + (search || "");
    let response;
    try {
      response = await withAttemptTimeout(timeoutMs, (signal) =>
        fetch(target, {
          method,
          headers: forwardHeaders(request, member),
          body: payload,
          redirect: "manual",
          signal,
        }),
      );
    } catch (error) {
      const message = error && error.name === "AbortError" ? `timed out after ${timeoutMs} ms` : String((error && error.message) || error);
      trail.push({ url: member.url, status: 0, ms: Date.now() - attemptAt, error: message });
      continue;
    }

    const status = response.status;
    if (status === 429 || status >= 500) {
      const detail = truncate(await safeText(response));
      trail.push({ url: member.url, status, ms: Date.now() - attemptAt, error: detail || `upstream ${status}` });
      continue;
    }
    if (!response.ok) {
      return new Response(await response.arrayBuffer(), {
        status,
        headers: relayHeaders(response, member, trail, startedAt),
      });
    }

    if (!response.body) {
      return new Response(null, { status, headers: relayHeaders(response, member, trail, startedAt) });
    }

    if (streaming) {
      // First-byte gate: the status line is only written once the upstream has actually
      // produced bytes, so a member that died mid-flight cannot become a half-written 200.
      try {
        const reader = response.body.getReader();
        const first = await reader.read();
        if (first.done) {
          trail.push({ url: member.url, status, ms: Date.now() - attemptAt, error: "upstream ended before the first byte" });
          continue;
        }
        return new Response(restOfStream(first.value, reader), { status, headers: relayHeaders(response, member, trail, startedAt) });
      } catch (error) {
        const message = String((error && error.message) || error);
        trail.push({ url: member.url, status, ms: Date.now() - attemptAt, error: message });
        continue;
      }
    }

    // Non-stream: the body is small (one JSON document) and buffering is the only way to
    // know it is complete before any client sees a 200.
    try {
      const body = await response.arrayBuffer();
      return new Response(body, { status, headers: relayHeaders(response, member, trail, startedAt) });
    } catch (error) {
      trail.push({ url: member.url, status, ms: Date.now() - attemptAt, error: String((error && error.message) || error) });
      continue;
    }
  }

  return jsonResponse(502, errorBody("edge_relay_unavailable", "every upstream member failed", { trail }), {
    "x-edge-trail": JSON.stringify(trail),
  });
}

async function safeText(response) {
  try {
    return await response.text();
  } catch {
    return "";
  }
}

function truncate(text) {
  const value = String(text || "");
  return value.length > 300 ? value.slice(0, 300) + "…" : value;
}

/** Union of every member's `/v1/models`, deduplicated by id, first member wins. */
async function mergedModels(request, chain) {
  const startedAt = Date.now();
  const trail = [];
  const seen = new Map();
  const timeoutMs = DEFAULT_ATTEMPT_TIMEOUT_MS;
  for (const member of chain) {
    const attemptAt = Date.now();
    try {
      const response = await withAttemptTimeout(timeoutMs, (signal) =>
        fetch(upstreamUrl(member.url, "/v1/models"), { headers: forwardHeaders(request, member), signal }),
      );
      if (!response.ok) {
        trail.push({ url: member.url, status: response.status, ms: Date.now() - attemptAt, error: await safeText(response) });
        continue;
      }
      const body = JSON.parse(await response.text());
      const data = Array.isArray(body.data) ? body.data : [];
      for (const model of data) {
        const id = model && model.id;
        if (typeof id === "string" && !seen.has(id)) seen.set(id, model);
      }
      trail.push({ url: member.url, status: response.status, ms: Date.now() - attemptAt });
    } catch (error) {
      trail.push({ url: member.url, status: 0, ms: Date.now() - attemptAt, error: String((error && error.message) || error) });
    }
  }
  if (!seen.size) {
    return jsonResponse(502, errorBody("edge_relay_unavailable", "no member listed models", { trail }), {
      "x-edge-trail": JSON.stringify(trail),
    });
  }
  return jsonResponse(200, { object: "list", data: Array.from(seen.values()) }, {
    "x-edge-ms": String(Date.now() - startedAt),
    "x-edge-trail": JSON.stringify(trail),
    "x-edge-version": RELAY_VERSION,
  });
}

// ------------------------------------------------------------------ entry

async function handleRelay(request, env) {
  const url = new URL(request.url);
  const path = relayPath(url.pathname);
  const runtime = detectRuntime(env);

  if (request.method === "OPTIONS") return new Response(null, { status: 204, headers: corsHeaders() });

  if (path === "/health" || path === "/") {
    const chain = parseChain(readEnv(env, "UPSTREAMS"));
    const egress = await reportedEgress(request, env);
    return jsonResponse(200, {
      ok: true,
      runtime,
      version: RELAY_VERSION,
      configured: Boolean(readEnv(env, "PROXY_KEY")),
      upstreams: chain.entries.length,
      chain: chain.entries.map((member) => member.name || hostOf(member.url)),
      // Both capabilities come from the same switch: a relay pinned to UPSTREAMS refuses
      // x-edge-target, so it cannot honour x-edge-key either and must not claim it.
      targets: allowsTargets(env),
      keys: allowsTargets(env),
      egress: egress.entries || [],
      ...(egress.error ? { egress_error: egress.error } : {}),
      ...(chain.error ? { chain_error: chain.error } : {}),
    });
  }

  if (!path.startsWith("/v1")) {
    return jsonResponse(404, errorBody("edge_relay_not_found", `no route ${request.method} ${path}`, { runtime }));
  }

  if (!readEnv(env, "PROXY_KEY")) {
    return jsonResponse(503, errorBody("edge_relay_unconfigured", "PROXY_KEY is not set on this relay"));
  }
  if (!authorized(request, env)) {
    return jsonResponse(401, errorBody("edge_relay_unauthorized", "missing or invalid bearer token"));
  }

  const chain = resolveChain(request, env);
  if (chain.error) return jsonResponse(503, errorBody("edge_relay_unconfigured", chain.error));

  if (path === "/v1/models" && request.method === "GET") return mergedModels(request, chain.entries);
  return passThrough(request, env, chain.entries, path, url.search);
}

// The adapters appended after this file call `handleRelay` in the same module scope.
// `globalThis` exposure lets a bundler that keeps files separate still reach it.
globalThis.__rrouterEdgeRelay = { handleRelay, version: RELAY_VERSION };
