import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { StarLink } from "../src/app/sidebar-footer.tsx";
import { isActivePath, navigationFor, paletteDestinations, sectionHome, sectionTabs } from "../src/app/navigation.ts";
import { applySidebarPrefs, emptySidebarPrefs, loadSidebarPrefs, normalizeSidebarPrefs, PINNED_PREFIX, pinnedLeaf, resetSidebarPrefs, saveSidebarPrefs, SIDEBAR_PREFS_KEY, sidebarPrefsFrom, withoutPinned } from "../src/app/sidebar-prefs.ts";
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

test("the rail keeps four primary destinations and hides every other route under More", () => {
  for (const admin of [true, false]) {
    const groups = navigationFor(admin);
    const [workspace, rest] = groups;
    assert.ok(workspace && rest);
    assert.equal(workspace.label, "Workspace");
    assert.equal(rest.label, "More");
    const primary = workspace.leaves.map((leaf) => leaf.prefix);
    const more = rest.leaves.map((leaf) => leaf.prefix);
    assert.deepEqual(primary, admin
      ? ["/providers", "/models", "/usage", "/access/keys"]
      : ["/providers", "/models", "/usage"]);
    for (const path of ["/quickstart", "/activity", "/playground", "/routing", "/access/teams", "/settings"]) {
      assert.ok(more.includes(path), path);
    }
    for (const path of ["/providers", "/models", "/usage"]) {
      assert.ok(!more.includes(path), path);
    }
  }
  const adminMore = navigationFor(true)[1]!.leaves.map((leaf) => leaf.prefix);
  for (const path of ["/free-mode", "/compression", "/capability/search", "/capability/rerank", "/capability/embeddings", "/access/users", "/access/audit", "/system/health", "/system/logs", "/system/webhooks"]) {
    assert.ok(adminMore.includes(path), path);
  }
  const memberMore = navigationFor(false)[1]!.leaves.map((leaf) => leaf.prefix);
  for (const path of ["/free-mode", "/compression", "/capability/search", "/capability/rerank", "/capability/embeddings", "/access/keys", "/access/users", "/access/audit", "/system/health", "/system/logs", "/system/webhooks"]) {
    assert.ok(!memberMore.includes(path), path);
  }
});

test("the rail lists every accessible leaf exactly once", () => {
  for (const admin of [true, false]) {
    const leaves = navigationFor(admin).flatMap((group) => group.leaves.map((leaf) => leaf.prefix));
    assert.equal(new Set(leaves).size, leaves.length);
    const palette = paletteDestinations(navigationFor(admin)).map((entry) => entry.to);
    assert.ok(palette.includes("/settings/profile"));
  }
});

function fakeStorage() {
  const store = new Map<string, string>();
  return {
    getItem: (key: string) => store.get(key) ?? null,
    setItem: (key: string, value: string) => { store.set(key, value); },
    removeItem: (key: string) => { store.delete(key); },
    has: (key: string) => store.has(key),
  };
}

function prefixes(groups: ReturnType<typeof navigationFor>) {
  return groups.flatMap((group) => group.leaves.map((leaf) => leaf.prefix));
}

test("sidebar preferences persist, reload and reset under the shared key", () => {
  const storage = fakeStorage();
  const saved = saveSidebarPrefs({ workspace: ["/models", "/providers"], more: [], hidden: ["/usage"] }, storage);
  assert.deepEqual(saved, { workspace: ["/models", "/providers"], more: [], hidden: ["/usage"] });
  assert.ok(storage.has(SIDEBAR_PREFS_KEY));
  assert.deepEqual(loadSidebarPrefs(storage), saved);
  assert.deepEqual(JSON.parse(storage.getItem(SIDEBAR_PREFS_KEY)!), saved);
  resetSidebarPrefs(storage);
  assert.equal(storage.has(SIDEBAR_PREFS_KEY), false);
  assert.deepEqual(loadSidebarPrefs(storage), emptySidebarPrefs());
  storage.setItem(SIDEBAR_PREFS_KEY, "{not json");
  assert.deepEqual(loadSidebarPrefs(storage), emptySidebarPrefs());
  storage.setItem(SIDEBAR_PREFS_KEY, JSON.stringify({ workspace: ["models", 7], more: "/usage", hidden: ["/x"] }));
  assert.deepEqual(loadSidebarPrefs(storage), { workspace: [], more: [], hidden: ["/x"] });
});

