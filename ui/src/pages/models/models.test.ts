import assert from "node:assert/strict";
import { test } from "node:test";
import type { Capabilities, Combo, Model, ModelProvider } from "../../lib/api.ts";
import {
  ALL,
  countActiveFilters,
  isDefaultStatusSet,
  presetOptionLabel,
  summarizeModelKpis,
  type StatusKey,
} from "./params.ts";
import { cacheText, dollars, isFree, priceText, rangeText, tierText } from "./price.ts";
import {
  codeRef,
  providerCodeOf,
  providerDisplayOf,
  providerLabelMap,
  providerOptionLabel,
  refWithCode,
  spellingsWithCode,
} from "./provider-labels.ts";
import {
  cadenceLabel,
  elapsedLabel,
  fetchAllToast,
  fetchOneToast,
  listableProviders,
  syncPill,
  type FetchAllSummary,
} from "./sync-state.ts";
import {
  comboBlocked,
  comboCapabilitySplit,
  comboIsFree,
  comboPriceText,
  emptyStateKind,
  nameDetail,
  qualifiedTokenRange,
  matchesTraits,
  rowIsAvailable,
  rowIsFree,
  rowsFor,
  summarizeRows,
  type ComboAggregate,
} from "./unified-rows.ts";

const EMPTY_CAPS: Capabilities = {
  vision: false,
  pdf: false,
  audio_input: false,
  video_input: false,
  image_output: false,
  audio_output: false,
  tools: false,
  reasoning: false,
  search: false,
};

function makeModel(overrides: Partial<Model> & { ref: string; provider: string; id: string }): Model {
  return {
    code: overrides.provider,
    display: overrides.id,
    context: 200_000,
    max_output: 16_384,
    capabilities: { ...EMPTY_CAPS, tools: true },
    cost: { input: 3, output: 15 },
    source: "catalog",
    enabled: true,
    available: true,
    deprecated: false,
    ...overrides,
  };
}

function makeProvider(
  overrides: Partial<ModelProvider> & { id: string; display: string; code: string },
): ModelProvider {
  return {
    kind: "api_key",
    has_connection: true,
    scope: "global",
    listed: true,
    requires_base_url_override: false,
    base_url_example: null,
    ...overrides,
  };
}

test("provider labels keep an operator-defined provider's name and code, defaulting to its id", () => {
  const labels = providerLabelMap([
    makeProvider({ id: "acme-gateway", display: "Acme Gateway", code: "acme", custom: true }),
    makeProvider({ id: "openai", display: "OpenAI", code: "oai" }),
    makeProvider({ id: "bare", display: "", code: "" }),
  ]);

  assert.equal(providerDisplayOf(labels, "acme-gateway"), "Acme Gateway");
  assert.equal(providerCodeOf(labels, "acme-gateway"), "acme");
  assert.equal(providerDisplayOf(labels, "bare"), "bare");
  assert.equal(providerCodeOf(labels, "bare"), "bare");
  assert.equal(providerDisplayOf(labels, "missing"), "missing");
  assert.equal(providerCodeOf(labels, "missing"), "missing");
  assert.equal(providerOptionLabel(labels.get("acme-gateway")!), "Acme Gateway · acme");
  assert.equal(providerOptionLabel({ display: "Same", code: "Same" }), "Same");
});

test("model refs use the provider code a custom provider publishes, exactly like a built-in", () => {
  const labels = providerLabelMap([
    makeProvider({ id: "acme-gateway", display: "Acme Gateway", code: "acme", custom: true }),
    makeProvider({ id: "openai", display: "OpenAI", code: "oai" }),
  ]);
  const custom = makeModel({
    ref: "acme-gateway/acme-1",
    provider: "acme-gateway",
    code: "acme",
    id: "acme-1",
  });
  const builtIn = makeModel({ ref: "openai/gpt-5", provider: "openai", code: "oai", id: "gpt-5" });

  assert.equal(refWithCode(custom, undefined, undefined, labels), "acme/acme-1");
  assert.equal(refWithCode(builtIn, undefined, undefined, labels), "oai/gpt-5");

  const providerBucket = [
    { id: "provider:acme-gateway", name: "Acme Gateway", provider: "acme-gateway" },
  ];
  assert.equal(
    refWithCode(custom, providerBucket, "provider:acme-gateway", labels),
    "acme/acme-1",
  );
  assert.equal(
    refWithCode(custom, [{ id: "main", name: "Main", slug: "main" }], "main", labels),
    "main/acme/acme-1",
  );
});

