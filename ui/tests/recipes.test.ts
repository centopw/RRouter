import assert from "node:assert/strict";
import test from "node:test";
import {
  CATEGORIES,
  CATEGORY_LABELS,
  OSES,
  RECIPES,
  type OS,
  type Protocol,
  type Recipe,
} from "../src/pages/quickstart/recipes.ts";

const CTX = {
  origin: "https://gateway.example.test",
  openai: "https://gateway.example.test/v1",
  key: "sk-rr-0123456789",
  model: "openai/gpt-4.1",
};

function recipe(id: string): Recipe {
  const found = RECIPES.find((entry) => entry.id === id);
  assert.ok(found, `recipe ${id} exists`);
  return found;
}

function protocolCode(id: string, protocol: Protocol): string {
  const code = recipe(id).build(CTX).code[protocol];
  assert.ok(code, `recipe ${id} emits ${protocol} configuration`);
  return code;
}

test("the tested flag marks exactly the recipes whose snippet text is asserted here", () => {
  const tested = RECIPES.filter((entry) => entry.tested).map((entry) => entry.id);
  assert.deepEqual(tested.sort(), [
    "anthropic-sdk",
    "claude-code",
    "codex",
    "omp",
    "openai-sdk",
    "opencode",
  ]);
});

test("every recipe is uniquely addressable and builds every protocol it offers", () => {
  const ids = RECIPES.map((entry) => entry.id);
  assert.equal(new Set(ids).size, ids.length, "recipe ids are unique");
  for (const entry of RECIPES) {
    assert.ok(entry.name.trim() !== "", `${entry.id} has a name`);
    assert.ok(entry.protocols.length > 0, `${entry.id} offers a protocol`);
    const content = entry.build(CTX);
    assert.ok(content.steps.length >= 2, `${entry.id} explains the steps`);
    for (const protocol of entry.protocols) {
      const code = content.code[protocol];
      assert.ok(code !== undefined && code !== "", `${entry.id} emits ${protocol}`);
      assert.ok(content.steps.length > 0);
    }
    if (content.file) {
      for (const os of OSES as OS[]) {
        assert.ok(content.file[os] !== "", `${entry.id} names the ${os} file`);
      }
    }
  }
});

test("a pasted key reaches every recipe and the OpenAI recipes carry the /v1 base URL", () => {
  for (const entry of RECIPES) {
    const content = entry.build(CTX);
    for (const protocol of entry.protocols) {
      assert.ok((content.code[protocol] ?? "") !== "", `${entry.id} emits ${protocol}`);
    }
    const inCode = Object.values(content.code).some((code) => code?.includes(CTX.key));
    const env = content.env;
    const inEnv = env !== undefined && (OSES as OS[]).every((os) => env[os].includes(CTX.key));
    assert.ok(inCode || inEnv, `${entry.id} carries the key in its file or its environment`);
  }
  assert.ok(protocolCode("cursor", "openai").includes(CTX.openai));
  assert.ok(protocolCode("cline", "openai").includes(CTX.openai));
  assert.ok(protocolCode("openai-sdk", "openai").includes(`base_url="${CTX.openai}"`));
  assert.ok(protocolCode("anthropic-sdk", "anthropic").includes(`base_url="${CTX.origin}"`));
});

test("omp writes one provider per wire format and never mixes them", () => {
  const openai = protocolCode("omp", "openai");
  const anthropic = protocolCode("omp", "anthropic");
  assert.ok(openai.includes("api: openai-completions"));
  assert.ok(openai.includes(`baseUrl: ${CTX.openai}`));
  assert.ok(!openai.includes("anthropic-messages"));
  assert.ok(anthropic.includes("api: anthropic-messages"));
  assert.ok(anthropic.includes(`baseUrl: ${CTX.origin}`));
});

test("claude code settings stay valid JSON with the origin as the base URL", () => {
  const settings = JSON.parse(protocolCode("claude-code", "anthropic")) as {
    env: Record<string, string>;
  };
  assert.equal(settings.env.ANTHROPIC_BASE_URL, CTX.origin);
  assert.equal(settings.env.ANTHROPIC_AUTH_TOKEN, CTX.key);
  assert.equal(settings.env.ANTHROPIC_MODEL, CTX.model);
});

test("codex config points the responses wire at the gateway", () => {
  const toml = protocolCode("codex", "openai");
  assert.ok(toml.includes(`base_url = "${CTX.openai}"`));
  assert.ok(toml.includes('wire_api = "responses"'));
  assert.ok(toml.includes('env_key = "RROUTER_API_KEY"'));
  assert.ok(toml.includes(`model = "${CTX.model}"`));
});

test("opencode config registers the gateway as a provider for both wire formats", () => {
  const openai = JSON.parse(protocolCode("opencode", "openai")) as {
    model: string;
    provider: Record<string, { npm: string; options: { baseURL: string; apiKey: string } }>;
  };
  const anthropic = JSON.parse(protocolCode("opencode", "anthropic")) as {
    provider: Record<string, { npm: string }>;
  };
  assert.equal(openai.model, `rrouter/${CTX.model}`);
  assert.equal(openai.provider.rrouter?.options.baseURL, CTX.openai);
  assert.equal(openai.provider.rrouter?.options.apiKey, "{env:RROUTER_API_KEY}");
  assert.equal(openai.provider.rrouter?.npm, "@ai-sdk/openai-compatible");
  assert.equal(anthropic.provider.rrouter?.npm, "@ai-sdk/anthropic");
});

