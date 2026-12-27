import { expect, test } from "./gateway";

test("a provider outage offers retry without directing the operator to create an account", async ({ operator }) => {
  let offline = true;
  await operator.route("**/api/connections", (route) => offline
    ? route.fulfill({ status: 503, json: { error: { message: "Provider accounts unavailable" } } })
    : route.continue());
  await operator.goto("/app/providers");
  const alert = operator.getByRole("alert").filter({ hasText: "Provider accounts unavailable" });
  await expect(alert).toBeVisible();
  await expect(operator.getByRole("heading", { name: "Connect your first provider" })).toHaveCount(0);

  offline = false;
  await alert.getByRole("button", { name: "Retry" }).click();
  await expect(operator.getByRole("heading", { name: "Connect your first provider" })).toBeVisible();
  await expect(alert).toHaveCount(0);
});

test("the audit log distinguishes loading, failure and successful recovery", async ({ operator }) => {
  let fail = true;
  let release!: () => void;
  const ready = new Promise<void>((resolve) => { release = resolve; });
  await operator.route(/\/api\/audit(?:\?|$)/, async (route) => {
    await ready;
    if (fail) await route.fulfill({ status: 503, json: { error: { message: "Storage offline" } } });
    else await route.continue();
  });
  await operator.goto("/app/access/audit");
  await expect(operator.getByRole("status").filter({ hasText: "Loading audit events" })).toBeVisible();
  release();
  const alert = operator.getByRole("alert").filter({ hasText: "Could not load audit events" });
  await expect(alert).toContainText("Storage offline");
  await expect(operator.getByText("No audit events yet.", { exact: false })).toHaveCount(0);
  fail = false;
  await alert.getByRole("button", { name: "Retry" }).click();
  await expect(operator.getByRole("table")).toBeVisible();
  await expect(alert).toHaveCount(0);
});

test("usage keeps independent panels available when a trend request fails", async ({ operator }) => {
  let fail = true;
  await operator.route(/\/api\/usage\/series(?:\?|$)/, (route) => fail
    ? route.fulfill({ status: 503, json: { error: { message: "Trend unavailable" } } })
    : route.continue());
  await operator.goto("/app/usage");
  const alert = operator.getByRole("alert").filter({ hasText: "Could not load usage over time" });
  await expect(alert).toBeVisible();
  await expect(operator.getByRole("heading", { name: "Busy hours" })).toBeVisible();
  fail = false;
  await alert.getByRole("button", { name: "Retry" }).click();
  await expect(alert).toHaveCount(0);
  await expect(operator.getByRole("heading", { name: "Tokens, 30 days" })).toBeVisible();
});

test("audit category tabs issue one request per selection and paginate with before cursor", async ({ operator }) => {
  const requests: string[] = [];
  await operator.route(/\/api\/audit(?:\?|$)/, async (route) => {
    const url = new URL(route.request().url());
    requests.push(`${url.pathname}${url.search}`);
    const category = url.searchParams.get("category");
    const before = url.searchParams.get("before");
    if (category === "keys") {
      if (before) {
        await route.fulfill({
          status: 200,
          json: {
            data: [
              { id: 10, ts: 1700000010, kind: "key_deleted", actor: "Operator", ip: "127.0.0.1", detail: "older key" },
            ],
          },
        });
        return;
      }
      const page = Array.from({ length: 100 }, (_, i) => ({
        id: 200 - i,
        ts: 1700000200 - i,
        kind: "key_created",
        actor: "Operator",
        ip: "127.0.0.1",
        detail: `key-${200 - i}`,
      }));
      await route.fulfill({ status: 200, json: { data: page } });
      return;
    }
    await route.continue();
  });

  await operator.goto("/app/access/audit");
  await expect(operator.getByRole("table")).toBeVisible();
  expect(requests).toEqual(["/api/audit?limit=100"]);

  for (const [label, expected] of [
    ["Auth", "/api/audit?limit=100&category=auth"],
    ["Keys", "/api/audit?limit=100&category=keys"],
    ["Providers", "/api/audit?limit=100&category=providers"],
    ["Routing", "/api/audit?limit=100&category=routing"],
  ] as const) {
    const beforeCount = requests.length;
    await operator.getByRole("radio", { name: label, exact: true }).click();
    await expect.poll(() => requests.length).toBe(beforeCount + 1);
    expect(requests[requests.length - 1]).toBe(expected);
  }

  await operator.getByRole("radio", { name: "Keys", exact: true }).click();
  await expect(operator.getByText("100 matching events loaded, older ones are not loaded")).toBeVisible();
  const beforeLoadOlder = requests.length;
  await operator.getByRole("button", { name: "Load older events" }).click();
  await expect.poll(() => requests.length).toBe(beforeLoadOlder + 1);
  expect(requests[requests.length - 1]).toBe("/api/audit?limit=100&category=keys&before=101");
  await expect(operator.getByText("101 matching events loaded, which is the whole log")).toBeVisible();
});

