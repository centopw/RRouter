import { test, expect } from "./gateway";
import type { Page } from "@playwright/test";
import { join } from "node:path";
import { seed, shots } from "./readme-fixtures";

async function capture(operator: Page, width: number, height: number, [file, route, text]: readonly [string, string, string]) {
  await operator.setViewportSize({ width, height });
  await operator.goto("/app/" + route);
  await expect(operator.locator("main").getByText(text, { exact: false }).filter({ visible: true }).first()).toBeVisible();
  await operator.waitForTimeout(700);
  await operator.screenshot({ path: join(shots, file + ".png"), animations: "disabled" });
}

const DESKTOP: readonly (readonly [string, string, string])[] = [
  ["activity", "usage/overview", "Requests"],
  ["models", "models", "Models"],
  ["providers", "providers", "Providers"],
  ["keys", "access/keys", "Development clients"],
  ["evals", "playground/evals", "Client compatibility"],
  ["webhooks", "system/webhooks", "all events"],
  ["teams", "access/teams", "Research"],
];

const MOBILE: readonly (readonly [string, string, string])[] = [
  ["models-mobile", "models", "Models"],
  ["webhooks-mobile", "system/webhooks", "all events"],
];

test("capture README screenshots from the current dashboard", async ({ operator }) => {
  test.setTimeout(180_000);
  const done = await seed(operator);
  try {
    await operator.waitForTimeout(2500);
    for (const shot of DESKTOP) await capture(operator, 1440, 900, shot);
    for (const shot of MOBILE) await capture(operator, 390, 844, shot);
  } finally {
    await done();
  }
});
