import assert from "node:assert/strict";
import test from "node:test";
import {
  ACCESS_GROUP,
  isActivePath,
  navigationFor,
  paletteDestinations,
  ROUTING_GROUP,
  sectionHome,
  sectionTabs,
  SYSTEM_GROUP,
  WORKSPACE_GROUP,
} from "../src/app/navigation.ts";
import {
  applySidebarPrefs,
  emptySidebarPrefs,
  loadSidebarPrefs,
  moveSidebarItem,
  normalizeSidebarPrefs,
  PINNED_PREFIX,
  pinnedLeaf,
  resetSidebarPrefs,
  saveSidebarPrefs,
  SIDEBAR_PREFS_KEY,
  sidebarPrefsFrom,
  withoutPinned,
} from "../src/app/sidebar-prefs.ts";
import { legacyDestination } from "../src/app/redirects.ts";

test("a section opens the same first accessible page from its index and its navigation link", () => {
  for (const admin of [true, false]) {
    const leaves = navigationFor(admin).flatMap((group) => group.leaves);
    for (const section of ["usage", "routing", "playground", "settings"] as const) {
      const landing = sectionHome(section, admin);
      assert.equal(leaves.find((leaf) => leaf.prefix === "/" + section)?.to, landing);
      assert.equal(sectionTabs(section, admin)[0]?.to, landing);
    }
  }
  assert.equal(sectionHome("usage", false), "/usage/overview");
  assert.equal(sectionHome("usage", true), "/usage/overview");
  assert.deepEqual(
    sectionTabs("usage", true).map((tab) => tab.to),
    ["/usage/overview", "/usage/context"],
  );
  assert.equal(sectionHome("settings", false), "/settings/profile");
  assert.equal(sectionHome("settings", true), "/settings/general");
  assert.deepEqual(
    sectionTabs("routing", true).map((tab) => tab.to),
    ["/routing/presets", "/routing/aliases", "/routing/free-mode", "/routing/topology"],
  );
  assert.deepEqual(
    sectionTabs("routing", false).map((tab) => tab.to),
    ["/routing/topology"],
  );
});

test("Resources sits next to Runtime for an admin and out of a member's palette", () => {
  const tabs = sectionTabs("settings", true).map((tab) => tab.to);
  assert.equal(tabs[tabs.indexOf("/settings/runtime") + 1], "/settings/resources");
  assert.ok(!sectionTabs("settings", false).map((tab) => tab.to).includes("/settings/resources"));
  assert.ok(paletteDestinations(navigationFor(true)).some((entry) => entry.to === "/settings/resources"));
  assert.ok(!paletteDestinations(navigationFor(false)).some((entry) => entry.to === "/settings/resources"));
});

