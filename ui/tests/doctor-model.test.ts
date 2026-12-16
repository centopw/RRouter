import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { ApiError, type DoctorFinding, type DoctorState } from "../src/lib/api.ts";
import { qk } from "../src/lib/queries.ts";
import { ToastProvider } from "../src/components/toast.tsx";
import { ContextDoctorCard } from "../src/pages/usage/context-doctor-card.tsx";
import {
  DOCTOR_INTERVAL_OPTIONS,
  DOCTOR_PRIVACY_NOTE,
  doctorModeBadge,
  doctorRunErrorToast,
  doctorSeverityTone,
  doctorSourceBadge,
  formatCooldownSeconds,
  formatDoctorStatusLine,
  formatFindingImpact,
  formatLastRunLabel,
  partitionDoctorFindings,
  sortDoctorFindings,
} from "../src/pages/usage/doctor-model.ts";

function sampleFinding(overrides: Partial<DoctorFinding> = {}): DoctorFinding {
  return {
    fingerprint: "unused_group:linear:-",
    source: "rule",
    severity: "warn",
    priority: 1,
    title: "Remove the unused linear MCP server",
    explanation: "linear adds 6.4K tokens on every turn and was never called.",
    action: "Disable linear in your client MCP configuration.",
    est_tokens_saved: 2_636_800,
    est_usd_cached: 0.95,
    est_usd_uncached: 7.8,
    dismissed: false,
    ...overrides,
  };
}

function sampleDoctor(overrides: Partial<DoctorState> = {}): DoctorState {
  return {
    enabled: true,
    interval_hours: 24,
    model: "anthropic/claude-haiku-4-5",
    running: false,
    next_run_at: 1_797_500_000,
    last_run: {
      id: "run-1",
      started_at: 1_797_400_000,
      finished_at: 1_797_400_030,
      status: "ok",
      mode: "llm",
      model: "anthropic/claude-haiku-4-5",
      error: null,
      input_tokens: 1180,
      output_tokens: 640,
      summary: "Two changes recover most of the wasted context across your sessions.",
    },
    findings: [
      sampleFinding(),
      sampleFinding({
        fingerprint: "llm:trim-system",
        source: "llm",
        severity: "info",
        priority: 2,
        title: "Consolidate overlapping tool groups",
        explanation: "Two search MCP servers overlap in schema size.",
        action: "Keep only one search server enabled per workspace.",
        est_tokens_saved: null,
        est_usd_cached: null,
        est_usd_uncached: null,
        dismissed: false,
      }),
      sampleFinding({
        fingerprint: "heavy_group:github:-",
        source: "rule",
        severity: "info",
        priority: 3,
        title: "Trim github schema size",
        explanation: "github adds 7.2K tokens per request.",
        action: "Enable only the github tools you use.",
        est_tokens_saved: 500_000,
        est_usd_cached: 0.2,
        est_usd_uncached: 1.5,
        dismissed: true,
      }),
    ],
    ...overrides,
  };
}

function renderDoctorCard(data?: DoctorState, isAdmin = true): string {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: Infinity } },
  });
  if (data !== undefined) {
    client.setQueryData(qk.doctor, data);
  }
  client.setQueryData(qk.models, []);
  client.setQueryData(qk.modelProviders, []);
  return renderToStaticMarkup(
    createElement(
      ToastProvider,
      null,
      createElement(
        QueryClientProvider,
        { client },
        createElement(ContextDoctorCard, { isAdmin }),
      ),
    ),
  );
}

