import { readFile } from "node:fs/promises";
import { test, expect } from "./gateway";
import { seed } from "./readme-fixtures";
import type { UpdateStatus } from "../../src/lib/api";

const pages = [
  ["activity", "Usage Overview"], ["quickstart", "Quick start"], ["usage", "Usage Overview"],
  ["usage/overview", "Usage Overview"], ["usage/requests", "Usage Overview"],
  ["providers", "Providers"], ["models", "Models"], ["free-mode", "Free mode"],
  ["compression", "Compression"], ["capability/search", "Search"],
  ["capability/rerank", "Rerank"], ["capability/embeddings", "Embeddings"],
  ["playground/chat", "Playground"], ["playground/templates", "Templates"], ["playground/evals", "Evals"],
  ["routing/presets", "Presets"], ["routing/combos", "Combos"], ["routing/aliases", "Aliases"],
  ["routing/topology", "Topology"], ["access/keys", "API keys"], ["access/teams", "Teams"],
  ["access/users", "Users"], ["access/audit", "Audit"], ["system/health", "Health"],
  ["system/logs", "System logs"], ["system/webhooks", "Webhooks"], ["settings/general", "General"],
  ["settings/runtime", "Runtime"], ["settings/profile", "Profile"], ["settings/appearance", "Appearance"],
  ["settings/security", "Security"], ["settings/sessions", "Sessions"],
] as const;

for (const [name, width, height] of [["desktop", 1440, 900], ["phone", 390, 844]] as const) {
  test(`all signed-in pages render at ${name} width`, async ({ operator }) => {
    test.setTimeout(120_000);
    await operator.setViewportSize({ width, height });
    const errors: string[] = [];
    operator.on("pageerror", (error) => errors.push(error.message));
    for (const [route, title] of pages) {
      await test.step(route, async () => {
        await operator.goto("/app/" + route);
        await expect(operator.getByRole("heading", { level: 1, name: title, exact: true })).toBeVisible();
        const fits = await operator.locator("main").first().evaluate((main) =>
          main.scrollWidth <= main.clientWidth + 1 && document.documentElement.scrollWidth <= innerWidth + 1,
        );
        expect.soft(fits, route + " fits viewport").toBe(true);
      });
    }
    expect(errors).toEqual([]);
  });
}