test("the SDK recipes send the gateway key, not an upstream key", () => {
  const python = protocolCode("openai-sdk", "openai");
  assert.ok(python.includes("chat.completions.create"));
  assert.ok(python.includes(`api_key="${CTX.key}"`));
  assert.ok(python.includes(`model="${CTX.model}"`));
  const anthropic = protocolCode("anthropic-sdk", "anthropic");
  assert.ok(anthropic.includes("client.messages.create"));
  assert.ok(anthropic.includes(`api_key="${CTX.key}"`));
});

test("aider, continue and zed point at the gateway without pretending to be tested", () => {
  for (const id of ["aider", "continue", "zed"]) {
    assert.equal(recipe(id).tested, false, `${id} is not asserted end to end`);
  }
  const aider = protocolCode("aider", "openai");
  assert.ok(aider.includes(`openai-api-base: ${CTX.openai}`));
  assert.ok(aider.includes(`model: openai/${CTX.model}`));
  const cont = protocolCode("continue", "openai");
  assert.ok(cont.includes(`apiBase: ${CTX.openai}`));
  assert.ok(cont.includes(`model: ${CTX.model}`));
  const zed = JSON.parse(protocolCode("zed", "openai")) as {
    language_models: { openai: { api_url: string; available_models: Array<{ name: string }> } };
  };
  assert.equal(zed.language_models.openai.api_url, CTX.openai);
  assert.equal(zed.language_models.openai.available_models[0]?.name, CTX.model);
  const env = recipe("zed").build(CTX).env as Record<OS, string>;
  assert.ok(env.macos.includes("OPENAI_API_KEY"));
});

test("every recipe declares a known category and a one-line description", () => {
  for (const entry of RECIPES) {
    assert.ok(CATEGORY_LABELS[entry.category], `${entry.id} has a known category`);
    assert.ok(entry.description.trim().length > 20, `${entry.id} describes itself`);
    assert.ok(!entry.description.includes("\n"), `${entry.id} description is one line`);
  }
  const counts = CATEGORIES.map((entry) => ({
    id: entry.id,
    count: RECIPES.filter((recipe) => recipe.category === entry.id).length,
  }));
  assert.deepEqual(counts, [
    { id: "cli", count: 7 },
    { id: "ide", count: 8 },
    { id: "sdk", count: 4 },
  ]);
  assert.equal(RECIPES.length, 19);
});

test("the new CLI recipes export the endpoint and key the tool reads", () => {
  assert.equal(recipe("antigravity").category, "cli");
  const antigravity = protocolCode("antigravity", "openai");
  assert.ok(antigravity.includes(`OPENAI_BASE_URL=${CTX.openai}`));
  assert.ok(antigravity.includes(`OPENAI_API_KEY=${CTX.key}`));
  assert.ok(antigravity.includes(`OPENAI_MODEL=${CTX.model}`));
  const antigravityAnthropic = protocolCode("antigravity", "anthropic");
  assert.ok(antigravityAnthropic.includes(`ANTHROPIC_BASE_URL=${CTX.origin}`));
  assert.ok(antigravityAnthropic.includes(`ANTHROPIC_AUTH_TOKEN=${CTX.key}`));

  assert.equal(recipe("gemini-cli").category, "cli");
  const gemini = protocolCode("gemini-cli", "openai");
  assert.ok(gemini.includes(`GOOGLE_GEMINI_BASE_URL=${CTX.origin}`));
  assert.ok(gemini.includes(`GEMINI_API_KEY=${CTX.key}`));
  assert.ok(gemini.includes(`GEMINI_MODEL=${CTX.model}`));

  assert.equal(recipe("qwen-code").category, "cli");
  const qwen = protocolCode("qwen-code", "openai");
  assert.ok(qwen.includes(`OPENAI_BASE_URL=${CTX.openai}`));
  assert.ok(qwen.includes(`OPENAI_API_KEY=${CTX.key}`));
  assert.ok(qwen.includes(`OPENAI_MODEL=${CTX.model}`));
  assert.ok(recipe("qwen-code").build(CTX).file?.macos.includes(".qwen"));
});

test("the new IDE recipes paste the base URL for each wire format they offer", () => {
  assert.equal(recipe("windsurf").category, "ide");
  assert.ok(protocolCode("windsurf", "openai").includes(`Base URL: ${CTX.openai}`));
  assert.ok(protocolCode("windsurf", "openai").includes(`API key: ${CTX.key}`));

  for (const id of ["roo-code", "kilo-code"]) {
    assert.equal(recipe(id).category, "ide");
    const openai = protocolCode(id, "openai");
    assert.ok(openai.includes("Provider: OpenAI Compatible"));
    assert.ok(openai.includes(`Base URL: ${CTX.openai}`));
    assert.ok(openai.includes(`Model ID: ${CTX.model}`));
    const anthropic = protocolCode(id, "anthropic");
    assert.ok(anthropic.includes("Provider: Anthropic"));
    assert.ok(anthropic.includes(`Base URL: ${CTX.origin}`));
  }
});

test("the curl recipe hits both endpoints with the matching auth header", () => {
  assert.equal(recipe("curl").category, "sdk");
  const openai = protocolCode("curl", "openai");
  assert.ok(openai.includes(`curl -sS ${CTX.openai}/chat/completions`));
  assert.ok(openai.includes(`Authorization: Bearer ${CTX.key}`));
  assert.ok(openai.includes(`"model": "${CTX.model}"`));
  const anthropic = protocolCode("curl", "anthropic");
  assert.ok(anthropic.includes(`curl -sS ${CTX.origin}/v1/messages`));
  assert.ok(anthropic.includes(`x-api-key: ${CTX.key}`));
  assert.ok(anthropic.includes("anthropic-version: 2023-06-01"));
  assert.ok(anthropic.includes('"max_tokens": 256'));
});
