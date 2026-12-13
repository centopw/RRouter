import { createServer, type RequestListener } from "node:http";
import type { AddressInfo } from "node:net";
import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { expect } from "./gateway";
import type { Page } from "@playwright/test";

export const shots = join(import.meta.dirname, "../../../docs/screenshots");
export const swarmShots = process.env.HC_SWARM_DIR ? join(process.env.HC_SWARM_DIR, "shots") : join(shots, ".tmp");

const CATALOG = [
  "gpt-4.1", "gpt-4.1-mini", "gpt-5.6-luna", "o4-mini", "gpt-4o",
  "claude-sonnet-4-5", "claude-opus-4-1", "claude-haiku-4-5",
  "gemini-2.5-pro", "gemini-2.5-flash",
];

async function startUpstream() {
  const server = createServer(((req, res) => {
    res.setHeader("content-type", "application/json");
    if (req.url?.endsWith("/models")) {
      res.end(JSON.stringify({ object: "list", data: CATALOG.map((id) => ({ id, object: "model", owned_by: "example" })) }));
      return;
    }
    if (req.method === "POST" && req.url?.includes("/messages")) {
      res.end(JSON.stringify({
        id: "msg-demo", type: "message", role: "assistant", model: "claude-sonnet-4-5",
        content: [{ type: "text", text: "Hello from the gateway." }], stop_reason: "end_turn",
        usage: { input_tokens: 812, output_tokens: 96 },
      }));
      return;
    }
    if (req.method === "POST" && req.url?.includes("generateContent")) {
      res.end(JSON.stringify({
        candidates: [{ content: { role: "model", parts: [{ text: "Hello from the gateway." }] }, finishReason: "STOP" }],
        usageMetadata: { promptTokenCount: 812, candidatesTokenCount: 96, totalTokenCount: 908 },
      }));
      return;
    }
    if (req.method === "POST") {
      res.end(JSON.stringify({
        id: "chatcmpl-demo", object: "chat.completion", model: "gpt-4.1",
        choices: [{ index: 0, message: { role: "assistant", content: "Hello from the gateway." }, finish_reason: "stop" }],
        usage: { prompt_tokens: 812, completion_tokens: 96, total_tokens: 908 },
      }));
      return;
    }
    res.writeHead(404).end("{}");
  }) satisfies RequestListener);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return server;
}

export async function seed(operator: Page) {
  await mkdir(shots, { recursive: true });
  await operator.addInitScript(() => {
    window.localStorage.setItem("rrouter:theme", "dark");
    window.localStorage.setItem("rrouter:setup-dismissed", "1");
  });
  const post = async (path: string, data: object) => {
    const res = await operator.request.post(path, { data, headers: { "x-rrouter-csrf": "1" } });
    expect(res.ok(), path + " returned " + res.status()).toBeTruthy();
    return res.json();
  };

  for (const [name, description] of [
    ["Platform", "Internal tools and build pipelines"],
    ["Research", "Model evaluation and experiments"],
    ["Growth", "Product analytics and experiments"],
  ]) {
    await post("/api/teams", { name, description });
  }

  const key = await post("/api/keys", { name: "Development clients" });
  for (const name of ["CI smoke tests", "Evaluation runner", "Product copilot"]) await post("/api/keys", { name });

  for (const name of ["Client compatibility", "Response quality"]) {
    const suite = await post("/api/evals/suites", { name, description: "Gateway acceptance checks" });
    await post(`/api/evals/suites/${suite.data.id}/cases`, { name: "Greeting", input: "Hello", expected: "Hello" });
  }

  const upstream = await startUpstream();
  const addr = upstream.address() as AddressInfo;
  const base = `http://127.0.0.1:${addr.port}`;
  const cleanup = async () => {
    upstream.closeAllConnections();
    await new Promise<void>((resolve) => upstream.close(() => resolve()));
  };
  try {
    for (const [provider, label, url] of [
      ["openai", "Primary OpenAI", `${base}/v1/chat/completions`],
      ["anthropic", "Team Anthropic", `${base}/v1/messages`],
      ["gemini", "Vertex mirror", `${base}/v1/chat/completions`],
    ] as const) {
      await post("/api/connections", {
        provider, auth_type: "api_key", name: label,
        credentials: { api_key: "example-key", base_url_override: url },
      });
    }
    for (const model of ["openai/gpt-4.1", "openai/gpt-5.6-luna", "anthropic/claude-sonnet-4-5", "gemini/gemini-2.5-pro"]) {
      for (let i = 0; i < 4; i++) {
        const res = await operator.request.post("/v1/chat/completions", {
          headers: { authorization: "Bearer " + key.key },
          data: { model, messages: [{ role: "user", content: "Hello" }] },
        });
        expect(res.status(), model + ": " + (await res.text())).toBe(200);
      }
    }
    await post("/api/webhooks", {
      url: `${base}/hooks`, event_types: ["*"], secret_env: "RROUTER_ADMIN_TOKEN",
    });
    await post("/api/aliases", { alias: "fast", target: "openai/gpt-5.6-luna" });
  } catch (error) {
    await cleanup();
    throw error;
  }
  return cleanup;
}