test("accepted spellings keep both the code and the provider id; stale refs show the code", () => {
  const labels = providerLabelMap([
    makeProvider({ id: "acme-gateway", display: "Acme Gateway", code: "acme", custom: true }),
  ]);
  const custom = makeModel({
    ref: "acme-gateway/acme-1",
    provider: "acme-gateway",
    code: "acme",
    id: "acme-1",
  });

  assert.deepEqual(spellingsWithCode(custom, undefined, undefined, labels), [
    "acme-gateway/acme-1",
  ]);
  assert.equal(codeRef("acme-gateway/acme-1", labels), "acme/acme-1");
  assert.equal(codeRef("rrouter/my-alias", labels), "rrouter/my-alias");
  assert.equal(codeRef("unknown/model", labels), "unknown/model");
});

test("isFree: strictly zero on every published price dimension; missing is unknown, never free", () => {
  assert.equal(isFree(null), false);
  assert.equal(isFree(undefined), false);
  assert.equal(isFree({ input: 0, output: 0 }), true);
  assert.equal(isFree({ input: 0, output: 0, cache_read: 0, cache_write: 0 }), true);
  assert.equal(isFree({ input: 0, output: 0.5 }), false);
  assert.equal(isFree({ input: 0, output: 0, cache_read: 0.1 }), false);
});

test("priceText and cacheText keep units explicit and never fabricate $0 for unknown", () => {
  assert.equal(priceText(null), "price —");
  assert.equal(priceText({ input: 0, output: 0 }), "Free");
  assert.equal(priceText({ input: 0.075, output: 0.3 }), "$0.075 in · $0.30 out /1M");
  assert.equal(dollars(3), "$3.00");
  assert.equal(cacheText({ input: 0, output: 0, cache_read: 0 }), null);
  assert.equal(
    cacheText({ input: 3, output: 15, cache_read: 0.3, cache_write: 3.75 }),
    "cache read $0.30 · cache write $3.75 /1M",
  );
  assert.equal(rangeText({ min: 1, max: 5 }), "$1.00–$5.00");
  assert.equal(rangeText({ min: 3, max: 3 }), "$3.00");
  assert.equal(rangeText({ min: null, max: 5 }), null);
});

test("combo ranges are always qualified (guaranteed/up to or all candidates), never bare model specs", () => {
  assert.equal(
    qualifiedTokenRange({ min: 256_000, max: 1_000_000 }, "ctx"),
    "guaranteed 256K · up to 1M ctx",
  );
  assert.equal(
    qualifiedTokenRange({ min: 200_000, max: 200_000 }, "ctx"),
    "all candidates 200K ctx",
  );
  assert.equal(qualifiedTokenRange({ min: null, max: null }, "ctx"), null);
});

test("comboIsFree requires every candidate to be priced and zero", () => {
  const freeAgg: ComboAggregate = {
    context: { min: 128_000, max: 256_000 },
    max_output: { min: 8_192, max: 16_384 },
    pricing: {
      input: { min: 0, max: 0 },
      output: { min: 0, max: 0 },
      cache_read: { min: 0, max: 0 },
      cache_write: { min: 0, max: 0 },
      known: 2,
      total: 2,
    },
    availability: "ok",
  };
  assert.equal(comboIsFree(freeAgg), true);
  assert.equal(comboPriceText(freeAgg), "Free");

  const partialAgg: ComboAggregate = {
    ...freeAgg,
    pricing: { ...freeAgg.pricing!, known: 1, total: 2 },
  };
  assert.equal(comboIsFree(partialAgg), false);
  assert.equal(
    comboPriceText(partialAgg),
    "all candidates $0.00 in · $0.00 out /1M (1/2 priced)",
  );

  const paidAgg: ComboAggregate = {
    ...freeAgg,
    pricing: {
      input: { min: 1, max: 5 },
      output: { min: 5, max: 25 },
      known: 2,
      total: 2,
    },
  };
  assert.equal(
    comboPriceText(paidAgg),
    "$1.00–$5.00 in · $5.00–$25.00 out /1M · candidate range",
  );
});

