import assert from "node:assert/strict";
import { test } from "node:test";
import { requestModels, successfulClientRequest } from "../src/pages/setup/first-request.ts";
import { RECIPES } from "../src/pages/quickstart/recipes.ts";

test("first-request picker prefers live models and offers only callable rows from the chosen provider", () => {
  const discovered = {
    enabled: true,
    available: true,
    provider: "openai",
    source: "upstream",
    deprecated: false,
  } as const;
  const catalog = { ...discovered, source: "catalog" } as const;
  const retired = { ...discovered, deprecated: true };
  const options = [
    retired,
    catalog,
    { ...discovered, provider: "other" },
    discovered,
    { ...discovered, enabled: false },
    { ...discovered, available: false },
  ];
  assert.deepEqual(requestModels(options, "openai"), [discovered, catalog, retired]);
});

test("first-request completion requires a successful inference on the new client key", () => {
  const ping = { key_id: "new-key", status: 200, endpoint: "/v1/chat/completions" };
  const other = [
    { ...ping, key_id: "another-key" },
    { ...ping, status: 400 },
    { ...ping, endpoint: "/v1/models" },
  ];
  assert.equal(successfulClientRequest(other, ping.key_id), undefined);
  assert.equal(successfulClientRequest([...other, ping], ping.key_id), ping);
});

test("OpenCode examples configure the selected wire adapter and model", () => {
  const guide = RECIPES.find((entry) => entry.id === "opencode")!;
  const ctx = {
    origin: "https://router.example",
    openai: "https://router.example/v1",
    key: "example-key",
    model: "team/oa/gpt-4.1",
  };
  const { code, env } = guide.build(ctx);
  for (const protocol of guide.protocols) {
    const config = JSON.parse(code[protocol]!);
    const provider = config.provider.rrouter;
    assert.equal(config.model, "rrouter/" + ctx.model);
    assert.ok(provider.models[ctx.model]);
    assert.equal(
      provider.npm,
      protocol === "openai" ? "@ai-sdk/openai-compatible" : "@ai-sdk/anthropic",
    );
    assert.deepEqual(provider.options, { baseURL: ctx.openai, apiKey: "{env:RROUTER_API_KEY}" });
  }
  assert.match(env!.windows, /\$env:RROUTER_API_KEY/);
});