test("members can search all their settings and playground pages and go directly to topology", () => {
  const groups = navigationFor(false);
  const leaves = groups.flatMap((group) => group.leaves);
  assert.equal(leaves.find((leaf) => leaf.prefix === "/routing")?.label, "Topology");
  const paths = paletteDestinations(groups).map((entry) => entry.to);
  for (const path of ["/settings/profile", "/settings/security", "/settings/sessions", "/settings/appearance", "/playground/templates", "/playground/evals", "/routing/topology"]) {
    assert.ok(paths.includes(path), path);
  }
  for (const path of ["/access/keys", "/settings/runtime", "/settings/general", "/playground/chat", "/combos", "/routing/free-mode"]) {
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

test("the rail organizes primary routes under Workspace and secondary routes under domain groups", () => {
  for (const admin of [true, false]) {
    const groups = navigationFor(admin);
    assert.deepEqual(
      groups.map((group) => group.label),
      [WORKSPACE_GROUP, ROUTING_GROUP, ACCESS_GROUP, SYSTEM_GROUP],
    );
    const byLabel = new Map(groups.map((group) => [group.label, group.leaves.map((leaf) => leaf.prefix)]));
    assert.deepEqual(
      byLabel.get(WORKSPACE_GROUP),
      admin ? ["/providers", "/models", "/usage", "/access/keys"] : ["/providers", "/models", "/usage"],
    );
    const secondary = groups.slice(1).flatMap((group) => group.leaves.map((leaf) => leaf.prefix));
    assert.ok(!secondary.includes("/activity"));
    for (const path of ["/quickstart", "/playground", "/routing", "/access/teams", "/settings"]) {
      assert.ok(secondary.includes(path), path);
    }
    for (const path of ["/providers", "/models", "/usage"]) {
      assert.ok(!secondary.includes(path), path);
    }
  }
  const adminByLabel = new Map(
    navigationFor(true).map((group) => [group.label, group.leaves.map((leaf) => leaf.prefix)]),
  );
  for (const path of ["/quickstart", "/combos", "/playground", "/routing", "/compression", "/capability/search", "/capability/rerank", "/capability/embeddings"]) {
    assert.ok(adminByLabel.get(ROUTING_GROUP)?.includes(path), path);
  }
  assert.ok(!adminByLabel.get(ROUTING_GROUP)?.includes("/free-mode"));
  for (const path of ["/access/teams", "/access/users", "/access/audit"]) {
    assert.ok(adminByLabel.get(ACCESS_GROUP)?.includes(path), path);
  }
  for (const path of ["/system/health", "/system/logs", "/system/webhooks", "/settings"]) {
    assert.ok(adminByLabel.get(SYSTEM_GROUP)?.includes(path), path);
  }
  const memberSecondary = navigationFor(false).slice(1).flatMap((group) => group.leaves.map((leaf) => leaf.prefix));
  for (const path of ["/free-mode", "/combos", "/compression", "/capability/search", "/capability/rerank", "/capability/embeddings", "/access/keys", "/access/users", "/access/audit", "/system/health", "/system/logs", "/system/webhooks"]) {
    assert.ok(!memberSecondary.includes(path), path);
  }
});

test("the rail lists every accessible leaf exactly once", () => {
  for (const admin of [true, false]) {
    const leaves = navigationFor(admin).flatMap((group) => group.leaves.map((leaf) => leaf.prefix));
    assert.equal(new Set(leaves).size, leaves.length);
    const palette = paletteDestinations(navigationFor(admin)).map((entry) => entry.to);
    assert.ok(palette.includes("/settings/profile"));
    assert.ok(palette.includes("/usage/overview"));
    assert.ok(!palette.includes("/usage/requests"));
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

test("sidebar preferences persist, reload, migrate legacy entries, and reset under the shared key", () => {
  const storage = fakeStorage();
  const saved = saveSidebarPrefs(
    { groups: { [WORKSPACE_GROUP]: ["/models", "/providers"] }, hidden: ["/usage"] },
    storage,
  );
  assert.deepEqual(saved, { groups: { [WORKSPACE_GROUP]: ["/models", "/providers"] }, hidden: ["/usage"] });
  assert.ok(storage.has(SIDEBAR_PREFS_KEY));
  assert.deepEqual(loadSidebarPrefs(storage), saved);
  assert.deepEqual(JSON.parse(storage.getItem(SIDEBAR_PREFS_KEY)!), saved);

  storage.setItem(
    SIDEBAR_PREFS_KEY,
    JSON.stringify({
      workspace: ["/models", "/providers"],
      more: ["/routing", "/access/teams", "/system/health", "/usage"],
      hidden: ["/system/logs"],
    }),
  );
  assert.deepEqual(loadSidebarPrefs(storage), {
    groups: {
      [WORKSPACE_GROUP]: ["/models", "/providers"],
      [ROUTING_GROUP]: ["/routing", "/usage"],
      [ACCESS_GROUP]: ["/access/teams"],
      [SYSTEM_GROUP]: ["/system/health"],
    },
    hidden: ["/system/logs"],
  });

  resetSidebarPrefs(storage);
  assert.equal(storage.has(SIDEBAR_PREFS_KEY), false);
  assert.deepEqual(loadSidebarPrefs(storage), emptySidebarPrefs());
  storage.setItem(SIDEBAR_PREFS_KEY, "{not json");
  assert.deepEqual(loadSidebarPrefs(storage), emptySidebarPrefs());
  storage.setItem(SIDEBAR_PREFS_KEY, JSON.stringify({ workspace: ["models", 7], more: "/usage", hidden: ["/x"] }));
  assert.deepEqual(loadSidebarPrefs(storage), { groups: {}, hidden: ["/x"] });
});

test("custom ordering reorders groups without losing or duplicating a leaf", () => {
  const groups = navigationFor(false);
  const defaults = applySidebarPrefs(groups, emptySidebarPrefs());
  const workspace = defaults.groups[0]!.leaves.map((leaf) => leaf.prefix);
  const system = defaults.groups[3]!.leaves.map((leaf) => leaf.prefix).filter((p) => p !== PINNED_PREFIX);

  const reordered = applySidebarPrefs(groups, {
    groups: {
      [WORKSPACE_GROUP]: [...workspace].reverse(),
      [SYSTEM_GROUP]: [...system].reverse(),
    },
    hidden: [],
  });
  assert.deepEqual(reordered.groups[0]!.leaves.map((leaf) => leaf.prefix), [...workspace].reverse());
  assert.deepEqual(
    reordered.groups[3]!.leaves.map((leaf) => leaf.prefix).filter((p) => p !== PINNED_PREFIX),
    [...system].reverse(),
  );
  assert.deepEqual(prefixes(reordered.groups).sort(), prefixes(groups).sort());
});

test("moveSidebarItem removes a moved leaf from the source group and inserts it into the target group", () => {
  const groups = navigationFor(true);
  const groupLabels = groups.map((group) => group.label);
  const initialPrefs = sidebarPrefsFrom(applySidebarPrefs(groups, emptySidebarPrefs()).groups, []);

  const movedOut = moveSidebarItem(initialPrefs, "/models", "/system/health", groupLabels);
  const resolvedOut = applySidebarPrefs(groups, movedOut);
  assert.ok(!resolvedOut.groups[0]!.leaves.some((leaf) => leaf.prefix === "/models"));
  assert.ok(resolvedOut.groups[3]!.leaves.some((leaf) => leaf.prefix === "/models"));
  assert.deepEqual(prefixes(resolvedOut.groups).sort(), prefixes(groups).sort());

  const movedIn = moveSidebarItem(movedOut, "/system/health", "/providers", groupLabels);
  const resolvedIn = applySidebarPrefs(groups, movedIn);
  assert.equal(resolvedIn.groups[0]!.leaves[0]!.prefix, "/system/health");
  assert.ok(!resolvedIn.groups[3]!.leaves.some((leaf) => leaf.prefix === "/system/health"));
  assert.deepEqual(prefixes(resolvedIn.groups).sort(), prefixes(groups).sort());
});

test("a group saved under its former name keeps its order", () => {
  assert.deepEqual(normalizeSidebarPrefs({ groups: { "Routing & Capabilities": ["/combos", "/quickstart"] }, hidden: [] }), {
    groups: { [ROUTING_GROUP]: ["/combos", "/quickstart"] },
    hidden: [],
  });
});

test("hiding removes a leaf from the rail, lists it as hidden and restores on show", () => {
  const groups = navigationFor(true);
  const defaults = applySidebarPrefs(groups, emptySidebarPrefs());
  const workspace = defaults.groups[0]!.leaves.map((leaf) => leaf.prefix);
  const prefs = {
    groups: { [WORKSPACE_GROUP]: workspace.filter((prefix) => prefix !== "/usage") },
    hidden: ["/usage", "/quickstart"],
  };

  const hidden = applySidebarPrefs(groups, prefs);
  assert.ok(!prefixes(hidden.groups).includes("/usage"));
  assert.ok(!prefixes(hidden.groups).includes("/quickstart"));
  assert.deepEqual(hidden.hidden.map((leaf) => leaf.prefix), ["/usage", "/quickstart"]);
  assert.deepEqual(hidden.hidden.map((leaf) => leaf.label), ["Usage", "Quick start"]);

  const restored = applySidebarPrefs(groups, {
    groups: { ...prefs.groups, [SYSTEM_GROUP]: ["/usage"] },
    hidden: ["/quickstart"],
  });
  assert.ok(prefixes(restored.groups).includes("/usage"));
  assert.equal(restored.groups[3]!.leaves[0]!.prefix, "/usage");
  assert.deepEqual(restored.hidden.map((leaf) => leaf.prefix), ["/quickstart"]);
});

test("Workspace never empties even when every item is hidden", () => {
  const groups = navigationFor(false);
  const all = prefixes(groups);
  const emptied = applySidebarPrefs(groups, { groups: {}, hidden: all });
  assert.equal(emptied.groups[0]!.label, WORKSPACE_GROUP);
  assert.equal(emptied.groups[0]!.leaves.length, 1);
  assert.equal(
    emptied.groups[0]!.leaves.length +
      emptied.groups.slice(1).flatMap((group) => group.leaves).length +
      emptied.hidden.length,
    all.length,
  );

  const members = applySidebarPrefs(groups, {
    groups: { [WORKSPACE_GROUP]: ["/providers"], [ROUTING_GROUP]: ["/models", "/usage"] },
    hidden: [],
  });
  assert.deepEqual(members.groups[0]!.leaves.map((leaf) => leaf.prefix), ["/providers"]);
});

test("RBAC strips preferences that name routes the current groups do not permit", () => {
  const prefs = {
    groups: {
      [WORKSPACE_GROUP]: ["/providers", "/access/keys", "/system/logs"],
      [SYSTEM_GROUP]: ["/settings/general", "/quickstart"],
    },
    hidden: ["/compression", "/usage"],
  };
  const member = applySidebarPrefs(navigationFor(false), prefs);
  const visible = prefixes(member.groups);
  for (const prefix of ["/access/keys", "/system/logs", "/settings/general", "/compression"]) {
    assert.ok(!visible.includes(prefix), prefix);
  }
  assert.deepEqual(member.groups[0]!.leaves.map((leaf) => leaf.prefix), ["/providers", "/models"]);
  assert.ok(visible.includes("/quickstart"));
  assert.ok(member.hidden.some((leaf) => leaf.prefix === "/usage"));
  assert.ok(!member.hidden.some((leaf) => leaf.prefix === "/compression"));

  const admin = applySidebarPrefs(navigationFor(true), prefs);
  const adminVisible = prefixes(admin.groups);
  for (const prefix of ["/access/keys", "/system/logs", "/compression"]) {
    assert.ok(adminVisible.includes(prefix) || admin.hidden.some((leaf) => leaf.prefix === prefix), prefix);
  }
  assert.ok(!adminVisible.includes("/settings/general"));
});

test("routes missing from stored preferences reconcile into their default domain groups", () => {
  const groups = navigationFor(true);
  const stored = {
    groups: {
      [WORKSPACE_GROUP]: ["/providers", "/retired-route"],
      [ROUTING_GROUP]: ["/models"],
    },
    hidden: [],
  };

  const reconciled = applySidebarPrefs(groups, stored);
  assert.equal(reconciled.groups[0]!.leaves[0]!.prefix, "/providers");
  assert.equal(reconciled.groups[1]!.leaves[0]!.prefix, "/models");
  assert.deepEqual(prefixes(reconciled.groups).sort(), prefixes(groups).sort());

  const newLeaf = { ...groups[1]!.leaves[0]!, label: "Brand new", to: "/brand-new", prefix: "/brand-new" };
  const grown = [groups[0]!, { ...groups[1]!, leaves: [newLeaf, ...groups[1]!.leaves] }, groups[2]!, groups[3]!];
  const prefsForOld = sidebarPrefsFrom(groups, []);
  const afterNewRoute = applySidebarPrefs(grown, prefsForOld);
  assert.equal(afterNewRoute.groups[1]!.leaves.at(-1)!.prefix, "/brand-new");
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
    assert.equal(editable.length, admin ? 4 : 3);
    assert.ok(!prefixes(editable).includes(PINNED_PREFIX));
    assert.deepEqual(prefixes(editable).sort(), prefixes(groups).filter((prefix) => prefix !== PINNED_PREFIX).sort());

    const snapshot = sidebarPrefsFrom(applySidebarPrefs(groups, emptySidebarPrefs()).groups, []);
    for (const list of [...Object.values(snapshot.groups), snapshot.hidden]) assert.ok(!list.includes(PINNED_PREFIX));
  }

  assert.deepEqual(
    normalizeSidebarPrefs({
      groups: { [WORKSPACE_GROUP]: [PINNED_PREFIX, "/models"], [SYSTEM_GROUP]: [PINNED_PREFIX] },
      hidden: [PINNED_PREFIX],
    }),
    { groups: { [WORKSPACE_GROUP]: ["/models"] }, hidden: [] },
  );

  const stored = {
    groups: { [WORKSPACE_GROUP]: [PINNED_PREFIX, "/models"], [SYSTEM_GROUP]: [PINNED_PREFIX] },
    hidden: [PINNED_PREFIX],
  };
  for (const admin of [true, false]) {
    const resolved = applySidebarPrefs(navigationFor(admin), stored);
    assert.ok(prefixes(resolved.groups).includes(PINNED_PREFIX));
    assert.ok(!resolved.hidden.some((leaf) => leaf.prefix === PINNED_PREFIX));
    assert.ok(!prefixes(withoutPinned(resolved.groups)).includes(PINNED_PREFIX));
  }
});
