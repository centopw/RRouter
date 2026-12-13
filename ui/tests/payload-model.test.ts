import assert from "node:assert/strict";
import { test } from "node:test";
import {
  parsePayload,
  parseResponse,
  stripTruncationSuffix,
} from "../src/lib/payload-model.ts";

const chatBody = {
  model: "gpt-4.1",
  stream: true,
  max_tokens: 512,
  temperature: 0.2,
  messages: [
    { role: "system", content: "You are a helpful assistant." },
    { role: "user", content: "hello" },
    {
      role: "assistant",
      content: "",
      tool_calls: [
        {
          id: "c1",
          type: "function",
          function: { name: "mcp__github__search", arguments: '{"q":"x"}' },
        },
      ],
    },
    { role: "tool", tool_call_id: "c1", content: "result text" },
  ],
  tools: [
    {
      type: "function",
      function: { name: "mcp__github__search", description: "Search GitHub", parameters: { type: "object" } },
    },
    {
      type: "function",
      function: { name: "mcp__github__issues", description: "List issues", parameters: { type: "object" } },
    },
    { type: "function", function: { name: "bash", description: "Run a shell", parameters: { type: "object" } } },
  ],
};

test("openai chat payload splits into header, system, tools and turns", () => {
  const doc = parsePayload(JSON.stringify(chatBody));
  assert.equal(doc.dialect, "openai_chat");
  assert.equal(doc.parsed, true);
  assert.equal(doc.truncated, false);

  const labels = doc.header.map((field) => field.label);
  assert.deepEqual(labels, ["Model", "Stream", "Max tokens", "Temperature"]);
  assert.equal(doc.header[1]!.value, "on");

  assert.equal(doc.system?.text, "You are a helpful assistant.");

  assert.deepEqual(
    doc.tools.map((group) => [group.name, group.tools.length]),
    [["github", 2], ["builtin", 1]],
  );
  assert.equal(doc.tools[0]!.tools[0]!.name, "mcp__github__search");
  assert.equal(doc.tools[0]!.tools[0]!.description, "Search GitHub");

  assert.deepEqual(doc.turns.map((turn) => turn.role), ["user", "assistant", "tool"]);
  const call = doc.turns[1]!.parts.find((part) => part.kind === "tool_call");
  assert.equal(call?.kind, "tool_call");
  if (call?.kind === "tool_call") {
    assert.equal(call.name, "mcp__github__search");
    assert.equal(call.arguments, '{\n  "q": "x"\n}');
  }
  const result = doc.turns[2]!.parts[0]!;
  assert.equal(result.kind, "tool_result");
  if (result.kind === "tool_result") {
    assert.equal(result.name, "mcp__github__search");
    assert.equal(result.text, "result text");
  }
});

const responsesBody = {
  model: "gpt-5",
  stream: false,
  max_output_tokens: 1000,
  instructions: "Be terse.",
  input: [
    { type: "message", role: "user", content: [{ type: "input_text", text: "hi" }] },
    {
      type: "additional_tools",
      tools: [
        {
          type: "namespace",
          name: "codex",
          tools: [
            { type: "function", name: "shell", description: "run a shell" },
            { type: "function", name: "apply_patch", description: "apply a patch" },
          ],
        },
      ],
    },
    { type: "function_call", call_id: "f1", name: "shell", arguments: '{"cmd":"ls"}' },
    { type: "function_call_output", call_id: "f1", output: "file1\nfile2" },
  ],
  tools: [{ type: "function", name: "mcp__github__search", description: "search" }],
};

test("openai responses payload groups namespaces and mcp tools", () => {
  const doc = parsePayload(JSON.stringify(responsesBody));
  assert.equal(doc.dialect, "openai_responses");
  assert.equal(doc.system?.text, "Be terse.");
  assert.equal(doc.header.find((field) => field.label === "Max tokens")?.value, "1K");

  assert.deepEqual(
    doc.tools.map((group) => [group.name, group.tools.length]),
    [["codex", 2], ["github", 1]],
  );

  assert.deepEqual(doc.turns.map((turn) => turn.role), ["user", "assistant", "tool"]);
  const call = doc.turns[1]!.parts[0]!;
  assert.equal(call.kind, "tool_call");
  if (call.kind === "tool_call") assert.equal(call.name, "shell");
  const result = doc.turns[2]!.parts[0]!;
  assert.equal(result.kind, "tool_result");
  if (result.kind === "tool_result") {
    assert.equal(result.name, "shell");
    assert.equal(result.text, "file1\nfile2");
  }
});

