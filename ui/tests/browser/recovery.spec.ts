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
  const alert = operator.getByRole("alert").filter({ hasText: "Could not load usage trend" });
  await expect(alert).toBeVisible();
  await expect(operator.getByText("Quota Alerts", { exact: true })).toBeVisible();
  fail = false;
  await alert.getByRole("button", { name: "Retry" }).click();
  await expect(alert).toHaveCount(0);
  await expect(operator.getByText("Usage Trend", { exact: true })).toBeVisible();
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
  await page.getByRole("link", { name: "Providers" }).first().click();

  await expect(page.getByText("Admin token required", { exact: true })).toBeVisible();
  await expect(page.getByRole("alert")).toContainText("rejected or has expired");
  expect(await page.evaluate(() => sessionStorage.getItem("rrouter:admin-token"))).toBeNull();

  await page.getByRole("link", { name: "Sign in" }).click();
  await expect(page).toHaveURL(/\/app\/sign-in$/);
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
});
