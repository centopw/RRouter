/**
 * Pure-logic tests for the Free mode egress pool section (#19): the `/api/egress` parser,
 * pool summary, per-member status, usage meters and the connect/deploy form checks.
 *
 * Run with `npm test` from `ui/`.
 */
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  EMPTY_CONNECT_DRAFT,
  EMPTY_DEPLOY_DRAFT,
  EGRESS_ENDPOINTS,
  checkConnectDraft,
  checkDeployDraft,
  deployPlatform,
  egressStatus,
  egressUsage,
  normalizeRelayUrl,
  parseEgressMember,
  parseEgressPool,
  splitPlatforms,
  summarizeEgressPool,
  type EgressMember,
} from "./hooks";

const NOW = 1_800_000_000;

function member(overrides: Partial<EgressMember> = {}): EgressMember {
  return {
    id: "cf-edge-a",
    kind: "worker",
    base_url: "https://edge.example.workers.dev/v1",
    platforms: ["kilo", "ovh"],
    region_hint: "hkg",
    enabled: true,
    trusted: false,
    max_rps: 2,
    max_rpd: 200,
    rps_now: 1,
    rpd_used: 50,
    ok_count: 10,
    fail_count: 1,
    duplicate_bucket: false,
    quarantined_until: null,
    deploy_provider: "cloudflare",
    health: {
      ok: true,
      keys: true,
      checked_at: NOW - 30,
      egress_ip: "2a06:98c0:3600::103",
      colo: "HKG",
      latency_ms: 80,
      last_error: null,
    },
    ...overrides,
  };
}

test("parseEgressMember reads the documented row and nested health/usage", () => {
  const row = parseEgressMember({
    id: "vc-sin",
    kind: "vercel",
    base_url: "https://a.vercel.app/v1",
    platforms: ["kilo"],
    region_hint: "sin",
    max_rps: 2,
    max_rpd: 200,
    usage: { rps: 1, rpd: 42 },
    ok_count: 5,
    fail_count: 2,
    duplicate_bucket: true,
    quarantined_until: NOW + 60,
    deploy: { provider: "vercel" },
    trusted: true,
    health: { ok: true, keys: true, checked_at: NOW, egress: [{ ip: "54.255.235.172", colo: "sin1" }], latency_ms: 90 },
  });
  assert.ok(row);
  assert.equal(row.kind, "vercel");
  assert.deepEqual(row.platforms, ["kilo"]);
  assert.equal(row.rps_now, 1);
  assert.equal(row.rpd_used, 42);
  assert.equal(row.duplicate_bucket, true);
  assert.equal(row.deploy_provider, "vercel");
  assert.equal(row.health.egress_ip, "54.255.235.172");
  assert.equal(row.health.colo, "sin1");
  assert.equal(row.enabled, true);
  assert.equal(row.trusted, true);
  assert.equal(row.health.keys, true);
});

test("parseEgressMember tolerates flat fields and drops rows without id or url", () => {
  const flat = parseEgressMember({
    id: "vps-1",
    url: "http://10.0.0.5:8080/v1",
    platforms: "kilo, ovh",
    egress_ip: "1.2.3.4",
    healthy: false,
    last_error: "timeout",
    enabled: false,
  });
  assert.ok(flat);
  assert.equal(flat.base_url, "http://10.0.0.5:8080/v1");
  assert.equal(flat.kind, "custom");
  assert.deepEqual(flat.platforms, ["kilo", "ovh"]);
  assert.equal(flat.health.ok, false);
  assert.equal(flat.health.last_error, "timeout");
  assert.equal(flat.health.egress_ip, "1.2.3.4");
  assert.equal(flat.max_rps, null);
  assert.equal(flat.enabled, false);
  assert.equal(flat.trusted, false);
  assert.equal(flat.health.keys, false);

  assert.equal(parseEgressMember({ id: "x" }), null);
  assert.equal(parseEgressMember({ base_url: "https://x" }), null);
  assert.equal(parseEgressMember("nope"), null);
});

test("parseEgressPool accepts members / pool / bare array and ignores junk", () => {
  const row = { id: "a", base_url: "https://a/v1" };
  assert.equal(parseEgressPool({ members: [row, 3] }).members.length, 1);
  assert.equal(parseEgressPool({ pool: [row] }).members.length, 1);
  assert.equal(parseEgressPool([row, row]).members.length, 2);
  assert.deepEqual(parseEgressPool(null).members, []);
  assert.deepEqual(parseEgressPool({ ok: true }).members, []);
});

test("summarizeEgressPool counts healthy members and distinct egress IPs", () => {
  const members = [
    member({ id: "a" }),
    member({ id: "b", duplicate_bucket: true }), // same IP as a
    member({ id: "c", health: { ...member().health, egress_ip: "54.236.4.66" } }),
    member({ id: "d", health: { ...member().health, ok: false, egress_ip: "54.151.222.61" } }),
    member({ id: "e", quarantined_until: NOW + 120, health: { ...member().health, egress_ip: "9.9.9.9" } }),
    member({ id: "f", health: { ...member().health, egress_ip: null, ok: null } }),
  ];
  const summary = summarizeEgressPool(members, NOW);
  assert.equal(summary.total, 6);
  assert.equal(summary.healthy, 3);
  assert.equal(summary.distinctIps, 4);
  assert.equal(summary.duplicates, 1);
  assert.equal(summary.quarantined, 1);
  assert.equal(summary.sentence, "6 egresses, 3 healthy, 4 distinct IPs");
});

test("summarizeEgressPool phrases singular and empty pools", () => {
  assert.equal(summarizeEgressPool([], NOW).sentence, "No egresses yet");
  assert.equal(summarizeEgressPool([member()], NOW).sentence, "1 egress, 1 healthy, 1 distinct IP");
});