const anthropicBody = {
  model: "claude-sonnet-4-5",
  max_tokens: 1024,
  temperature: 1,
  system: [{ type: "text", text: "You are Claude." }],
  tools: [
    { name: "mcp__linear__create", description: "create an issue", input_schema: {} },
    { name: "bash", description: "run a shell", input_schema: {} },
  ],
  messages: [
    { role: "user", content: [{ type: "text", text: "hi" }] },
    {
      role: "assistant",
      content: [{ type: "tool_use", id: "t1", name: "mcp__linear__create", input: { title: "x" } }],
    },
    { role: "user", content: [{ type: "tool_result", tool_use_id: "t1", content: "done" }] },
  ],
};

test("anthropic payload renders system, blocks and tool results", () => {
  const doc = parsePayload(JSON.stringify(anthropicBody));
  assert.equal(doc.dialect, "anthropic_messages");
  assert.equal(doc.system?.text, "You are Claude.");
  assert.deepEqual(
    doc.tools.map((group) => [group.name, group.tools.length]),
    [["linear", 1], ["builtin", 1]],
  );
  assert.deepEqual(doc.turns.map((turn) => turn.role), ["user", "assistant", "user"]);
  const call = doc.turns[1]!.parts[0]!;
  assert.equal(call.kind, "tool_call");
  if (call.kind === "tool_call") {
    assert.equal(call.name, "mcp__linear__create");
    assert.equal(call.arguments, '{\n  "title": "x"\n}');
  }
  const result = doc.turns[2]!.parts[0]!;
  assert.equal(result.kind, "tool_result");
  if (result.kind === "tool_result") {
    assert.equal(result.name, "mcp__linear__create");
    assert.equal(result.text, "done");
  }
});

test("a truncated body still parses the sections that were kept", () => {
  const big = {
    ...chatBody,
    messages: [{ role: "system", content: "S".repeat(200) }, ...chatBody.messages],
  };
  const json = JSON.stringify(big);
  const toolsAt = json.indexOf('"tools"');
  assert.ok(toolsAt > 0);
  const cut = json.slice(0, toolsAt + 20);
  const body = `${cut}\n\n[captured body truncated: kept ${cut.length} of 99999 bytes]`;

  const doc = parsePayload(body, { truncated: true });
  assert.equal(doc.truncated, true);
  assert.equal(doc.parsed, true);
  assert.ok(doc.system?.text.startsWith("S".repeat(200)));
  assert.equal(doc.header[0]!.value, "gpt-4.1");
});

test("an unparseable body falls back to raw text", () => {
  const doc = parsePayload("this is not json");
  assert.equal(doc.parsed, false);
  assert.equal(doc.raw, "this is not json");
  assert.equal(doc.system, null);
  assert.equal(doc.turns.length, 0);
});

test("stripTruncationSuffix removes only the gateway notice", () => {
  const kept = "{}";
  const withSuffix = `${kept}\n\n[captured body truncated: kept 2 of 100 bytes]`;
  assert.deepEqual(stripTruncationSuffix(withSuffix), { text: kept, hadSuffix: true });
  assert.deepEqual(stripTruncationSuffix("{}"), { text: "{}", hadSuffix: false });
});

test("openai chat response parses text, tool calls and usage", () => {
  const doc = parseResponse(
    JSON.stringify({
      id: "chatcmpl-1",
      choices: [
        {
          index: 0,
          message: {
            role: "assistant",
            content: "hello there",
            tool_calls: [{ id: "c1", type: "function", function: { name: "bash", arguments: '{"cmd":"ls"}' } }],
          },
          finish_reason: "tool_calls",
        },
      ],
      usage: { prompt_tokens: 120, completion_tokens: 8, total_tokens: 128, prompt_tokens_details: { cached_tokens: 40 } },
    }),
  );
  assert.equal(doc.parsed, true);
  assert.equal(doc.finish, "tool_calls");
  const text = doc.blocks.find((part) => part.kind === "text");
  assert.equal(text?.kind, "text");
  if (text?.kind === "text") assert.equal(text.text, "hello there");
  assert.equal(doc.usage.find((field) => field.label === "Cached read")?.value, "40");
  assert.equal(doc.usage.find((field) => field.label === "Input tokens")?.value, "120");
});

test("anthropic streamed response accumulates deltas", () => {
  const frames = [
    { type: "message_start", message: { usage: { input_tokens: 10, output_tokens: 0 } } },
    { type: "content_block_delta", delta: { type: "text_delta", text: "Hel" } },
    { type: "content_block_delta", delta: { type: "text_delta", text: "lo" } },
    { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 2 } },
  ];
  const body = frames.map((frame) => `data: ${JSON.stringify(frame)}`).join("\n\n");
  const doc = parseResponse(body, { dialectHint: "anthropic_messages" });
  assert.equal(doc.streamed, true);
  const text = doc.blocks.find((part) => part.kind === "text");
  assert.equal(text?.kind, "text");
  if (text?.kind === "text") assert.equal(text.text, "Hello");
  assert.equal(doc.finish, "end_turn");
});
