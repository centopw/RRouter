import { createServer } from "node:http";
import { join } from "node:path";
import { test, expect } from "./gateway";

test("operator screens show configured accounts, activity, and team resources", async ({ operator }) => {
  const directory = process.env.RROUTER_SCREENSHOT_DIR;
  const post = async (path: string, data: object) => {
    const res = await operator.request.post(path, { data, headers: { "x-rrouter-csrf": "1" } });
    expect(res.ok(), path + " returned " + res.status()).toBeTruthy();
    return res.json();
  };
  for (const [name, description] of [["Platform", "Internal tools and build pipelines"], ["Research", "Model evaluation and experiments"]]) {
    await post("/api/teams", { name, description });
  }
  const key = await post("/api/keys", { name: "Development clients" });
  for (const name of ["CI smoke tests", "Evaluation runner"]) await post("/api/keys", { name });
  for (const name of ["Client compatibility", "Response quality"]) {
    const suite = await post("/api/evals/suites", { name, description: "Gateway acceptance checks" });
    await post(`/api/evals/suites/${suite.data.id}/cases`, { name: "Greeting", input: "Hello", expected: "Hello" });
  }
  const upstream = createServer((req, res) => {
    const isChat = req.url === "/v1/chat/completions";
    const payload = isChat ? {
      id: "fixture", model: "gpt-4.1", object: "chat.completion",
      choices: [{ index: 0, message: { role: "assistant", content: "Hello" }, finish_reason: "stop" }],
      usage: { prompt_tokens: 16, completion_tokens: 2, total_tokens: 18 },
    } : { data: [{ id: "gpt-4.1" }] };
    res.setHeader("content-type", "application/json");
    res.end(JSON.stringify(payload));
  });
  await new Promise<void>((resolve) => upstream.listen(0, "127.0.0.1", resolve));
  try {
    const addr = upstream.address();
    if (!addr || typeof addr === "string") throw new Error("Missing upstream port");
    await post("/api/connections", { provider: "openai", auth_type: "api_key", name: "Development",
      credentials: { api_key: "example", base_url_override: `http://127.0.0.1:${addr.port}/v1/chat/completions` },
    });
    for (let i = 0; i < 4; i++) {
      const response = await operator.request.post("/v1/chat/completions", {
        headers: { authorization: "Bearer " + key.key },
        data: { model: "openai/gpt-4.1", messages: [{ role: "user", content: "Hello" }] },
      });
      expect(response.status()).toBe(200);
    }
    await post("/api/webhooks", { url: "https://alerts.example.test/gateway", event_types: ["*"], secret_env: "WEBHOOK_SIGNING_KEY" });
    for (const [file, route, text] of [
      ["activity", "activity", "gpt-4.1"], ["evals", "playground/evals", "Client compatibility"],
      ["keys", "access/keys", "Development clients"], ["teams", "access/teams", "Research"],
      ["webhooks", "system/webhooks", "alerts.example.test"], ["webhooks-mobile", "system/webhooks", "alerts.example.test"],
    ] as const) {
      if (file.endsWith("mobile")) await operator.setViewportSize({ width: 390, height: 844 });
      await operator.goto("/app/" + route);
      await expect(operator.locator("main").getByText(text, { exact: false }).filter({ visible: true }).first()).toBeVisible();
      if (directory) await operator.screenshot({ path: join(directory, file + ".png"), animations: "disabled" });
    }
  } finally {
    upstream.closeAllConnections();
    await new Promise<void>((resolve) => upstream.close(() => resolve()));
  }
});
