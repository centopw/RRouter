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
  await expect(operator.getByText("Recent Activity", { exact: true })).toBeVisible();
  fail = false;
  await alert.getByRole("button", { name: "Retry" }).click();
  await expect(alert).toHaveCount(0);
  await expect(operator.getByText("Usage Trend", { exact: true })).toBeVisible();
});
