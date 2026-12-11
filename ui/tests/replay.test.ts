import assert from "node:assert/strict";
import { test } from "node:test";
import { replayBodyText, replayPath } from "../src/lib/api.ts";

test("replayPath targets the request's replay endpoint and encodes the id", () => {
  assert.equal(replayPath("a3f1"), "/api/usage/a3f1/replay");
  assert.equal(replayPath("../settings"), "/api/usage/..%2Fsettings/replay");
});

test("replayBodyText pretty-prints JSON responses and keeps text whole", () => {
  assert.equal(
    replayBodyText({ choices: [{ message: { content: "hi" } }] }),
    '{\n  "choices": [\n    {\n      "message": {\n        "content": "hi"\n      }\n    }\n  ]\n}',
  );
  assert.equal(replayBodyText("data: [DONE]\n\n"), "data: [DONE]\n\n");
  assert.equal(replayBodyText(null), "");
  assert.equal(replayBodyText(undefined), "");
});