test("custom ordering reorders both sections without losing or duplicating a leaf", () => {
  const groups = navigationFor(false);
  const defaults = applySidebarPrefs(groups, emptySidebarPrefs());
  const workspace = defaults.groups[0]!.leaves.map((leaf) => leaf.prefix);
  const more = defaults.groups[1]!.leaves.map((leaf) => leaf.prefix);

  const reordered = applySidebarPrefs(groups, { workspace: [...workspace].reverse(), more: [...more].reverse(), hidden: [] });
  assert.deepEqual(reordered.groups[0]!.leaves.map((leaf) => leaf.prefix), [...workspace].reverse());
  assert.deepEqual(reordered.groups[1]!.leaves.map((leaf) => leaf.prefix), [...more].reverse());
  assert.deepEqual(prefixes(reordered.groups).sort(), prefixes(groups).sort());
});

test("a leaf moves between Workspace and More and keeps its live badge identity", () => {
  const groups = navigationFor(true);
  const defaults = applySidebarPrefs(groups, emptySidebarPrefs());
  const workspace = defaults.groups[0]!.leaves.map((leaf) => leaf.prefix);
  const more = defaults.groups[1]!.leaves.map((leaf) => leaf.prefix);

  const moved = applySidebarPrefs(groups, {
    workspace: [...workspace.filter((prefix) => prefix !== "/models"), "/quickstart"],
    more: [...more.filter((prefix) => prefix !== "/quickstart"), "/models"],
    hidden: [],
  });
  assert.deepEqual(moved.groups[0]!.leaves.map((leaf) => leaf.prefix), ["/providers", "/usage", "/access/keys", "/quickstart"]);
  assert.equal(moved.groups[1]!.leaves.at(-1)!.prefix, "/models");
  assert.ok(!moved.groups[0]!.leaves.some((leaf) => leaf.prefix === "/models"));
  assert.ok(!moved.groups[1]!.leaves.some((leaf) => leaf.prefix === "/quickstart"));
});

test("hiding removes a leaf from the rail, lists it as hidden and restores on show", () => {
  const groups = navigationFor(true);
  const defaults = applySidebarPrefs(groups, emptySidebarPrefs());
  const workspace = defaults.groups[0]!.leaves.map((leaf) => leaf.prefix);
  const more = defaults.groups[1]!.leaves.map((leaf) => leaf.prefix);
  const prefs = { workspace: workspace.filter((prefix) => prefix !== "/usage"), more, hidden: ["/usage", "/activity"] };

  const hidden = applySidebarPrefs(groups, prefs);
  assert.ok(!prefixes(hidden.groups).includes("/usage"));
  assert.ok(!prefixes(hidden.groups).includes("/activity"));
  assert.deepEqual(hidden.hidden.map((leaf) => leaf.prefix), ["/usage", "/activity"]);
  assert.deepEqual(hidden.hidden.map((leaf) => leaf.label), ["Usage & Activity", "Activity"]);

  const restored = applySidebarPrefs(groups, { ...prefs, more: [...more, "/usage"], hidden: ["/activity"] });
  assert.ok(prefixes(restored.groups).includes("/usage"));
  assert.equal(restored.groups.at(-1)!.leaves.at(-1)!.prefix, "/usage");
  assert.deepEqual(restored.hidden.map((leaf) => leaf.prefix), ["/activity"]);
});

test("Workspace never empties even when every item is hidden", () => {
  const groups = navigationFor(false);
  const all = prefixes(groups);
  const emptied = applySidebarPrefs(groups, { workspace: [], more: [], hidden: all });
  assert.equal(emptied.groups[0]!.label, "Workspace");
  assert.equal(emptied.groups[0]!.leaves.length, 1);
  assert.equal(emptied.groups[0]!.leaves.length + emptied.groups.slice(1).flatMap((group) => group.leaves).length + emptied.hidden.length, all.length);

  const members = applySidebarPrefs(groups, { workspace: ["/providers"], more: [], hidden: [] });
  assert.deepEqual(members.groups[0]!.leaves.map((leaf) => leaf.prefix), ["/providers"]);
});

test("RBAC strips preferences that name routes the current groups do not permit", () => {
  const prefs = {
    workspace: ["/providers", "/access/keys", "/system/logs"],
    more: ["/settings/general", "/quickstart"],
    hidden: ["/free-mode", "/usage"],
  };
  const member = applySidebarPrefs(navigationFor(false), prefs);
  const visible = prefixes(member.groups);
  for (const prefix of ["/access/keys", "/system/logs", "/settings/general", "/free-mode"]) {
    assert.ok(!visible.includes(prefix), prefix);
  }
  assert.deepEqual(member.groups[0]!.leaves.map((leaf) => leaf.prefix), ["/providers"]);
  assert.ok(visible.includes("/quickstart"));
  assert.ok(member.hidden.some((leaf) => leaf.prefix === "/usage"));
  assert.ok(!member.hidden.some((leaf) => leaf.prefix === "/free-mode"));

  const admin = applySidebarPrefs(navigationFor(true), prefs);
  const adminVisible = prefixes(admin.groups);
  for (const prefix of ["/access/keys", "/system/logs", "/free-mode"]) {
    assert.ok(adminVisible.includes(prefix) || admin.hidden.some((leaf) => leaf.prefix === prefix), prefix);
  }
  assert.ok(!adminVisible.includes("/settings/general"));
});