test("the gateway serves the current build, including direct links", async ({ operator }) => {
  const entry = await readFile(new URL("../../dist/index.html", import.meta.url), "utf8");
  const response = await operator.request.get("/app/models");
  expect(response.ok()).toBe(true);
  expect(await response.text()).toBe(entry);
  await operator.goto("/app/routing/providers?team=design#accounts");
  await expect(operator).toHaveURL(/\/app\/providers\?team=design#accounts$/);
});

test("a default route can be saved, reopened, and cleared without finding a provider drawer", async ({ operator }) => {
  await operator.goto("/app/capability/search");
  const field = operator.getByLabel("Provider or model", { exact: true });
  await field.fill("openai");
  await operator.getByRole("button", { name: "Save default" }).click();
  await expect(operator.getByText("Default route saved", { exact: true }).first()).toBeVisible();
  await operator.reload();
  await expect(field).toHaveValue("openai");
  await field.fill("");
  await operator.getByRole("button", { name: "Clear default" }).click();
  await expect(operator.getByRole("button", { name: "Save default" })).toBeDisabled();
  await operator.reload();
  await expect(field).toHaveValue("");
});

test("keyboard users can filter, select and reopen a long list", async ({ operator }) => {
  await operator.goto("/app/quickstart");
  const client = operator.getByRole("button", { name: /^Choose client/ });
  await client.focus();
  await operator.keyboard.press("ArrowDown");
  const filter = operator.getByRole("combobox", { name: /filter choose client/i });
  await expect(filter).toBeFocused();
  await filter.fill("no matching client");
  await expect(
    operator.getByRole("listbox", { name: "Choose client" }).getByText("No matching options"),
  ).toBeVisible();
  await filter.fill("Codex CLI");
  await expect(operator.getByRole("option")).toHaveCount(1);
  await filter.press("Enter");
  await expect(client).toBeFocused();
  await expect(client).toContainText("Codex CLI");
  await client.press("Enter");
  await expect(filter).toHaveValue("");
  await filter.press("Escape");
  await expect(client).toBeFocused();
});

test("a reader opens the mobile menu and reaches their own settings", async ({ operator, browser, gateway }) => {
  const response = await operator.request.post("/api/users/invites", {
    headers: { "x-rrouter-csrf": "1" }, data: { email: "reader@example.test", role: "viewer" },
  });
  expect(response.status()).toBe(201);
  const { token } = await response.json();
  const reader = await browser.newContext({ baseURL: gateway.url, viewport: { width: 390, height: 844 } });
  try {
    const signup = await reader.request.post("/api/auth/signup", {
      data: { token, name: "Reader", password: "reader-fixture-password" },
    });
    expect(signup.status()).toBe(201);
    const page = await reader.newPage();
    await page.goto("/app/activity");
    await page.getByRole("button", { name: "Open navigation" }).click();
    const navigation = page.getByRole("dialog", { name: "Navigation" });
    await expect(navigation.getByRole("link", { name: "API keys" })).toHaveCount(0);
    await navigation.getByRole("link", { name: "Settings" }).click();
    await expect(page.getByRole("heading", { name: "Profile", exact: true })).toBeVisible();
    await expect(page.getByRole("dialog")).toHaveCount(0);
  } finally {
    await reader.close();
  }
});

test("Escape cancels a destructive confirmation and returns focus to the action", async ({ operator }) => {
  const response = await operator.request.post("/api/aliases", {
    data: { alias: "review", target: "openai/gpt-4.1" }, headers: { "x-rrouter-csrf": "1" },
  });
  expect(response.ok()).toBe(true);
  await operator.goto("/app/routing/aliases");
  const remove = operator.getByRole("button", { name: /delete/i }).first();
  await remove.click();
  const confirm = operator.getByRole("alertdialog");
  await expect(confirm.getByRole("button", { name: "Cancel" })).toBeFocused();
  await operator.keyboard.press("Control+k");
  await expect(operator.getByRole("dialog")).toHaveCount(0);
  await operator.keyboard.press("Escape");
  await expect(confirm).toHaveCount(0);
  await expect(remove).toBeFocused();
});

test("appearance preferences survive a page reload", async ({ operator }) => {
  await operator.goto("/app/settings/appearance");
  await operator.getByRole("radio", { name: "Dark", exact: true }).click();
  await operator.getByRole("radio", { name: "Compact", exact: true }).click();
  await operator.reload();
  await expect(operator.locator("html")).toHaveAttribute("data-theme", "dark");
  await expect(operator.locator("html")).toHaveAttribute("data-density", "compact");
});

test("Runtime fits phone width after a long deployment command loads", async ({ operator }) => {
  const command = "docker compose --project-name rrouter-production-gateway pull && docker compose --project-name rrouter-production-gateway up -d";
  await operator.route("**/api/update", async (route) => {
    const response = await route.fetch();
    const status: UpdateStatus = await response.json();
    await route.fulfill({
      response,
      json: {
        ...status,
        deployment: {
          kind: "docker",
          label: "Docker",
          automatic: false,
          can_download: false,
          detail: "Pull the new image and recreate the container on the host.",
          command,
        },
        options: { ...status.options, auto_check: false },
      },
    });
  });

  await operator.setViewportSize({ width: 390, height: 844 });
  await operator.goto("/app/settings/runtime");
  await expect(operator.getByText(command, { exact: true })).toBeVisible();
  const { mainScroll, mainWidth, documentScroll, viewportWidth } = await operator.locator("main").first().evaluate((main) => ({
    mainScroll: main.scrollWidth,
    mainWidth: main.clientWidth,
    documentScroll: document.documentElement.scrollWidth,
    viewportWidth: innerWidth,
  }));
  expect(mainScroll).toBeLessThanOrEqual(mainWidth + 1);
  expect(documentScroll).toBeLessThanOrEqual(viewportWidth + 1);
});

test("the old Requests route lands on the overview log without attribution", async ({ operator }) => {
  await operator.goto("/app/usage/requests?range=7d&provider=openai");
  await expect(operator).toHaveURL(/\/app\/usage\/overview\?range=7d&provider=openai$/);
  await expect(operator.getByRole("heading", { level: 2, name: "Requests", exact: true })).toBeVisible();
  await expect(operator.getByRole("heading", { name: /Attribution/ })).toHaveCount(0);
});

test("the overview request log pages, opens the inspector, and leaves the shell usable", async ({ operator }) => {
  const done = await seed(operator);
  try {
    await operator.goto("/app/usage/overview");
    await expect(operator.getByRole("heading", { level: 2, name: "Requests", exact: true })).toBeVisible();
    await expect(operator.getByText(/1–10 of 16 requests/).filter({ visible: true })).toBeVisible();
    await operator.getByRole("button", { name: "Next page" }).filter({ visible: true }).click();
    await expect(operator.getByText(/11–16 of 16 requests/).filter({ visible: true })).toBeVisible();

    await operator.locator("tbody tr").first().click();
    await expect(operator.getByRole("dialog")).toBeVisible();
    const nav = operator.locator("aside").getByRole("link", { name: "Models", exact: true });
    await expect(nav).toBeVisible();
    await nav.click();
    await expect(operator).toHaveURL(/\/app\/models$/);
    await expect(operator.getByRole("dialog")).toHaveCount(0);
  } finally {
    await done();
  }
});

test("the request inspector keeps the phone header and navigation toggle visible", async ({ operator }) => {
  const done = await seed(operator);
  try {
    await operator.setViewportSize({ width: 390, height: 844 });
    await operator.goto("/app/usage/overview");
    await operator.locator('ul[aria-label="request log"] li button').first().click();
    const dialog = operator.getByRole("dialog");
    await expect(dialog).toBeVisible();
    const box = await dialog.boundingBox();
    expect(box?.width).toBe(390);
    expect(box?.y).toBe(56);
    await expect(operator.getByRole("button", { name: "Open navigation" })).toBeVisible();
  } finally {
    await done();
  }
});