test("formatDoctorStatusLine covers off, manual, scheduled, and running states", () => {
  const now = 1_797_489_200;
  assert.equal(
    formatDoctorStatusLine(
      { enabled: false, interval_hours: 24, running: false, next_run_at: null },
      now,
    ),
    "Off",
  );
  assert.equal(
    formatDoctorStatusLine(
      { enabled: true, interval_hours: 0, running: false, next_run_at: null },
      now,
    ),
    "Manual only",
  );
  assert.equal(
    formatDoctorStatusLine(
      { enabled: true, interval_hours: 0, running: true, next_run_at: null },
      now,
    ),
    "Manual only · running now",
  );
  assert.equal(
    formatDoctorStatusLine(
      { enabled: true, interval_hours: 24, running: false, next_run_at: now + 3 * 3600 },
      now,
    ),
    "Every 24h · next run in 3h",
  );
  assert.equal(
    formatDoctorStatusLine(
      { enabled: true, interval_hours: 6, running: false, next_run_at: now + 30 },
      now,
    ),
    "Every 6h · next run soon",
  );
  assert.equal(
    formatDoctorStatusLine(
      { enabled: true, interval_hours: 24, running: true, next_run_at: now + 3600 },
      now,
    ),
    "Every 24h · running now",
  );
  assert.equal(
    formatDoctorStatusLine(
      { enabled: true, interval_hours: 72, running: false, next_run_at: null },
      now,
    ),
    "Every 72h",
  );
  assert.deepEqual(
    DOCTOR_INTERVAL_OPTIONS.map((o) => o.hours),
    [0, 6, 12, 24, 72, 168],
  );
});

test("formatLastRunLabel formats missing, running, and completed runs", () => {
  const now = 1_797_403_630;
  assert.equal(formatLastRunLabel(null, now), null);
  assert.equal(
    formatLastRunLabel(
      {
        id: "r1",
        started_at: now - 10,
        finished_at: null,
        status: "running",
        mode: "llm",
        model: "anthropic/claude-haiku-4-5",
        error: null,
        input_tokens: 0,
        output_tokens: 0,
        summary: "",
      },
      now,
    ),
    "Running now",
  );
  assert.equal(
    formatLastRunLabel(
      {
        id: "r2",
        started_at: now - 3630,
        finished_at: now - 3600,
        status: "ok",
        mode: "llm",
        model: "anthropic/claude-haiku-4-5",
        error: null,
        input_tokens: 100,
        output_tokens: 50,
        summary: "ok",
      },
      now,
    ),
    "Last run 1h ago",
  );
});

test("doctorModeBadge, doctorSourceBadge, and doctorSeverityTone map states cleanly", () => {
  assert.equal(doctorModeBadge(null), null);
  assert.equal(doctorModeBadge(sampleDoctor().last_run), null);

  assert.deepEqual(
    doctorModeBadge({
      ...sampleDoctor().last_run!,
      mode: "rules",
      model: null,
      error: null,
    }),
    {
      label: "rules only",
      tone: "neutral",
      tooltip: "No analysis model configured; ran deterministic rules only.",
    },
  );

  assert.deepEqual(
    doctorModeBadge({
      ...sampleDoctor().last_run!,
      mode: "rules",
      error: "upstream model timed out after 60s",
    }),
    {
      label: "rules only",
      tone: "warn",
      tooltip: "upstream model timed out after 60s",
    },
  );

  assert.deepEqual(doctorSourceBadge("llm"), { label: "AI", tone: "accent" });
  assert.deepEqual(doctorSourceBadge("rule"), { label: "rule", tone: "neutral" });
  assert.equal(doctorSeverityTone("warn"), "warn");
  assert.equal(doctorSeverityTone("high"), "warn");
  assert.equal(doctorSeverityTone("info"), "info");
});

test("sortDoctorFindings and partitionDoctorFindings order by priority and split dismissed", () => {
  const f1 = sampleFinding({ fingerprint: "b", priority: 2, dismissed: false });
  const f2 = sampleFinding({ fingerprint: "a", priority: 1, dismissed: false });
  const f3 = sampleFinding({ fingerprint: "c", priority: 1, severity: "info", dismissed: true });
  const f4 = sampleFinding({
    fingerprint: "d",
    priority: 1,
    severity: "info",
    est_tokens_saved: 100,
    dismissed: false,
  });

  const sorted = sortDoctorFindings([f1, f4, f3, f2]);
  assert.deepEqual(
    sorted.map((item) => item.fingerprint),
    ["a", "c", "d", "b"],
  );

  const partitioned = partitionDoctorFindings([f1, f4, f3, f2]);
  assert.deepEqual(
    partitioned.active.map((item) => item.fingerprint),
    ["a", "d", "b"],
  );
  assert.deepEqual(
    partitioned.dismissed.map((item) => item.fingerprint),
    ["c"],
  );
});

