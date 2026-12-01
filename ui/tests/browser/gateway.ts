import { expect, test as base, type Page } from "@playwright/test";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

export { expect };

type Gateway = { url: string; setupCode: string };
const binary = process.env.RR ?? fileURLToPath(new URL("../../../target/release/rrouter", import.meta.url));

export const test = base.extend<{ gateway: Gateway; operator: Page }>({
  gateway: async ({}, use) => {
    const dir = await mkdtemp(join(tmpdir(), "rrouter-browser-"));
    const child = spawn(binary, [], {
      cwd: dir,
      env: {
        PATH: process.env.PATH, RUST_LOG: "info", RROUTER_HOST: "127.0.0.1",
        RROUTER_PORT: "0", RROUTER_DATA_DIR: dir, RROUTER_ADMIN_TOKEN: "browser-fixture",
        // Only the loopback gateway and test providers should receive fixture traffic.
        HTTPS_PROXY: "http://127.0.0.1:1", HTTP_PROXY: "http://127.0.0.1:1", NO_PROXY: "127.0.0.1,localhost",
      },
      stdio: ["ignore", "pipe", "pipe"],
    });
    const closed = once(child, "close").catch(() => undefined);
    try {
      let recentOutput = "";
      const url = await new Promise<string>((resolve, reject) => {
        const inspect = (chunk: Buffer) => {
          recentOutput = (recentOutput + chunk.toString()).slice(-2048);
          const match = /listening on (http:\/\/127\.0\.0\.1:[1-9]\d*)/.exec(recentOutput);
          if (match) resolve(match[1]!);
        };
        child.stdout.on("data", inspect);
        child.stderr.on("data", inspect);
        child.once("error", reject);
        child.once("exit", (code) => reject(new Error("Gateway exited during startup (" + code + ")")));
      });
      const setupCode = (await readFile(join(dir, "setup-code.txt"), "utf8")).trim();
      await use({ url, setupCode });
    } finally {
      child.kill();
      await closed;
      await rm(dir, { recursive: true, force: true });
    }
  },
  page: async ({ page }, use) => {
    await page.route(/^https?:\/\//, async (route) => {
      const host = new URL(route.request().url()).hostname;
      if (host === "127.0.0.1" || host === "localhost") await route.continue();
      else await route.abort();
    });
    await use(page);
  },
  baseURL: async ({ gateway }, use) => use(gateway.url),
  operator: async ({ page, gateway }, use) => {
    const response = await page.request.post("/api/auth/setup", { data: {
      setup_code: gateway.setupCode, name: "Operator", email: "operator@example.test",
      password: "test-only-dashboard-password",
    } });
    expect(response.status()).toBe(201);
    await page.addInitScript(() => localStorage.setItem("rrouter:setup-dismissed", "1"));
    await use(page);
  },
});
