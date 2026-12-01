import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { test, expect } from "./gateway";

test("a new owner connects a provider, creates a key and verifies the first request", async ({
  page,
  gateway,
}) => {
  const model = "onboarding-chat";
  let rejectPing = true;
  const received: { model: string; auth?: string; prompt: string }[] = [];
  const upstream = createServer(async (req, res) => {
    res.setHeader("content-type", "application/json");
    if (req.url === "/v1/models") {
      res.end(
        JSON.stringify({ object: "list", data: [{ id: model, object: "model", owned_by: "example" }] }),
      );
      return;
    }
    if (req.method !== "POST" || req.url !== "/v1/chat/completions") {
      res.writeHead(404).end("{}");
      return;
    }
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(Buffer.from(chunk));
    const body = JSON.parse(Buffer.concat(chunks).toString());
    received.push({
      model: body.model,
      auth: req.headers.authorization,
      prompt: body.messages[0]?.content,
    });
    if (rejectPing) {
      res
        .writeHead(400)
        .end(JSON.stringify({ error: { message: "Example provider could not accept this request." } }));
      return;
    }
    res.end(
      JSON.stringify({
        id: "example-completion",
        object: "chat.completion",
        model,
        choices: [{ index: 0, message: { role: "assistant", content: "pong" }, finish_reason: "stop" }],
        usage: { prompt_tokens: 2, completion_tokens: 1, total_tokens: 3 },
      }),
    );
  });
  await new Promise<void>((resolve) => upstream.listen(0, "127.0.0.1", resolve));
  const { port } = upstream.address() as AddressInfo;
  try {
    await page.goto("/app/");
    await expect(page.getByRole("heading", { name: "Create your owner account" })).toBeVisible();
    await page.getByLabel("setup code", { exact: true }).fill(gateway.setupCode);
    await page.getByLabel("Full name").fill("Example Owner");
    await page.getByLabel("Email", { exact: true }).fill("owner@example.org");
    await page.getByLabel("Password", { exact: true }).fill("Only-for-this-test-2026");
    await page.getByRole("button", { name: "Create admin account" }).click();
    await expect(page.getByRole("heading", { name: "Save your recovery codes" })).toBeVisible();
    await expect(page.locator("main code")).toHaveCount(10);
    await page.getByRole("checkbox", { name: "I saved my recovery codes" }).check();
    await page.getByRole("button", { name: "Continue to setup" }).click();

    await page.getByRole("button", { name: /^Provider API key/ }).click();
    await page.getByRole("button", { name: /^api key provider/i }).click();
    await page.getByRole("option", { name: "OpenAI", exact: true }).click();
    await page.getByLabel("api key", { exact: true }).fill("example-upstream-key");
    await page.getByLabel("account label").fill("Local test account");
    await page.getByRole("button", { name: "Advanced" }).click();
    await page.getByLabel("base url override").fill(`http://127.0.0.1:${port}/v1/chat/completions`);
    await page.getByRole("button", { name: "Save provider account" }).click();
    await expect(page.getByRole("heading", { name: "Create a client key" })).toBeVisible();
    await page.getByLabel("key name").fill("Development laptop");
    const mint = page.waitForResponse(
      (res) => res.url().endsWith("/api/keys") && res.request().method() === "POST",
    );
    await page.getByRole("button", { name: "Create client key" }).click();
    const key = (await (await mint).json()) as { key: string; id: string };
    await expect(page.getByRole("heading", { name: "Save your client key" })).toBeVisible();
    await page.getByRole("button", { name: "Continue to first request" }).click();
    await expect(page.getByRole("button", { name: /^Model for first request/ })).toContainText(model);
    const send = page.getByRole("button", { name: "Send test request" });
    await send.click();
    await expect(
      page.getByText("Example provider could not accept this request.", { exact: false }).first(),
    ).toBeVisible();
    await expect(page.getByRole("heading", { name: "Send your first request" })).toBeVisible();
    rejectPing = false;
    const ping = page.waitForRequest((req) => req.url().endsWith("/v1/chat/completions"));
    await send.click();
    expect((await ping).headers().authorization).toBe("Bearer " + key.key);
    await expect(page.getByRole("heading", { name: "Your first request succeeded" })).toBeVisible();
    expect(received.at(-1)).toEqual({ model, auth: "Bearer example-upstream-key", prompt: "ping" });
    await page.getByRole("button", { name: "Configure a client" }).click();
    await expect(page.getByRole("heading", { name: "Quick start", exact: true })).toBeVisible();
    await expect(page.getByRole("button", { name: /^Choose model/ })).toContainText(model);

    // An operator can verify a different client from a terminal. A successful request on
    // the previous key must not finish this second setup.
    await page.goto("/app/setup");
    await page.getByRole("button", { name: "Use this account" }).click();
    const secondMint = page.waitForResponse(
      (res) => res.url().endsWith("/api/keys") && res.request().method() === "POST",
    );
    await page.getByRole("button", { name: "Create client key" }).click();
    const secondKey = (await (await secondMint).json()) as { key: string; id: string };
    expect(secondKey.id).not.toBe(key.id);
    const poll = page.waitForResponse((res) => {
      const url = new URL(res.url());
      return url.pathname === "/api/usage" && url.searchParams.get("key_id") === secondKey.id;
    });
    await page.getByRole("button", { name: "Continue to first request" }).click();
    expect((await poll).ok()).toBe(true);
    await expect(page.getByRole("heading", { name: "Send your first request" })).toBeVisible();
    const fromClient = await page.request.post("/v1/chat/completions", {
      headers: { authorization: "Bearer " + secondKey.key },
      data: { model: "openai/" + model, messages: [{ role: "user", content: "ping" }] },
    });
    expect(fromClient.ok()).toBe(true);
    await expect(page.getByRole("heading", { name: "Your first request succeeded" })).toBeVisible();
  } finally {
    upstream.closeAllConnections();
    await new Promise<void>((resolve, reject) =>
      upstream.close((error) => (error ? reject(error) : resolve())),
    );
  }
});
