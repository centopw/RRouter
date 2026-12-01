/**
 * React Query hooks for the redesigned Free mode surface.
 *
 * Lives under `ui/src/pages/free-mode/` while sharing `qk.freeMode` with `lib/queries.ts`
 * so Advanced import/discover/teardown mutations keep the cache in sync automatically.
 */
import { useCallback, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ApiError, api } from "../../lib/api";
import {
  patchFreeMode,
  patchFreeModeModel,
  probeAllFreeModels,
  probeFreeModel,
  refreshFreeMode,
  type FreeModePatch,
  type FreeModeState,
} from "../../lib/free-mode";
import { qk } from "../../lib/queries";
import {
  applyProbeAllToState,
  applyProbeSingleToState,
  applyToggleToState,
  modelKey,
} from "./model";

/** Toggle pool (`enabled`) or automatic fallback (`fallback_on_quota`). */
export function usePatchFreeMode() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (patch: FreeModePatch) => patchFreeMode(patch),
    onSuccess: (next) => {
      client.setQueryData<FreeModeState>(qk.freeMode, next);
    },
  });
}

/** Enable/disable one free model with per-row busy tracking and immediate cache update. */
export function useToggleFreeModel() {
  const client = useQueryClient();
  const [pendingKeys, setPendingKeys] = useState<Set<string>>(() => new Set());

  const mutation = useMutation({
    mutationFn: (input: { provider: string; model: string; enabled: boolean }) =>
      patchFreeModeModel(input),
    onMutate: (input) => {
      const key = modelKey(input);
      setPendingKeys((prev) => new Set(prev).add(key));
      return { key };
    },
    onSuccess: (result) => {
      client.setQueryData<FreeModeState>(qk.freeMode, (prev) =>
        prev ? applyToggleToState(prev, result) : prev,
      );
    },
    onSettled: (_data, _error, _vars, ctx) => {
      if (ctx) {
        setPendingKeys((prev) => {
          const next = new Set(prev);
          next.delete(ctx.key);
          return next;
        });
      }
      void client.invalidateQueries({ queryKey: qk.freeMode });
    },
  });

  const isRowPending = useCallback(
    (provider: string, model: string) => pendingKeys.has(modelKey({ provider, model })),
    [pendingKeys],
  );

  return { ...mutation, isRowPending };
}

/**
 * Probe one free model inline ("Try"). Supports testing several rows independently
 * without blocking unrelated rows.
 */
export function useProbeFreeModel() {
  const client = useQueryClient();
  const [probingKeys, setProbingKeys] = useState<Set<string>>(() => new Set());
  const [rowErrors, setRowErrors] = useState<Record<string, string>>({});

  const probe = useCallback(
    async (input: { provider: string; model: string }) => {
      const key = modelKey(input);
      setProbingKeys((prev) => new Set(prev).add(key));
      setRowErrors((prev) => {
        if (!(key in prev)) return prev;
        const next = { ...prev };
        delete next[key];
        return next;
      });
      try {
        const result = await probeFreeModel(input);
        client.setQueryData<FreeModeState>(qk.freeMode, (prev) =>
          prev ? applyProbeSingleToState(prev, result) : prev,
        );
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        setRowErrors((prev) => ({ ...prev, [key]: message }));
      } finally {
        setProbingKeys((prev) => {
          const next = new Set(prev);
          next.delete(key);
          return next;
        });
      }
    },
    [client],
  );

  const isRowProbing = useCallback(
    (provider: string, model: string) => probingKeys.has(modelKey({ provider, model })),
    [probingKeys],
  );

  const errorForRow = useCallback(
    (provider: string, model: string): string | null =>
      rowErrors[modelKey({ provider, model })] ?? null,
    [rowErrors],
  );

  return { probe, isRowProbing, errorForRow };
}

/**
 * Refresh button behavior:
 *   - When the pool is off: re-fetches public catalogs (`GET /api/free-mode?refresh=true`)
 *     without running live probes.
 *   - When the pool is on: refreshes catalogs and re-probes every enabled usable model
 *     (`POST /api/free-mode/probe { all: true, refresh_catalogs: true }`), then reloads state.
 */
export function useRefreshFreeMode() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: async (poolEnabled: boolean) => {
      if (!poolEnabled) {
        const state = await refreshFreeMode();
        client.setQueryData<FreeModeState>(qk.freeMode, state);
        return;
      }
      const result = await probeAllFreeModels({ refreshCatalogs: true });
      client.setQueryData<FreeModeState>(qk.freeMode, (prev) =>
        prev ? applyProbeAllToState(prev, result) : prev,
      );
      await client.invalidateQueries({ queryKey: qk.freeMode });
    },
  });
}

