import assert from "node:assert/strict";
import { test } from "node:test";
import {
  MAX_OUTPUT_TOKENS,
  buildWireRequest,
  type Dialect,
} from "../src/pages/playground/request.ts";

function request(args: {
  dialect?: Dialect;
  temperature?: number;
  topP?: number;
  effort?: string;
  systemText?: string;
}) {
  return buildWireRequest({
    dialect: args.dialect ?? "chat",
    model: "openai/gpt-4.1",
    text: "hello",
    turns: [],
    systemText: args.systemText ?? "",
    temperature: args.temperature,
    effort: args.effort ?? "",
    authKey: "test-key",
    maxTokens: MAX_OUTPUT_TOKENS,
    topP: args.topP,
    stream: true,
  });
}

test("default sampling omits temperature and top_p while keeping max_tokens", () => {
  const { wire, headers } = request({});
  assert.equal("temperature" in wire, false);
  assert.equal("top_p" in wire, false);
  assert.equal(wire.max_tokens, MAX_OUTPUT_TOKENS);
  assert.equal(wire.model, "openai/gpt-4.1");
  assert.equal(wire.stream, true);
  assert.deepEqual(wire.messages, [{ role: "user", content: "hello" }]);
  assert.equal(headers.authorization, "Bearer test-key");
});

test("explicit sampling is sent, including a zero temperature", () => {
  const { wire } = request({ temperature: 0, topP: 0.5 });
  assert.equal(wire.temperature, 0);
  assert.equal(wire.top_p, 0.5);
});

test("each sampling field is sent only when defined", () => {
  assert.equal("temperature" in request({ temperature: 0.7 }).wire, true);
  assert.equal("top_p" in request({ temperature: 0.7 }).wire, false);
  assert.equal("temperature" in request({ topP: 0.9 }).wire, false);
  assert.equal("top_p" in request({ topP: 0.9 }).wire, true);
});

test("messages dialect applies the same sampling defaults and keeps max_tokens", () => {
  const { wire, headers } = request({ dialect: "messages" });
  assert.equal("temperature" in wire, false);
  assert.equal("top_p" in wire, false);
  assert.equal(wire.max_tokens, MAX_OUTPUT_TOKENS);
  assert.equal(wire.system, undefined);
  assert.equal(headers["x-api-key"], "test-key");
  assert.equal(headers["anthropic-version"], "2023-06-01");
});
