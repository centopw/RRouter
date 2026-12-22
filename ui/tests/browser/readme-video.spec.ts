import { mkdir, rm } from "node:fs/promises";
import { join } from "node:path";
import { test, expect } from "./gateway";
import { seed, swarmShots } from "./readme-fixtures";

test("record a dashboard walkthrough for the README preview", async ({ browser, operator, gateway }) => {
  test.setTimeout(150_000);
  await mkdir(swarmShots, { recursive: true });
  const done = await seed(operator);
  const videoDir = join(swarmShots, "video");
  await mkdir(videoDir, { recursive: true });
  const context = await browser.newContext({
    baseURL: gateway.url, viewport: { width: 1440, height: 900 },
    recordVideo: { dir: videoDir, size: { width: 1440, height: 900 } },
  });
  try {
    await context.addInitScript(() => {
      window.localStorage.setItem("rrouter:theme", "dark");
      window.localStorage.setItem("rrouter:setup-dismissed", "1");
    });
    const page = await context.newPage();
    const login = await page.request.post("/api/auth/login", {
      data: { email: "operator@example.test", password: "test-only-dashboard-password" },
    });
    expect(login.ok()).toBeTruthy();
    for (const route of ["usage/overview", "models", "providers"]) {
      await page.goto("/app/" + route);
      await expect(page.locator("main")).toBeVisible();
      await page.waitForTimeout(2600);
    }
    await page.goto("/app/usage/overview");
    await page.waitForTimeout(600);
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await page.keyboard.type("gpt", { delay: 140 });
    await page.waitForTimeout(2600);
    const video = page.video();
    await context.close();
    if (video) await video.saveAs(join(swarmShots, "readme-walkthrough.webm"));
  } finally {
    await done();
    await rm(videoDir, { recursive: true, force: true });
  }
});