test("formatFindingImpact handles populated, partial, and null estimates", () => {
  assert.equal(
    formatFindingImpact({
      est_tokens_saved: 2_636_800,
      est_usd_cached: 0.95,
      est_usd_uncached: 7.8,
    }),
    "Est. 2.64M tokens · cached ≈ $0.95 · uncached ≈ $7.80",
  );
  assert.equal(
    formatFindingImpact({
      est_tokens_saved: null,
      est_usd_cached: null,
      est_usd_uncached: null,
    }),
    null,
  );
  assert.equal(
    formatFindingImpact({
      est_tokens_saved: 50_000,
      est_usd_cached: null,
      est_usd_uncached: null,
    }),
    "Est. 50K tokens",
  );
});

test("doctorRunErrorToast formats 409 conflict and 429 cooldown responses", () => {
  assert.equal(formatCooldownSeconds(45), "45s");
  assert.equal(formatCooldownSeconds(120), "2m");
  assert.equal(formatCooldownSeconds(95), "1m 35s");

  assert.deepEqual(
    doctorRunErrorToast(
      new ApiError(409, "409 Conflict", { error: "a doctor run is already in progress" }),
    ),
    {
      title: "Context Doctor is already running",
      detail: "a doctor run is already in progress",
    },
  );

  assert.deepEqual(
    doctorRunErrorToast(
      new ApiError(429, "429 Too Many Requests", {
        error: "manual run cooldown active",
        retry_after: 540,
      }),
    ),
    {
      title: "Context Doctor is in cooldown",
      detail: "manual run cooldown active Try again in 9m.",
    },
  );
});

test("ContextDoctorCard renders empty, rules-only, populated, and reader states", () => {
  assert.equal(
    DOCTOR_PRIVACY_NOTE,
    "Sends aggregate metrics only — tool and MCP names, counts, sizes, ratios, cost estimates and your compression settings. Never prompts, messages or tool output.",
  );
  const neverRunHtml = renderDoctorCard(
    sampleDoctor({
      enabled: false,
      model: null,
      next_run_at: null,
      last_run: null,
      findings: [],
    }),
  );
  assert.match(neverRunHtml, /Context Doctor/);
  assert.match(neverRunHtml, />Off</);
  assert.match(neverRunHtml, /No analysis model is set/);
  assert.match(neverRunHtml, /Choose an analysis model/);
  assert.match(neverRunHtml, /Context Doctor has not run yet/);
  assert.match(neverRunHtml, /Run now/);
  assert.match(neverRunHtml, /Preview what is sent/);
  assert.ok(neverRunHtml.includes(DOCTOR_PRIVACY_NOTE));

  const populatedHtml = renderDoctorCard(sampleDoctor());
  assert.match(populatedHtml, /anthropic\/claude-haiku-4-5/);
  assert.match(populatedHtml, /Two changes recover most of the wasted context/);
  assert.match(populatedHtml, /#1/);
  assert.match(populatedHtml, /Remove the unused linear MCP server/);
  assert.match(populatedHtml, />rule</);
  assert.match(populatedHtml, />AI</);
  assert.match(populatedHtml, /Est\. 2\.64M tokens · cached ≈ \$0\.95 · uncached ≈ \$7\.80/);
  assert.match(populatedHtml, /Show 1 dismissed/);
  assert.doesNotMatch(populatedHtml, /Trim github schema size/);

  const rulesOnlyHtml = renderDoctorCard(
    sampleDoctor({
      last_run: {
        ...sampleDoctor().last_run!,
        mode: "rules",
        error: "model returned invalid JSON",
      },
    }),
  );
  assert.match(rulesOnlyHtml, /rules only/);
  assert.match(rulesOnlyHtml, /title="model returned invalid JSON"/);
  assert.match(
    rulesOnlyHtml,
    /The analysis model was not used: model returned invalid JSON\. Showing rule-based findings\./,
  );

  const readerHtml = renderDoctorCard(sampleDoctor(), false);
  assert.match(readerHtml, /Remove the unused linear MCP server/);
  assert.doesNotMatch(readerHtml, /Preview what is sent/);
  assert.doesNotMatch(readerHtml, /Dismiss/);
});