test("comboCapabilitySplit separates guaranteed (AND) from some-only (OR)", () => {
  const split = comboCapabilitySplit({
    context: null,
    max_output: null,
    pricing: null,
    guaranteed_capabilities: { ...EMPTY_CAPS, tools: true },
    supported_capabilities: { ...EMPTY_CAPS, tools: true, vision: true, reasoning: true },
    availability: "ok",
  });
  assert.equal(split.known, true);
  assert.deepEqual(split.guaranteed, ["tools"]);
  assert.deepEqual(split.someOnly, ["vision", "reasoning"]);
});

test("rowsFor, summarizeRows, rowIsAvailable and rowIsFree agree across models, aliases, combos", () => {
  const paid = makeModel({
    ref: "anthropic/claude-sonnet-4-6",
    provider: "anthropic",
    id: "claude-sonnet-4-6",
    cost: { input: 3, output: 15 },
    available: true,
  });
  const disconnected = makeModel({
    ref: "openai/gpt-5",
    provider: "openai",
    id: "gpt-5",
    cost: { input: 2.5, output: 10 },
    available: false,
  });
  const free = makeModel({
    ref: "opencode/big-pickle",
    provider: "opencode",
    id: "big-pickle",
    cost: { input: 0, output: 0 },
    available: true,
  });

  const combo: Combo & { aggregate: ComboAggregate } = {
    name: "free-chain",
    models: ["opencode/big-pickle"],
    strategy: "fallback",
    aggregate: {
      context: { min: 200_000, max: 200_000 },
      max_output: { min: 16_384, max: 16_384 },
      pricing: {
        input: { min: 0, max: 0 },
        output: { min: 0, max: 0 },
        known: 1,
        total: 1,
      },
      availability: "ok",
    },
  };
  const brokenCombo: Combo & { aggregate: ComboAggregate } = {
    name: "broken",
    models: ["openai/gpt-5"],
    strategy: "fallback",
    aggregate: {
      context: null,
      max_output: null,
      pricing: null,
      availability: "no-targets",
    },
  };

  const entries = new Map([
    [paid.ref, { ref: paid.ref, visible: true }],
    [disconnected.ref, { ref: disconnected.ref, visible: true }],
    [free.ref, { ref: free.ref, visible: true }],
    ["rrouter/free-alias", { ref: "rrouter/free-alias", visible: true }],
    ["rrouter/free-chain", { ref: "rrouter/free-chain", visible: true }],
    ["rrouter/broken", { ref: "rrouter/broken", visible: true }],
  ]);
  const modelByRef = new Map([
    [paid.ref, paid],
    [disconnected.ref, disconnected],
    [free.ref, free],
  ]);

  const rows = rowsFor({
    models: [paid, disconnected, free],
    aliases: [{ alias: "free-alias", target: free.ref }],
    combos: [combo, brokenCombo],
    entries,
    presetAware: true,
    autoInclude: true,
  });

  assert.equal(rows.length, 6);
  const byRef = new Map(rows.map((r) => [r.ref, r]));

  assert.equal(rowIsAvailable(byRef.get(paid.ref)!, modelByRef), true);
  assert.equal(rowIsAvailable(byRef.get(disconnected.ref)!, modelByRef), false);
  assert.equal(rowIsAvailable(byRef.get("rrouter/free-alias")!, modelByRef), true);
  assert.equal(rowIsAvailable(byRef.get("rrouter/free-chain")!, modelByRef), true);
  assert.equal(rowIsAvailable(byRef.get("rrouter/broken")!, modelByRef), false);
  assert.equal(comboBlocked(brokenCombo.aggregate), "no candidate is connected");

  assert.equal(rowIsFree(byRef.get(paid.ref)!, modelByRef), false);
  assert.equal(rowIsFree(byRef.get(free.ref)!, modelByRef), true);
  assert.equal(rowIsFree(byRef.get("rrouter/free-alias")!, modelByRef), true);
  assert.equal(rowIsFree(byRef.get("rrouter/free-chain")!, modelByRef), true);
  assert.equal(rowIsFree(byRef.get("rrouter/broken")!, modelByRef), false);

  const summary = summarizeRows(rows, modelByRef);
  assert.deepEqual(summary, {
    total: 6,
    routed: 6,
    available: 4,
    routedAvailable: 4,
    free: 3,
    routedFree: 3,
  });

  const freeComboRow = byRef.get("rrouter/free-chain")!;
  assert.equal(freeComboRow.kind, "combo");
  if (freeComboRow.kind === "combo") {
    assert.equal(nameDetail(freeComboRow), "1 candidate · all candidates 200K ctx");
  }
});