// ================================================================ Egress pool (#19)
//
// Data layer for the Free mode "Egress pool" section: wire types, a defensive parser,
// the `/api/egress*` client, pure view helpers, and the React Query hooks. Everything
// above `useEgressPool` is pure so `egress.test.ts` can exercise it without network/DOM.

/** Where a pool member runs. Deploy-capable kinds are the ones RRouter can push to. */
export type EgressKind = "worker" | "vercel" | "netlify" | "deno" | "vps" | "custom";
export const EGRESS_KINDS: readonly EgressKind[] = [
  "worker",
  "vercel",
  "netlify",
  "deno",
  "vps",
  "custom",
];

/** Platforms `POST /api/egress/deploy` can create a relay on. */
export type EgressDeployPlatform = "cloudflare" | "vercel" | "netlify";
export const EGRESS_DEPLOY_PLATFORMS: ReadonlyArray<{
  id: EgressDeployPlatform;
  label: string;
  kind: EgressKind;
  tokenHint: string;
  tokenPlaceholder: string;
}> = [
  {
    id: "cloudflare",
    label: "Cloudflare Workers",
    kind: "worker",
    tokenHint: "API token with Workers Scripts:Edit. Free plan: 100k requests/day per account.",
    tokenPlaceholder: "Cloudflare API token",
  },
  {
    id: "vercel",
    label: "Vercel",
    kind: "vercel",
    tokenHint: "Account token (vcp_…). Hobby is non-commercial; 1M invocations/month.",
    tokenPlaceholder: "vcp_…",
  },
  {
    id: "netlify",
    label: "Netlify",
    kind: "netlify",
    tokenHint: "Personal access token. Free plan is credit-metered (15 credits per deploy).",
    tokenPlaceholder: "Netlify personal access token",
  },
];

export function deployPlatform(id: EgressDeployPlatform): (typeof EGRESS_DEPLOY_PLATFORMS)[number] {
  return EGRESS_DEPLOY_PLATFORMS.find((entry) => entry.id === id) ?? EGRESS_DEPLOY_PLATFORMS[0]!;
}

export type EgressHealth = {
  ok: boolean | null;
  keys: boolean;
  /** Unix seconds of the last health probe; `null` = never probed. */
  checked_at: number | null;
  /** IP the relay reported from its own `/health` — the real quota bucket. */
  egress_ip: string | null;
  colo: string | null;
  latency_ms: number | null;
  last_error: string | null;
};

export type EgressMember = {
  id: string;
  kind: EgressKind | string;
  base_url: string;
  platforms: string[];
  region_hint: string | null;
  enabled: boolean;
  trusted: boolean;
  /** Learned/seeded per-egress ceilings, enforced client-side. `null` = no cap. */
  max_rps: number | null;
  max_rpd: number | null;
  /** Current usage against those ceilings. */
  rps_now: number | null;
  rpd_used: number | null;
  ok_count: number;
  fail_count: number;
  /** Shares an egress IP with an earlier member, so it adds no new capacity. */
  duplicate_bucket: boolean;
  /** Unix seconds the breaker keeps this member out of rotation until; `null` = in rotation. */
  quarantined_until: number | null;
  /** Deploy origin when RRouter created the relay (`cloudflare` | `vercel` | `netlify`). */
  deploy_provider: string | null;
  health: EgressHealth;
};

export type EgressPool = {
  members: EgressMember[];
};

export type EgressConnectInput = {
  id?: string;
  kind: EgressKind;
  base_url: string;
  secret?: string;
  platforms: string[];
  region_hint?: string;
};