test("egressStatus ranks off > quarantined > unhealthy > unchecked > duplicate > healthy", () => {
  assert.equal(egressStatus(member({ enabled: false }), NOW).label, "off");
  const quarantined = egressStatus(member({ quarantined_until: NOW + 150 }), NOW);
  assert.equal(quarantined.label, "quarantined");
  assert.equal(quarantined.tone, "warn");
  assert.match(quarantined.detail ?? "", /~3m/);
  // An expired quarantine is back in rotation.
  assert.equal(egressStatus(member({ quarantined_until: NOW - 1 }), NOW).label, "healthy");
  const sick = egressStatus(member({ health: { ...member().health, ok: false, last_error: "429" } }), NOW);
  assert.deepEqual([sick.label, sick.tone, sick.detail], ["unhealthy", "neg", "429"]);
  assert.equal(egressStatus(member({ health: { ...member().health, ok: null } }), NOW).label, "not checked");
  assert.equal(egressStatus(member({ duplicate_bucket: true }), NOW).label, "duplicate bucket");
  assert.deepEqual(egressStatus(member(), NOW), { tone: "pos", label: "healthy", detail: null });
});

test("egressUsage renders a meter only when a cap is known", () => {
  assert.deepEqual(egressUsage(50, 200), { used: 50, max: 200, percent: 25, text: "50 / 200" });
  assert.equal(egressUsage(null, 200).text, "0 / 200");
  assert.equal(egressUsage(null, 200).percent, 0);
  assert.equal(egressUsage(300, 200).percent, 100);
  assert.deepEqual(egressUsage(12, null), { used: 12, max: null, percent: null, text: "12 · no cap" });
  assert.equal(egressUsage(null, null).text, "—");
  assert.equal(egressUsage(1, 0).percent, null);
});

test("splitPlatforms and normalizeRelayUrl clean user input", () => {
  assert.deepEqual(splitPlatforms(" Kilo, ovh  kilo,,openrouter "), ["kilo", "ovh", "openrouter"]);
  assert.deepEqual(splitPlatforms(""), []);
  assert.equal(normalizeRelayUrl("https://edge.example.dev/"), "https://edge.example.dev/v1");
  assert.equal(normalizeRelayUrl(" https://edge.example.dev/v1/ "), "https://edge.example.dev/v1");
  assert.equal(normalizeRelayUrl("   "), "");
});

test("checkConnectDraft validates URL, id and duplicates, then builds the body", () => {
  const existing = [member()];
  assert.equal(checkConnectDraft(EMPTY_CONNECT_DRAFT, existing).problems.base_url, "Enter the relay URL.");
  assert.equal(
    checkConnectDraft({ ...EMPTY_CONNECT_DRAFT, base_url: "ftp://x" }, existing).problems.base_url,
    "Use an http(s):// URL.",
  );
  assert.equal(
    checkConnectDraft({ ...EMPTY_CONNECT_DRAFT, base_url: "https://edge.example.workers.dev" }, existing)
      .problems.base_url,
    "This relay is already in the pool.",
  );
  assert.equal(
    checkConnectDraft({ ...EMPTY_CONNECT_DRAFT, base_url: "https://new.dev", id: "cf-edge-a" }, existing)
      .problems.id,
    "That id is taken.",
  );
  assert.ok(
    checkConnectDraft({ ...EMPTY_CONNECT_DRAFT, base_url: "https://new.dev", id: "bad id!" }, existing)
      .problems.id,
  );

  const ok = checkConnectDraft(
    {
      id: "Deno-1",
      kind: "deno",
      base_url: "https://relay.deno.dev",
      secret: "  sk-relay  ",
      platforms: "kilo, ovh",
      region_hint: "FRA",
    },
    existing,
  );
  assert.deepEqual(ok.problems, {});
  assert.deepEqual(ok.input, {
    id: "deno-1",
    kind: "deno",
    base_url: "https://relay.deno.dev/v1",
    secret: "sk-relay",
    platforms: ["kilo", "ovh"],
    region_hint: "fra",
  });

  // Optional fields stay off the wire when blank.
  const minimal = checkConnectDraft({ ...EMPTY_CONNECT_DRAFT, base_url: "https://relay.example" }, existing);
  assert.deepEqual(minimal.input, { kind: "custom", base_url: "https://relay.example/v1", platforms: [] });
});

test("checkDeployDraft requires a token and a valid project slug", () => {
  assert.ok(checkDeployDraft(EMPTY_DEPLOY_DRAFT).problems.token);
  assert.equal(checkDeployDraft(EMPTY_DEPLOY_DRAFT).input, null);
  assert.ok(checkDeployDraft({ ...EMPTY_DEPLOY_DRAFT, token: "t", project: "Bad_Name" }).problems.project);
  const ok = checkDeployDraft({
    provider: "netlify",
    token: " nfp_123 ",
    project: "RRouter-Edge",
    platforms: "kilo",
    region_hint: "",
  });
  assert.deepEqual(ok.input, {
    provider: "netlify",
    token: "nfp_123",
    project: "rrouter-edge",
    platforms: ["kilo"],
  });
});

test("deploy platforms carry the scope hint each token needs; endpoints are stable", () => {
  assert.match(deployPlatform("cloudflare").tokenHint, /Workers Scripts:Edit/);
  assert.match(deployPlatform("vercel").tokenHint, /vcp_/);
  assert.equal(deployPlatform("netlify").kind, "netlify");
  assert.equal(EGRESS_ENDPOINTS.member("cf/edge a"), "/api/egress/cf%2Fedge%20a");
  assert.equal(EGRESS_ENDPOINTS.list, "/api/egress");
});