test("emptyStateKind never falsely blames the preset when filters or errors cause 0 rows", () => {
  const base = {
    hasError: false,
    query: "",
    providerIsAll: true,
    kindIsAll: true,
    customOnly: false,
    freeOnly: false,
    statusAware: true,
    statuses: new Set(["routed"]),
    draftEntryCount: 10,
    counts: { routed: 0, hidden: 0, disabled: 0, unrouted: 0 },
  };
  assert.equal(emptyStateKind({ ...base, hasError: true }), "error");
  assert.equal(emptyStateKind({ ...base, freeOnly: true }), "filtered_free");
  assert.equal(emptyStateKind({ ...base, kindIsAll: false }), "filtered");
  assert.equal(
    emptyStateKind({ ...base, draftEntryCount: 0, counts: { ...base.counts, unrouted: 5 } }),
    "preset_empty",
  );
  assert.equal(
    emptyStateKind({ ...base, counts: { ...base.counts, disabled: 3 } }),
    "all_disabled",
  );
  assert.equal(
    emptyStateKind({ ...base, counts: { ...base.counts, hidden: 2 } }),
    "all_hidden",
  );
});

test("presetOptionLabel drops redundant ' · default' when the preset is already named Default", () => {
  assert.equal(presetOptionLabel("Default", true), "Default");
  assert.equal(presetOptionLabel("default", true), "default");
  assert.equal(presetOptionLabel(" Default ", true), " Default ");
  assert.equal(presetOptionLabel("Production", true), "Production · default");
  assert.equal(presetOptionLabel("Free only", false), "Free only");
  assert.equal(presetOptionLabel("Default", false), "Default");
});

test("reasoning and long-context filters look at the model and skip names", () => {
  const rows = rowsFor({
    models: [
      makeModel({ ref: "a/big", provider: "a", id: "big", context: 200_000, capabilities: { ...EMPTY_CAPS, reasoning: true } }),
      makeModel({ ref: "a/small", provider: "a", id: "small", context: 199_999, capabilities: { ...EMPTY_CAPS, reasoning: true } }),
    ],
    aliases: [{ alias: "fast", target: "a/big" }],
    combos: [],
    entries: new Map(),
    presetAware: false,
    autoInclude: false,
  });
  const count = (reasoning: boolean, long: boolean) => rows.filter((row) => matchesTraits(row, { reasoning, long })).length;
  assert.deepEqual([count(false, false), count(true, false), count(false, true), count(true, true)], [3, 2, 1, 1]);
});

test("countActiveFilters counts non-default sheet filters without counting inline search", () => {
  const defaultStatuses = new Set<StatusKey>(["routed"]);
  assert.equal(isDefaultStatusSet(defaultStatuses), true);
  assert.equal(
    countActiveFilters({
      provider: ALL,
      kind: "all",
      statuses: defaultStatuses,
      statusAware: true,
      free: false,
      reasoning: false,
      long: false,
      custom: false,
    }),
    0,
  );
  assert.equal(
    countActiveFilters({
      provider: "claude",
      kind: "combos",
      statuses: new Set<StatusKey>(["routed", "hidden"]),
      statusAware: true,
      free: true,
      reasoning: true,
      long: false,
      custom: true,
    }),
    6,
  );
  assert.equal(
    countActiveFilters({
      provider: ALL,
      kind: "all",
      statuses: new Set<StatusKey>(["hidden"]),
      statusAware: false,
      free: true,
      reasoning: false,
      long: false,
      custom: false,
    }),
    1,
  );
});

