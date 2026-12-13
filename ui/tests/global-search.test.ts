import assert from "node:assert/strict";
import test from "node:test";
import { buildGlobalSearchResults, traceCandidate } from "../src/app/global-search.ts";
import { navigationFor, paletteDestinations } from "../src/app/navigation.ts";

const sampleModels = [
  { ref: "openai/gpt-4o", display: "GPT-4o", provider: "openai" },
  { ref: "anthropic/claude-3-7-sonnet", display: "Claude 3.7 Sonnet", provider: "anthropic" },
];

const sampleConnections = [
  { id: "conn-open-1", name: "OpenAI Production", provider: "openai", email: "ops@example.com" },
  { id: "conn-anth-2", name: "Anthropic Staging", provider: "anthropic", email: "dev@example.com" },
];

const sampleKeys = [
  { id: "key-1", name: "ci-runner", scope: "admin" as const },
  { id: "key-2", name: "frontend-preview", scope: "inference" as const },
];

test("traceCandidate recognizes UUIDs and 16-64 char hex trace ids with digits", () => {
  assert.equal(traceCandidate("550e8400-e29b-41d4-a716-446655440000"), "550e8400-e29b-41d4-a716-446655440000");
  assert.equal(traceCandidate("  4bf92f3577b34da6a3ce929d0e0e4736  "), "4bf92f3577b34da6a3ce929d0e0e4736");
  assert.equal(traceCandidate("abcdefabcdefabcdef"), null);
  assert.equal(traceCandidate("short1234"), null);
  assert.equal(traceCandidate(""), null);
});

test("buildGlobalSearchResults returns connections, API keys, models, and trace deep links", () => {
  const destinations = paletteDestinations(navigationFor(true));

  const connResults = buildGlobalSearchResults({
    query: "Production",
    destinations,
    models: sampleModels,
    connections: sampleConnections,
    keys: sampleKeys,
    isAdmin: true,
    showQuickActions: true,
  });
  const providerSection = connResults.sections.find((s) => s.title === "Connections");
  assert.ok(providerSection);
  assert.equal(providerSection.items[0]?.path, "/providers?inspect=conn-open-1");
  assert.equal(providerSection.items[0]?.label, "OpenAI Production");

  const keyResults = buildGlobalSearchResults({
    query: "ci-runner",
    destinations,
    models: sampleModels,
    connections: sampleConnections,
    keys: sampleKeys,
    isAdmin: true,
    showQuickActions: true,
  });
  const keySection = keyResults.sections.find((s) => s.title === "API keys");
  assert.ok(keySection);
  assert.equal(keySection.items[0]?.path, "/access/keys?q=ci-runner");

  const memberKeyResults = buildGlobalSearchResults({
    query: "ci-runner",
    destinations: paletteDestinations(navigationFor(false)),
    models: sampleModels,
    connections: sampleConnections,
    keys: sampleKeys,
    isAdmin: false,
    showQuickActions: true,
  });
  assert.equal(memberKeyResults.sections.find((s) => s.title === "API keys"), undefined);

  const modelResults = buildGlobalSearchResults({
    query: "gpt-4o",
    destinations,
    models: sampleModels,
    connections: sampleConnections,
    keys: sampleKeys,
    isAdmin: true,
    showQuickActions: true,
  });
  const modelSection = modelResults.sections.find((s) => s.title === "Models");
  assert.ok(modelSection);
  assert.equal(modelSection.items[0]?.path, "/models?q=openai%2Fgpt-4o");
  assert.equal(modelSection.items[0]?.monoLabel, true);

  const traceId = "550e8400-e29b-41d4-a716-446655440000";
  const traceResults = buildGlobalSearchResults({
    query: traceId,
    destinations,
    models: sampleModels,
    connections: sampleConnections,
    keys: sampleKeys,
    isAdmin: true,
    showQuickActions: true,
  });
  const traceSection = traceResults.sections.find((s) => s.title === "Trace");
  assert.ok(traceSection);
  assert.equal(
    traceSection.items[0]?.path,
    `/usage/overview?q=${encodeURIComponent(traceId)}#requests`,
  );
  assert.equal(traceSection.items[0]?.hint, "Open in Overview");
  assert.equal(traceSection.items[0]?.monoLabel, true);
});

test("buildGlobalSearchResults filters admin-only quick actions for non-admins", () => {
  const adminResults = buildGlobalSearchResults({
    query: "",
    destinations: paletteDestinations(navigationFor(true)),
    models: [],
    connections: [],
    keys: [],
    isAdmin: true,
    showQuickActions: true,
  });
  const memberResults = buildGlobalSearchResults({
    query: "",
    destinations: paletteDestinations(navigationFor(false)),
    models: [],
    connections: [],
    keys: [],
    isAdmin: false,
    showQuickActions: true,
  });
  assert.equal(adminResults.sections.find((s) => s.title === "Quick Actions")?.items.length, 3);
  assert.equal(memberResults.sections.find((s) => s.title === "Quick Actions")?.items.length, 1);
});
