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
  await expect(operator.getByText("100 matching events loaded · older events are not loaded")).toBeVisible();
  const beforeLoadOlder = requests.length;
  await operator.getByRole("button", { name: "Load older events" }).click();
  await expect.poll(() => requests.length).toBe(beforeLoadOlder + 1);
  expect(requests[requests.length - 1]).toBe("/api/audit?limit=100&category=keys&before=101");
  await expect(operator.getByText("101 matching events loaded · that is the whole log")).toBeVisible();
});