test("summarizeModelKpis computes real routed, hidden, unrouted, disabled, unavailable, and free counts", () => {
  const routedOk = makeModel({
    ref: "claude/claude-sonnet-4-5",
    provider: "claude",
    id: "claude-sonnet-4-5",
    available: true,
  });
  const routedDown = makeModel({
    ref: "claude/claude-opus-4-5",
    provider: "claude",
    id: "claude-opus-4-5",
    available: false,
  });
  const hiddenDown = makeModel({
    ref: "claude/claude-3-7-sonnet",
    provider: "claude",
    id: "claude-3-7-sonnet",
    available: false,
  });
  const hiddenOk = makeModel({
    ref: "openrouter/qwen",
    provider: "openrouter",
    id: "qwen",
    available: true,
  });
  const disabled = makeModel({
    ref: "openai/o4-mini",
    provider: "openai",
    id: "o4-mini",
    enabled: false,
    available: true,
  });
  const unroutedFree = makeModel({
    ref: "openrouter/gemma:free",
    provider: "openrouter",
    id: "gemma:free",
    cost: { input: 0, output: 0 },
    available: true,
  });

  const models = [routedOk, routedDown, hiddenDown, hiddenOk, disabled, unroutedFree];
  const entries = new Map([
    [routedOk.ref, { ref: routedOk.ref, visible: true }],
    [routedDown.ref, { ref: routedDown.ref, visible: true }],
    [hiddenDown.ref, { ref: hiddenDown.ref, visible: false }],
    [hiddenOk.ref, { ref: hiddenOk.ref, visible: false }],
    [disabled.ref, { ref: disabled.ref, visible: true }],
  ]);
  const modelByRef = new Map(models.map((m) => [m.ref, m] as const));

  const rows = rowsFor({
    models,
    aliases: [{ alias: "fast", target: unroutedFree.ref }],
    combos: [],
    entries,
    presetAware: true,
    autoInclude: false,
  });

  const kpis = summarizeModelKpis(rows, modelByRef);
  assert.deepEqual(kpis, {
    total: 7,
    enabledTotal: 6,
    routed: 2,
    routedAvailable: 1,
    routedUnavailable: 1,
    available: 4,
    free: 2,
    routedFree: 0,
    hidden: 2,
    unrouted: 2,
    disabled: 1,
    notRouted: 5,
    unavailable: 2,
    unavailableStatuses: ["routed", "hidden"],
    notRoutedStatuses: ["hidden", "unrouted", "disabled"],
  });

  const disabledOnlyRows = rowsFor({
    models: [routedOk, disabled],
    aliases: [],
    combos: [],
    entries: new Map([
      [routedOk.ref, { ref: routedOk.ref, visible: true }],
      [disabled.ref, { ref: disabled.ref, visible: true }],
    ]),
    presetAware: true,
    autoInclude: false,
  });
  const disabledOnlyKpis = summarizeModelKpis(disabledOnlyRows, modelByRef);
  assert.equal(disabledOnlyKpis.enabledTotal, 1);
  assert.equal(disabledOnlyKpis.disabled, 1);
  assert.equal(disabledOnlyKpis.notRouted, 1);
  assert.deepEqual(disabledOnlyKpis.notRoutedStatuses, ["disabled"]);
  assert.equal(disabledOnlyKpis.unavailable, 0);
  assert.deepEqual(disabledOnlyKpis.unavailableStatuses, []);
});

test("request-priced models show a flat per-call price and are never free", () => {
  const vilao = { input: 0, output: 0, request: 7 / 26000 };
  assert.equal(isFree(vilao), false);
  assert.equal(priceText(vilao), "$0.00027 / req");
  assert.equal(priceText({ input: 0, output: 0, request: 0.5 }), "$0.50 / req");
  assert.equal(isFree({ input: 0, output: 0, request: 0 }), true);
});