test("routes missing from stored preferences reconcile into More in their default order", () => {
  const groups = navigationFor(true);
  const defaults = applySidebarPrefs(groups, emptySidebarPrefs());
  const workspace = defaults.groups[0]!.leaves.map((leaf) => leaf.prefix);
  const more = defaults.groups[1]!.leaves.map((leaf) => leaf.prefix);
  const stored = { workspace: ["/providers", "/retired-route"], more: ["/models"], hidden: [] };

  const reconciled = applySidebarPrefs(groups, stored);
  assert.deepEqual(reconciled.groups[0]!.leaves.map((leaf) => leaf.prefix), ["/providers"]);
  assert.deepEqual(reconciled.groups[1]!.leaves.map((leaf) => leaf.prefix).slice(0, 1), ["/models"]);
  for (const prefix of more.filter((prefix) => prefix !== "/models")) {
    assert.ok(reconciled.groups[1]!.leaves.some((leaf) => leaf.prefix === prefix), prefix);
  }
  assert.deepEqual(prefixes(reconciled.groups).sort(), prefixes(groups).sort());

  const newLeaf = { ...groups[1]!.leaves[0]!, label: "Brand new", to: "/brand-new", prefix: "/brand-new" };
  const grown = [groups[0]!, { ...groups[1]!, leaves: [newLeaf, ...groups[1]!.leaves] }];
  const prefsForOld = { workspace, more, hidden: [] as string[] };
  const afterNewRoute = applySidebarPrefs(grown, prefsForOld);
  assert.equal(afterNewRoute.groups[1]!.leaves.at(-1)!.prefix, "/brand-new");
  assert.deepEqual(afterNewRoute.groups[1]!.leaves.slice(0, -1).map((leaf) => leaf.prefix), more);
});

test("Settings stays pinned outside customization and reachable from palette, RBAC and stored prefs", () => {
  for (const admin of [true, false]) {
    const groups = navigationFor(admin);
    const pinned = pinnedLeaf(groups);
    assert.equal(pinned?.prefix, PINNED_PREFIX);
    assert.equal(pinned?.label, "Settings");
    assert.equal(pinned?.to, sectionHome("settings", admin));
    assert.ok(paletteDestinations(groups).some((entry) => entry.to === pinned?.to));

    const editable = withoutPinned(groups);
    assert.equal(editable.length, groups.length);
    assert.ok(!prefixes(editable).includes(PINNED_PREFIX));
    assert.deepEqual(prefixes(editable).sort(), prefixes(groups).filter((prefix) => prefix !== PINNED_PREFIX).sort());

    const snapshot = sidebarPrefsFrom(applySidebarPrefs(groups, emptySidebarPrefs()).groups, []);
    for (const list of [snapshot.workspace, snapshot.more, snapshot.hidden]) assert.ok(!list.includes(PINNED_PREFIX));
  }

  assert.deepEqual(
    normalizeSidebarPrefs({ workspace: [PINNED_PREFIX, "/models"], more: [PINNED_PREFIX], hidden: [PINNED_PREFIX] }),
    { workspace: ["/models"], more: [], hidden: [] },
  );

  const stored = { workspace: [PINNED_PREFIX, "/models"], more: [PINNED_PREFIX], hidden: [PINNED_PREFIX] };
  for (const admin of [true, false]) {
    const resolved = applySidebarPrefs(navigationFor(admin), stored);
    assert.ok(prefixes(resolved.groups).includes(PINNED_PREFIX));
    assert.ok(!resolved.hidden.some((leaf) => leaf.prefix === PINNED_PREFIX));
    assert.ok(!prefixes(withoutPinned(resolved.groups)).includes(PINNED_PREFIX));
  }
});

test("both sidebar rails link to the repository in a new tab", () => {
  for (const collapsed of [true, false]) {
    const html = renderToStaticMarkup(createElement(StarLink, { collapsed }));
    assert.match(html, /aria-label="Star RRouter on GitHub"/);
    assert.match(html, /href="https:\/\/github\.com\/centopw\/RRouter"/);
    assert.match(html, /target="_blank"/);
    assert.match(html, /rel="noopener noreferrer"/);
  }
});
