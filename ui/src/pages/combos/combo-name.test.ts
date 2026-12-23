import assert from "node:assert/strict";
import { test } from "node:test";
import { splitReference } from "./combo-name.tsx";

test("a combo without a group has no prefix", () => {
  assert.deepEqual(splitReference("prod-chat", "prod-chat"), { prefix: "", name: "prod-chat" });
});

test("a missing reference falls back to the bare name", () => {
  assert.deepEqual(splitReference(undefined, "prod-chat"), { prefix: "", name: "prod-chat" });
});

test("a grouped reference splits into the group prefix and the name", () => {
  assert.deepEqual(splitReference("main/deepseek-flash", "deepseek-flash"), {
    prefix: "main/",
    name: "deepseek-flash",
  });
});

test("the prefix keeps any depth of group path", () => {
  assert.deepEqual(splitReference("team/main/deepseek-flash", "deepseek-flash"), {
    prefix: "team/main/",
    name: "deepseek-flash",
  });
});

test("a reference that does not end with the name yields no prefix", () => {
  assert.deepEqual(splitReference("main/other-combo", "deepseek-flash"), {
    prefix: "",
    name: "deepseek-flash",
  });
});

test("a name that is only a suffix of the reference keeps the whole name", () => {
  assert.deepEqual(splitReference("main/smart", "main"), { prefix: "", name: "main" });
});

test("an empty name leaves the reference whole", () => {
  assert.deepEqual(splitReference("main/", ""), { prefix: "", name: "main/" });
});

test("prefix and name join back into the reference", () => {
  const { prefix, name } = splitReference("main/deepseek-v4.1-flash", "deepseek-v4.1-flash");
  assert.equal(prefix + name, "main/deepseek-v4.1-flash");
});
