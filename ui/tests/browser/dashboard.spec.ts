import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { test, expect } from "./gateway";
import { seed, swarmShots } from "./readme-fixtures";
import type { SystemResources, UpdateStatus } from "../../src/lib/api";

const pages = [
  ["activity", "Usage"], ["quickstart", "Quick start"], ["usage", "Usage"],
  ["usage/overview", "Usage"], ["usage/context", "Usage"], ["usage/requests", "Usage"],
  ["providers", "Providers"], ["models", "Models"], ["free-mode", "Free mode"],
  ["compression", "Compression"], ["capability/search", "Search"],
  ["capability/rerank", "Rerank"], ["capability/embeddings", "Embeddings"],
  ["playground/chat", "Playground"], ["playground/templates", "Templates"], ["playground/evals", "Evals"],
  ["routing/presets", "Presets"], ["combos", "Combos"], ["routing/aliases", "Aliases"],
  ["routing/topology", "Topology"], ["access/keys", "API keys"], ["access/teams", "Teams"],
  ["access/users", "Users"], ["access/audit", "Audit"], ["system/health", "Health"],
  ["system/logs", "System logs"], ["system/webhooks", "Webhooks"], ["settings/general", "General"],
  ["settings/runtime", "Runtime"], ["settings/resources", "Resources"], ["settings/profile", "Profile"],
  ["settings/appearance", "Appearance"],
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
  await expect(operator.getByText("Default saved", { exact: true }).first()).toBeVisible();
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
    await page.getByRole("button", { name: "More" }).click();
    const navigation = page.getByRole("dialog", { name: "More" });
    await expect(page.getByRole("link", { name: "API keys" })).toHaveCount(0);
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

test("the chosen theme survives a page reload", async ({ operator }) => {
  await operator.goto("/app/settings/appearance");
  await operator.getByText("Dark", { exact: true }).click();
  await expect(operator.getByRole("radio", { name: "Dark", exact: true })).toBeChecked();
  await operator.reload();
  await expect(operator.locator("html")).toHaveAttribute("data-theme", "dark");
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

test("Resources fits phone width after the disk warning names a long data directory", async ({ operator }) => {
  const dataDir = "/srv/rrouter/production/data/" + "0123456789abcdef".repeat(12);
  await operator.route("**/api/system/resources", async (route) => {
    const response = await route.fetch();
    const status: SystemResources = await response.json();
    await route.fulfill({
      response,
      json: {
        ...status,
        storage: {
          ...status.storage,
          data_dir: {
            path: dataDir,
            used_bytes: 40_000_000_000,
            disk_free_bytes: 1_000_000_000,
            disk_total_bytes: 100_000_000_000,
          },
        },
      },
    });
  });

  await operator.setViewportSize({ width: 390, height: 844 });
  await operator.goto("/app/settings/resources");
  await expect(operator.getByText("The filesystem is nearly full")).toBeVisible();
  await expect(operator.getByText(dataDir, { exact: false }).first()).toBeVisible();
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

test("the overview request log pages, opens the inspector, and leaves the shell usable", async ({
  operator,
}) => {
  const done = await seed(operator);
  try {
    await operator.goto("/app/usage/overview");
    await expect(operator.getByRole("heading", { level: 2, name: "Requests", exact: true })).toBeVisible();
    await expect(operator.getByText(/1–10 of 16 requests/).filter({ visible: true })).toBeVisible();
    await operator.getByRole("button", { name: "Next page" }).filter({ visible: true }).click();
    await expect(operator.getByText(/11–16 of 16 requests/).filter({ visible: true })).toBeVisible();

    const row = operator.locator("#requests tbody tr").first();
    await row.click();
    const dialog = operator.getByRole("dialog");
    await expect(dialog).toBeVisible();

    await operator.mouse.click(8, 320);
    await expect(dialog).toHaveCount(0);
    await expect(row).toBeFocused();

    const nav = operator.locator("aside").getByRole("link", { name: "Models", exact: true });
    await expect(nav).toBeVisible();
    await nav.click();
    await expect(operator).toHaveURL(/\/app\/models$/);
  } finally {
    await done();
  }
});

test("Escape and the close button shut the inspector and return focus to its row", async ({
  operator,
}) => {
  const done = await seed(operator);
  try {
    await operator.goto("/app/usage/overview");
    const row = operator.locator("#requests tbody tr").first();
    await row.click();
    const dialog = operator.getByRole("dialog");
    await expect(dialog).toBeVisible();

    await operator.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(row).toBeFocused();

    await row.click();
    await expect(dialog).toBeVisible();
    await dialog.getByRole("button", { name: "Close" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(row).toBeFocused();
  } finally {
    await done();
  }
});

test("the arrow keys step through requests and keep the open tab", async ({ operator }) => {
  const done = await seed(operator);
  try {
    await operator.goto("/app/usage/overview");
    await operator.locator("#requests tbody tr").first().click();
    const dialog = operator.getByRole("dialog");
    await expect(dialog).toBeVisible();
    const pager = dialog.getByText(/^\d+ of \d+$/).first();
    await expect(pager).toHaveText(/^1 of /);

    const details = dialog.getByRole("tab", { name: "Details" });
    await details.click();
    await expect(details).toHaveAttribute("aria-selected", "true");

    await operator.keyboard.press("ArrowRight");
    await expect(pager).toHaveText(/^2 of /);
    await expect(dialog.getByRole("tab", { name: "Details" })).toHaveAttribute("aria-selected", "true");

    await operator.keyboard.press("ArrowLeft");
    await expect(pager).toHaveText(/^1 of /);
    await expect(dialog.getByRole("tab", { name: "Details" })).toHaveAttribute("aria-selected", "true");
  } finally {
    await done();
  }
});

test("a replay result stays with the request it replayed", async ({ operator }) => {
  test.setTimeout(120_000);
  const done = await seed(operator);
  try {
    await operator.request.put("/api/settings", {
      data: { capture_bodies: true },
      headers: { "x-rrouter-csrf": "1" },
    });
    const keyResponse = await operator.request.post("/api/keys", {
      data: { name: "Replay fixture" },
      headers: { "x-rrouter-csrf": "1" },
    });
    const key = (await keyResponse.json()) as { key: string };
    const sent = await operator.request.post("/v1/chat/completions", {
      headers: { authorization: `Bearer ${key.key}` },
      data: { model: "openai/gpt-4.1", messages: [{ role: "user", content: "Hello" }] },
    });
    expect(sent.status()).toBe(200);

    await operator.goto("/app/usage/overview");
    await expect(operator.getByText(/1–10 of 17 requests/).filter({ visible: true })).toBeVisible();
    await operator.locator("#requests tbody tr").first().click();
    const dialog = operator.getByRole("dialog");
    await expect(dialog).toBeVisible();

    await dialog.getByRole("tab", { name: "Replay" }).click();
    await dialog.getByLabel("Replay target model", { exact: false }).click();
    await dialog.getByRole("option", { name: /gpt-5\.6-luna/ }).first().click();
    await dialog.getByRole("button", { name: "Replay", exact: true }).click();
    await expect(dialog.getByText(/^new request /)).toBeVisible();

    await operator.keyboard.press("ArrowRight");
    await expect(dialog.getByText(/^2 of \d+$/).first()).toBeVisible();
    await expect(dialog.getByRole("tab", { name: "Replay" })).toHaveAttribute("aria-selected", "true");
    await expect(dialog.getByText(/^new request /)).toHaveCount(0);
    await expect(dialog.getByRole("button", { name: "Replay", exact: true })).toBeDisabled();
  } finally {
    await done();
  }
});

test("a long model id wraps in the phone header instead of covering the paging controls", async ({
  operator,
}) => {
  const done = await seed(operator);
  try {
    await operator.setViewportSize({ width: 390, height: 844 });
    await operator.goto("/app/usage/overview");
    const row = operator
      .locator('ul[aria-label="request log"] li')
      .filter({ hasText: "claude-sonnet-4-5" })
      .first();
    await row.locator("button").first().click();
    const dialog = operator.getByRole("dialog");
    await expect(dialog).toBeVisible();

    const title = await dialog.getByRole("heading").first().boundingBox();
    const next = await dialog.getByRole("button", { name: "Next request" }).boundingBox();
    if (!title || !next) throw new Error("the phone header did not lay out");
    expect(title.x + title.width, "the title never reaches the paging arrows").toBeLessThanOrEqual(
      next.x,
    );
    expect(title.width).toBeGreaterThan(100);
  } finally {
    await done();
  }
});

test("the request inspector renders a structured payload with a context breakdown", async ({ operator }) => {
  test.setTimeout(120_000);
  const done = await seed(operator);
  try {
    await operator.request.put("/api/settings", {
      data: { capture_bodies: true },
      headers: { "x-rrouter-csrf": "1" },
    });
    const keyResponse = await operator.request.post("/api/keys", {
      data: { name: "Inspector fixture" },
      headers: { "x-rrouter-csrf": "1" },
    });
    const key = (await keyResponse.json()) as { key: string };

    const tools = [
      ...Array.from({ length: 14 }, (_, index) => ({
        type: "function",
        function: {
          name: `mcp__github__operation_${index}`,
          description: `GitHub operation ${index} — ${"Reads and updates repository state. ".repeat(6)}`,
          parameters: { type: "object", properties: { query: { type: "string" } } },
        },
      })),
      ...Array.from({ length: 8 }, (_, index) => ({
        type: "function",
        function: {
          name: `mcp__linear__action_${index}`,
          description: `Linear action ${index} — ${"Manages issues and projects. ".repeat(5)}`,
          parameters: { type: "object" },
        },
      })),
      {
        type: "function",
        function: { name: "bash", description: "Run a shell command", parameters: { type: "object" } },
      },
    ];
    const system = `You are omp, a coding agent. ${"Follow the operator's instructions precisely. ".repeat(90)}`;
    const body = {
      model: "openai/gpt-4.1",
      stream: false,
      temperature: 0.3,
      max_tokens: 2048,
      messages: [
        { role: "system", content: system },
        { role: "user", content: "Summarize the repository and list open issues." },
        {
          role: "assistant",
          content: "",
          tool_calls: [
            {
              id: "call-1",
              type: "function",
              function: { name: "mcp__github__operation_0", arguments: '{"query":"repo state"}' },
            },
          ],
        },
        { role: "tool", tool_call_id: "call-1", content: "Repository is healthy; 3 open issues." },
        { role: "user", content: "Now open the first issue and summarize it." },
      ],
      tools,
    };
    const sent = await operator.request.post("/v1/chat/completions", {
      headers: { authorization: `Bearer ${key.key}` },
      data: body,
    });
    expect(sent.status()).toBe(200);
    const requestId = sent.headers()["x-request-id"];
    if (!requestId) throw new Error("response carried no x-request-id header");

    let captured = false;
    for (let attempt = 0; attempt < 50 && !captured; attempt += 1) {
      const res = await operator.request.get(`/api/usage/${requestId}/capture`);
      if (res.ok()) {
        const capture = (await res.json()) as { captured?: boolean; request_anatomy?: unknown };
        captured = capture.captured === true && capture.request_anatomy !== null;
      }
      if (!captured) await operator.waitForTimeout(100);
    }
    expect(captured, "capture with anatomy recorded").toBe(true);

    await operator.setViewportSize({ width: 1440, height: 900 });
    await operator.goto("/app/usage/overview");
    await operator
      .getByLabel("Filter requests by trace ID, model, or provider")
      .fill(requestId);
    await expect(operator.locator("#requests tbody tr")).toHaveCount(1);
    await operator.locator("#requests tbody tr").first().click();
    const dialog = operator.getByRole("dialog");
    await expect(dialog).toBeVisible();

    await expect(dialog.getByRole("heading", { name: "Context", exact: true })).toBeVisible();
    await expect(
      dialog.getByRole("img", { name: /Context breakdown by estimated tokens/ }),
    ).toBeVisible();
    await expect(dialog.getByRole("cell", { name: "github", exact: true })).toBeVisible();

    const systemToggle = dialog.getByRole("button", { name: /System & instructions/ });
    await expect(systemToggle).toHaveAttribute("aria-expanded", "false");
    await expect(systemToggle).toContainText("KB");

    await expect(
      dialog.getByRole("article", { name: "user message" }).first(),
    ).toContainText("Summarize the repository");
    await expect(dialog.getByRole("button", { name: /^Tools/ })).toContainText("23");

    await dialog
      .getByRole("heading", { name: "Context", exact: true })
      .scrollIntoViewIfNeeded();
    await mkdir(swarmShots, { recursive: true });
    await operator.screenshot({ path: join(swarmShots, "payload-view.png") });

    await systemToggle.scrollIntoViewIfNeeded();
    await operator.screenshot({ path: join(swarmShots, "payload-view-structured.png") });

    await dialog.getByRole("tab", { name: "Response", exact: true }).click();
    await expect(dialog.getByText("Hello from the gateway.").first()).toBeVisible();
  } finally {
    await done();
  }
});

test("the request inspector keeps the phone header visible", async ({ operator }) => {
  const done = await seed(operator);
  try {
    await operator.setViewportSize({ width: 390, height: 844 });
    await operator.goto("/app/usage/overview");
    await operator.locator('ul[aria-label="request log"] li button').first().click();
    const dialog = operator.getByRole("dialog");
    await expect(dialog).toBeVisible();
    const box = await dialog.boundingBox();
    expect(box?.width).toBe(390);
    expect(box?.y).toBe(0);

    const header = dialog.locator("header");
    await expect(header.getByRole("heading").first()).toBeVisible();
    await expect(header.getByText(/^\d+ of \d+$/)).toBeVisible();
    await expect(header.getByRole("button", { name: "Next request" })).toBeVisible();
    await expect(header.getByRole("button", { name: "Close" })).toBeVisible();
    const headerBox = await header.boundingBox();
    expect(headerBox?.height, "the phone header stays three rows").toBeLessThan(200);
  } finally {
    await done();
  }
});

for (const [layout, size] of [
  ["sidebar", { width: 1440, height: 900 }],
  ["phone tabs", { width: 390, height: 844 }],
] as const) {
  test(`the ${layout} label stays readable while the highlight glides to it`, async ({ operator }) => {
    await operator.setViewportSize(size);
    await operator.goto("/app/models");
    const nav = operator.getByRole("navigation", { name: "Dashboard" }).filter({ visible: true });
    const target = nav.getByRole("link", { name: "Providers" });
    await expect(target).toBeVisible();
    await operator.emulateMedia({ reducedMotion: "no-preference" });
    const box = (await target.boundingBox())!;

    await operator.evaluate(() => {
      const begin = document.startViewTransition.bind(document);
      document.startViewTransition = ((update: () => void) => {
        const transition = begin(update);
        void transition.ready.then(() => {
          for (const animation of document.getAnimations()) {
            const effect = animation.effect as KeyframeEffect | null;
            if (!effect?.pseudoElement?.startsWith("::view-transition")) continue;
            animation.pause();
            animation.currentTime = Number(effect.getComputedTiming().endTime) - 1;
          }
          document.documentElement.dataset.glide = "held";
        });
        void transition.finished.then(() => { delete document.documentElement.dataset.glide; });
        return transition;
      }) as typeof document.startViewTransition;
    });
    await target.click();
    await expect(operator.locator("html")).toHaveAttribute("data-glide", "held");

    const painted = async () => operator.evaluate(async (bytes) => {
      const image = await createImageBitmap(new Blob([new Uint8Array(bytes)], { type: "image/png" }));
      const context = new OffscreenCanvas(image.width, image.height).getContext("2d")!;
      context.drawImage(image, 0, 0);
      const { data } = context.getImageData(0, 0, image.width, image.height);
      let cyan = 0;
      let ink = 0;
      for (let at = 0; at < data.length; at += 4) {
        const [r, g, b] = [data[at]!, data[at + 1]!, data[at + 2]!];
        if (Math.abs(r - 111) < 12 && Math.abs(g - 198) < 12 && Math.abs(b - 217) < 12) cyan += 1;
        if (r < 70 && g < 80 && b < 80) ink += 1;
      }
      return { cyan, ink };
    }, [...await operator.screenshot({ clip: box })]);
    expect((await painted()).cyan).toBeGreaterThan(1000);
    await expect.poll(async () => (await painted()).ink).toBeGreaterThan(50);
    await expect(operator.locator("html")).toHaveAttribute("data-glide", "held");
  });
}