test("token sign-in validates the admin token before storing it or leaving the form", async ({ page, gateway }) => {
  const setup = await page.request.post("/api/auth/setup", { data: {
    setup_code: gateway.setupCode, name: "Operator", email: "token-check@example.test",
    password: "test-only-dashboard-password",
  } });
  expect(setup.status()).toBe(201);
  await page.context().clearCookies();
  await page.addInitScript(() => localStorage.setItem("rrouter:setup-dismissed", "1"));

  await page.goto("/app/sign-in/token");
  const input = page.getByLabel("Admin token");
  await input.fill("wrong-token");
  await page.getByRole("button", { name: "Use token" }).click();

  const alert = page.getByRole("alert");
  await expect(alert).toContainText("Invalid admin token");
  await expect(page).toHaveURL(/\/app\/sign-in\/token$/);
  await expect(input).toHaveAttribute("aria-invalid", "true");
  await expect(input).toHaveValue("wrong-token");
  expect(await page.evaluate(() => sessionStorage.getItem("rrouter:admin-token"))).toBeNull();

  await input.fill("browser-fixture");
  await page.getByRole("button", { name: "Use token" }).click();
  await expect(page).toHaveURL(/\/app\/usage\/overview$/);
  expect(await page.evaluate(() => sessionStorage.getItem("rrouter:admin-token"))).toBe("browser-fixture");
});

test("admin gate shows a rejection notice, clears the stale token, and links back to sign-in", async ({ page, gateway }) => {
  const setup = await page.request.post("/api/auth/setup", { data: {
    setup_code: gateway.setupCode, name: "Operator", email: "gate-recovery@example.test",
    password: "test-only-dashboard-password",
  } });
  expect(setup.status()).toBe(201);
  await page.context().clearCookies();
  await page.addInitScript(() => localStorage.setItem("rrouter:setup-dismissed", "1"));

  await page.goto("/app/sign-in/token");
  await page.getByLabel("Admin token").fill("browser-fixture");
  await page.getByRole("button", { name: "Use token" }).click();
  await expect(page).toHaveURL(/\/app\/usage\/overview$/);

  await page.route("**/api/connections", (route) =>
    route.fulfill({ status: 401, json: { error: { message: "Admin token required" } } }));
  await page.goto("/app/providers");

  await expect(page.getByText("Admin token required", { exact: true })).toBeVisible();
  await expect(page.getByRole("alert")).toContainText("rejected or has expired");
  expect(await page.evaluate(() => sessionStorage.getItem("rrouter:admin-token"))).toBeNull();

  await page.getByRole("link", { name: "Sign in" }).click();
  await expect(page).toHaveURL(/\/app\/sign-in(\?next=%2Fproviders)?$/);
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
});

test("a rejected automatic layout save stops with its error on screen", async ({ operator }) => {
  const alias = await operator.request.post("/api/aliases", {
    data: { alias: "layout-loop", target: "openai/gpt-5" }, headers: { "x-rrouter-csrf": "1" },
  });
  expect(alias.ok()).toBe(true);
  let saves = 0;
  await operator.route("**/api/model-presets/*/layout", (route) => {
    saves += 1;
    return route.fulfill({ status: 400, json: { error: { message: "Storage refused the layout" } } });
  });
  await operator.clock.install();
  await operator.goto("/app/models");
  const alert = operator.getByRole("alert").filter({ hasText: "Could not save this layout" });
  await expect.poll(async () => {
    await operator.clock.runFor(300);
    return saves;
  }).toBeGreaterThan(0);
  await expect(alert).toContainText("Storage refused the layout");
  const settled = saves;
  for (let step = 0; step < 5; step += 1) await operator.clock.runFor(300);
  await expect(alert).toContainText("Storage refused the layout");
  expect(saves).toBe(settled);
});
