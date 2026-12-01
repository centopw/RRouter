import assert from "node:assert/strict";
import test from "node:test";
import { isActivePath, navigationFor, paletteDestinations, sectionHome, sectionTabs } from "../src/app/navigation.ts";
import { legacyDestination } from "../src/app/redirects.ts";

test("a section opens the same first accessible page from its index and its navigation link", () => {
  for (const admin of [true, false]) {
    const leaves = navigationFor(admin).flatMap((group) => group.leaves);
    for (const section of ["routing", "playground", "settings"] as const) {
      const landing = sectionHome(section, admin);
      assert.equal(leaves.find((leaf) => leaf.prefix === "/" + section)?.to, landing);
      assert.equal(sectionTabs(section, admin)[0]?.to, landing);
    }
  }
  assert.equal(sectionHome("settings", false), "/settings/profile");
  assert.equal(sectionHome("settings", true), "/settings/general");
});

test("members can search all their settings and playground pages and go directly to topology", () => {
  const groups = navigationFor(false);
  const leaves = groups.flatMap((group) => group.leaves);
  assert.equal(leaves.find((leaf) => leaf.prefix === "/routing")?.label, "Topology");
  const paths = paletteDestinations(groups).map((entry) => entry.to);
  for (const path of ["/settings/profile", "/settings/security", "/settings/sessions", "/settings/appearance", "/playground/templates", "/playground/evals", "/routing/topology"]) {
    assert.ok(paths.includes(path), path);
  }
  for (const path of ["/access/keys", "/settings/runtime", "/settings/general", "/playground/chat", "/routing/combos"]) {
    assert.ok(!paths.includes(path), path);
  }
});

test("every visible destination has a unique palette entry and a matching navigation section", () => {
  for (const admin of [true, false]) {
    const groups = navigationFor(admin);
    const prefixes = groups.flatMap((group) => group.leaves.map((leaf) => leaf.prefix));
    const pages = paletteDestinations(groups).map((entry) => entry.to);
    assert.equal(new Set(pages).size, pages.length);
    for (const page of pages) {
      assert.equal(prefixes.filter((prefix) => isActivePath(page, prefix)).length, 1, page);
    }
  }
  assert.equal(isActivePath("/settings-extra", "/settings"), false);
});

test("legacy destinations preserve raw search parameters and fragments", () => {
  const location = { search: "?q=first%20model&x=1&x=2", hash: "#account" };
  assert.deepEqual(legacyDestination(location, "/system/logs"), { ...location, pathname: "/system/logs" });
});

test("diagnostics consumes the exact tab selector without mistaking a filter for the logs tab", () => {
  const redirect = (search: string) => legacyDestination({ search, hash: "#entry" }, "/system/health", "diagnostics");
  assert.deepEqual(redirect("?tab=logs&q=needle"), { pathname: "/system/logs", search: "q=needle", hash: "#entry" });
  assert.equal(redirect("?filter=tab=logs").pathname, "/system/health");
});

test("legacy provider creation retains the selected protocol and unrelated filters", () => {
  const redirect = legacyDestination({ search: "?custom=anthropic&q=acme", hash: "" }, "/providers", "provider");
  assert.equal(redirect.pathname, "/providers");
  assert.deepEqual([...new URLSearchParams(redirect.search)], [["q", "acme"], ["add", "custom"], ["protocol", "anthropic"]]);
});