test("a token floor and tiers stay visible without changing plain prices", () => {
  assert.equal(
    priceText({ input: 0.01, output: 0.05, min_request: 3 / 26000 }),
    "$0.01 in · $0.05 out /1M · min $0.00012 / req",
  );
  const tiered = {
    input: 0.09,
    output: 0.3,
    default_tier: "asap",
    tiers: {
      asap: { input: 0.09, output: 0.3 },
      flex: { input: 0.05, output: 0.15 },
    },
  };
  assert.equal(priceText(tiered), "$0.09 in · $0.30 out /1M (asap)");
  assert.equal(
    tierText(tiered),
    "asap (default): $0.09 in · $0.30 out /1M\nflex: $0.05 in · $0.15 out /1M",
  );
  assert.equal(tierText({ input: 1, output: 2 }), null);
});

test("sync pill reads last sync age and cadence", () => {
  const now = 1_800_000_000;
  assert.equal(elapsedLabel(0), "just now");
  assert.equal(elapsedLabel(30), "just now");
  assert.equal(elapsedLabel(44), "just now");
  assert.equal(elapsedLabel(59), "1m ago");
  assert.equal(elapsedLabel(60), "1m ago");
  assert.equal(elapsedLabel(4 * 60), "4m ago");
  assert.equal(elapsedLabel(3 * 3600), "3h ago");
  assert.equal(elapsedLabel(2 * 86_400 + 3600), "2d ago");
  assert.equal(elapsedLabel(-10), "just now", "clock skew does not go negative");

  assert.equal(cadenceLabel(21_600), "auto 6h");
  assert.equal(cadenceLabel(3600), "auto 1h");
  assert.equal(cadenceLabel(900), "auto 15m");
  assert.equal(cadenceLabel(0), "auto off");

  assert.equal(syncPill(undefined, now), null);
  assert.equal(
    syncPill({ ok: true, models: 10, providers: 2, synced_at: now - 240, interval_secs: 21_600 }, now),
    "Synced 4m ago · auto 6h",
  );
  assert.equal(
    syncPill({ ok: true, models: 0, providers: 0, synced_at: 0, interval_secs: 0 }, now),
    "Never synced · auto off",
  );
});

test("the fetch menu lists only connected, listable providers", () => {
  const providers = [
    makeProvider({ id: "openai", display: "OpenAI", code: "openai" }),
    makeProvider({ id: "codex", display: "Codex", code: "codex", listed: false }),
    makeProvider({ id: "claude", display: "Claude", code: "claude", has_connection: false }),
    makeProvider({ id: "google-antigravity", display: "Google Antigravity", code: "antigravity" }),
  ];
  assert.deepEqual(listableProviders(providers), [
    { id: "google-antigravity", display: "Google Antigravity" },
    { id: "openai", display: "OpenAI" },
  ]);
});

test("fetch feedback names the model count and any failed providers", () => {
  const all: FetchAllSummary = {
    fetched: [
      { provider: "openai", status: 200, count: 42, added: 3 },
      { provider: "claude", status: 200, count: 12, added: 0 },
    ],
    total_models: 54,
    providers_fetched: 2,
    errors: [],
  };
  assert.deepEqual(fetchAllToast(all), {
    tone: "success",
    title: "Fetched 54 models",
    detail: "2 providers refreshed",
  });

  const partial: FetchAllSummary = {
    ...all,
    fetched: [{ provider: "openai", status: 200, count: 42, added: 3 }],
    total_models: 42,
    providers_fetched: 1,
    errors: [{ provider: "claude", error: "401 revoked" }],
  };
  assert.deepEqual(fetchAllToast(partial), {
    tone: "error",
    title: "Fetched 42 models",
    detail: "1 provider refreshed · 1 failed: claude",
  });

  assert.deepEqual(
    fetchAllToast({
      fetched: [],
      total_models: 0,
      providers_fetched: 0,
      errors: [],
    }),
    {
      tone: "error",
      title: "No listable providers connected",
      detail: "Connect a provider that exposes a model list, then fetch again.",
    },
  );

  assert.deepEqual(
    fetchOneToast({ provider: "openai", status: 200, count: 42, added: 1, data: ["gpt-5"] }),
    { title: "1 new model from openai", detail: "42 listed upstream" },
  );
});