export type EgressDeployInput = {
  provider: EgressDeployPlatform;
  token: string;
  project?: string;
  platforms: string[];
  region_hint?: string;
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function str(value: unknown): string | null {
  return typeof value === "string" && value.trim() !== "" ? value : null;
}

function num(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function strList(value: unknown): string[] {
  if (Array.isArray(value)) return value.filter((entry): entry is string => typeof entry === "string");
  if (typeof value === "string") return splitPlatforms(value);
  return [];
}

function parseHealth(raw: Record<string, unknown>): EgressHealth {
  const health = isRecord(raw.health) ? raw.health : {};
  // `/health` reports `egress: [{ip, colo}]`; the gateway may flatten it to `egress_ip`.
  const firstEgress =
    Array.isArray(health.egress) && isRecord(health.egress[0]) ? health.egress[0] : {};
  const ok =
    typeof health.ok === "boolean" ? health.ok : typeof raw.healthy === "boolean" ? raw.healthy : null;
  return {
    ok,
    keys: health.keys === true,
    checked_at: num(health.checked_at) ?? num(raw.last_checked_at) ?? null,
    egress_ip: str(health.egress_ip) ?? str(raw.egress_ip) ?? str(firstEgress.ip),
    colo: str(health.colo) ?? str(raw.colo) ?? str(firstEgress.colo),
    latency_ms: num(health.latency_ms) ?? num(raw.latency_ms),
    last_error: str(health.last_error) ?? str(health.error) ?? str(raw.last_error),
  };
}

/** One pool member from the wire. Unknown/missing fields degrade, never throw. */
export function parseEgressMember(raw: unknown): EgressMember | null {
  if (!isRecord(raw)) return null;
  const id = str(raw.id);
  const baseUrl = str(raw.base_url) ?? str(raw.url);
  if (!id || !baseUrl) return null;
  const usage = isRecord(raw.usage) ? raw.usage : {};
  const deploy = isRecord(raw.deploy) ? raw.deploy : {};
  return {
    id,
    kind: str(raw.kind) ?? "custom",
    base_url: baseUrl,
    platforms: strList(raw.platforms),
    region_hint: str(raw.region_hint),
    enabled: raw.enabled !== false,
    trusted: raw.trusted === true,
    max_rps: num(raw.max_rps),
    max_rpd: num(raw.max_rpd),
    rps_now: num(usage.rps) ?? num(raw.rps_now),
    rpd_used: num(usage.rpd) ?? num(usage.today) ?? num(raw.rpd_used),
    ok_count: num(raw.ok_count) ?? num(raw.ok) ?? 0,
    fail_count: num(raw.fail_count) ?? num(raw.fail) ?? 0,
    duplicate_bucket: raw.duplicate_bucket === true,
    quarantined_until: num(raw.quarantined_until),
    deploy_provider: str(deploy.provider) ?? str(raw.deploy_provider),
    health: parseHealth(raw),
  };
}

/** `GET /api/egress` body: `{ members: [...] }`, `{ pool: [...] }`, or a bare array. */
export function parseEgressPool(raw: unknown): EgressPool {
  const list = Array.isArray(raw)
    ? raw
    : isRecord(raw)
      ? Array.isArray(raw.members)
        ? raw.members
        : Array.isArray(raw.pool)
          ? raw.pool
          : Array.isArray(raw.egress)
            ? raw.egress
            : []
      : [];
  return {
    members: list.map(parseEgressMember).filter((row): row is EgressMember => row !== null),
  };
}

/** "kilo, ovh  openrouter" → ["kilo", "ovh", "openrouter"], deduped, lower-cased. */
export function splitPlatforms(text: string): string[] {
  const seen = new Set<string>();
  for (const part of text.split(/[\s,]+/)) {
    const value = part.trim().toLowerCase();
    if (value) seen.add(value);
  }
  return [...seen];
}

export function isQuarantined(member: EgressMember, nowSecs = Date.now() / 1000): boolean {
  return member.quarantined_until !== null && member.quarantined_until > nowSecs;
}

export type EgressStatus = {
  tone: "pos" | "warn" | "neg" | "muted";
  label: string;
  detail: string | null;
};

/** One status line per member, most actionable state first. */
export function egressStatus(member: EgressMember, nowSecs = Date.now() / 1000): EgressStatus {
  if (!member.enabled) return { tone: "muted", label: "off", detail: null };
  if (isQuarantined(member, nowSecs)) {
    const left = Math.max(1, Math.ceil(((member.quarantined_until ?? 0) - nowSecs) / 60));
    return {
      tone: "warn",
      label: "quarantined",
      detail: `Skipped for ~${left}m after repeated failures.${member.health.last_error ? ` ${member.health.last_error}` : ""}`,
    };
  }
  if (member.health.ok === false) {
    return { tone: "neg", label: "unhealthy", detail: member.health.last_error };
  }
  if (member.health.ok === null) {
    return { tone: "muted", label: "not checked", detail: "Refresh to probe /health." };
  }
  if (member.duplicate_bucket) {
    return {
      tone: "warn",
      label: "duplicate bucket",
      detail: "Same egress IP as another member — adds no new free-tier capacity.",
    };
  }
  return { tone: "pos", label: "healthy", detail: null };
}

export type EgressSummary = {
  total: number;
  healthy: number;
  distinctIps: number;
  duplicates: number;
  quarantined: number;
  /** "6 egresses, 5 healthy, 4 distinct IPs" */
  sentence: string;
};

export function summarizeEgressPool(
  members: EgressMember[],
  nowSecs = Date.now() / 1000,
): EgressSummary {
  const ips = new Set<string>();
  let healthy = 0;
  let duplicates = 0;
  let quarantined = 0;
  for (const member of members) {
    if (member.health.egress_ip) ips.add(member.health.egress_ip);
    if (member.duplicate_bucket) duplicates += 1;
    const out = isQuarantined(member, nowSecs);
    if (out) quarantined += 1;
    if (member.enabled && !out && member.health.ok === true) healthy += 1;
  }
  const total = members.length;
  const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;
  const sentence =
    total === 0
      ? "No egresses yet"
      : `${plural(total, "egress", "egresses")}, ${healthy} healthy, ${plural(ips.size, "distinct IP", "distinct IPs")}`;
  return { total, healthy, distinctIps: ips.size, duplicates, quarantined, sentence };
}

export type EgressUsage = {
  used: number | null;
  max: number | null;
  /** 0–100 when a positive cap is known (missing usage counts as 0), else `null` (no bar). */
  percent: number | null;
  text: string;
};

/** "3 / 200" with a percentage for the meter; "—" or "12 · no cap" when a side is unknown. */
export function egressUsage(used: number | null, max: number | null): EgressUsage {
  const percent =
    max !== null && max > 0 ? Math.min(100, Math.max(0, ((used ?? 0) / max) * 100)) : null;
  const text =
    max === null
      ? used === null
        ? "—"
        : `${used} · no cap`
      : `${used ?? 0} / ${max}`;
  return { used, max, percent, text };
}

export type ConnectDraft = {
  id: string;
  kind: EgressKind;
  base_url: string;
  secret: string;
  platforms: string;
  region_hint: string;
};

export const EMPTY_CONNECT_DRAFT: ConnectDraft = {
  id: "",
  kind: "custom",
  base_url: "",
  secret: "",
  platforms: "",
  region_hint: "",
};

export type DraftCheck<T> = { problems: Partial<Record<string, string>>; input: T | null };

/** Normalise a relay URL to its OpenAI base (`…/v1`), trimming trailing slashes. */
export function normalizeRelayUrl(text: string): string {
  const trimmed = text.trim().replace(/\/+$/, "");
  if (!trimmed) return "";
  return /\/v1$/i.test(trimmed) ? trimmed : `${trimmed}/v1`;
}

function isHttpUrl(text: string): boolean {
  try {
    const url = new URL(text);
    return url.protocol === "https:" || url.protocol === "http:";
  } catch {
    return false;
  }
}

const EGRESS_ID = /^[a-z0-9][a-z0-9._-]{0,62}$/;

export function checkConnectDraft(
  draft: ConnectDraft,
  existing: EgressMember[],
): DraftCheck<EgressConnectInput> {
  const problems: Partial<Record<string, string>> = {};
  const baseUrl = normalizeRelayUrl(draft.base_url);
  if (!baseUrl) problems.base_url = "Enter the relay URL.";
  else if (!isHttpUrl(baseUrl)) problems.base_url = "Use an http(s):// URL.";
  else if (existing.some((row) => row.base_url.replace(/\/+$/, "") === baseUrl))
    problems.base_url = "This relay is already in the pool.";
  const id = draft.id.trim().toLowerCase();
  if (id && !EGRESS_ID.test(id))
    problems.id = "Lowercase letters, digits, dot, dash or underscore.";
  else if (id && existing.some((row) => row.id === id)) problems.id = "That id is taken.";
  if (Object.keys(problems).length > 0) return { problems, input: null };
  const input: EgressConnectInput = {
    kind: draft.kind,
    base_url: baseUrl,
    platforms: splitPlatforms(draft.platforms),
  };
  if (id) input.id = id;
  if (draft.secret.trim()) input.secret = draft.secret.trim();
  if (draft.region_hint.trim()) input.region_hint = draft.region_hint.trim().toLowerCase();
  return { problems, input };
}

export type DeployDraft = {
  provider: EgressDeployPlatform;
  token: string;
  project: string;
  platforms: string;
  region_hint: string;
};

export const EMPTY_DEPLOY_DRAFT: DeployDraft = {
  provider: "cloudflare",
  token: "",
  project: "",
  platforms: "",
  region_hint: "",
};

export function checkDeployDraft(draft: DeployDraft): DraftCheck<EgressDeployInput> {
  const problems: Partial<Record<string, string>> = {};
  if (!draft.token.trim()) problems.token = "Paste a platform token; it is stored encrypted.";
  const project = draft.project.trim().toLowerCase();
  if (project && !/^[a-z0-9][a-z0-9-]{0,62}$/.test(project))
    problems.project = "Lowercase letters, digits and dashes.";
  if (Object.keys(problems).length > 0) return { problems, input: null };
  const input: EgressDeployInput = {
    provider: draft.provider,
    token: draft.token.trim(),
    platforms: splitPlatforms(draft.platforms),
  };
  if (project) input.project = project;
  if (draft.region_hint.trim()) input.region_hint = draft.region_hint.trim().toLowerCase();
  return { problems, input };
}

// ---------------------------------------------------------------- egress API

export const EGRESS_ENDPOINTS = {
  list: "/api/egress",
  onboard: "/api/egress/onboard",
  deploy: "/api/egress/deploy",
  health: "/api/egress/health",
  member: (id: string) => `/api/egress/${encodeURIComponent(id)}`,
} as const;

export async function getEgressPool(): Promise<EgressPool> {
  return parseEgressPool(await api.get<unknown>(EGRESS_ENDPOINTS.list));
}

export function connectEgress(input: EgressConnectInput): Promise<unknown> {
  return api.post<unknown>(EGRESS_ENDPOINTS.onboard, input);
}

export function deployEgress(input: EgressDeployInput): Promise<unknown> {
  return api.post<unknown>(EGRESS_ENDPOINTS.deploy, input);
}

/** Re-probe `/health` on every member, or one when `id` is given. */
export function checkEgressHealth(id?: string): Promise<unknown> {
  return api.post<unknown>(EGRESS_ENDPOINTS.health, id ? { id } : {});
}

export function removeEgress(id: string): Promise<unknown> {
  return api.del<unknown>(EGRESS_ENDPOINTS.member(id));
}

export function setEgressTrust({ id, trusted }: { id: string; trusted: boolean }): Promise<unknown> {
  return api.patch<unknown>(EGRESS_ENDPOINTS.member(id), { trusted });
}

/** A gateway built before the egress pool answers 404/405 on `/api/egress`. */
export function egressUnavailable(error: unknown): boolean {
  return error instanceof ApiError && (error.status === 404 || error.status === 405);
}

// ---------------------------------------------------------------- egress hooks

export const egressKey = ["egress"] as const;

export function useEgressPool() {
  return useQuery({
    queryKey: egressKey,
    queryFn: getEgressPool,
    retry: (count, error) => !egressUnavailable(error) && count < 2,
  });
}

function useEgressMutation<TInput>(fn: (input: TInput) => Promise<unknown>) {
  const client = useQueryClient();
  return useMutation({
    mutationFn: fn,
    onSettled: () => {
      void client.invalidateQueries({ queryKey: egressKey });
    },
  });
}

export function useConnectEgress() {
  return useEgressMutation(connectEgress);
}

export function useDeployEgress() {
  return useEgressMutation(deployEgress);
}

export function useRemoveEgress() {
  return useEgressMutation(removeEgress);
}

export function useSetEgressTrust() {
  return useEgressMutation(setEgressTrust);
}

/** Refresh: probe health (all, or one row) then reload the pool. Tracks busy rows. */
export function useCheckEgressHealth() {
  const client = useQueryClient();
  const [busy, setBusy] = useState<Set<string>>(() => new Set());
  const mutation = useMutation({
    mutationFn: (id: string | undefined) => checkEgressHealth(id),
    onMutate: (id) => {
      const key = id ?? "*";
      setBusy((prev) => new Set(prev).add(key));
      return { key };
    },
    onSettled: (_data, _error, _id, ctx) => {
      if (ctx) {
        setBusy((prev) => {
          const next = new Set(prev);
          next.delete(ctx.key);
          return next;
        });
      }
      void client.invalidateQueries({ queryKey: egressKey });
    },
  });
  const isChecking = useCallback((id?: string) => busy.has(id ?? "*") || busy.has("*"), [busy]);
  return { ...mutation, isChecking };
}
