import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import Compression, { formatCompressionEffect } from "../src/pages/compression.tsx";
import type { CompressionStats } from "../src/lib/api.ts";
import { qk } from "../src/lib/queries.ts";
import { GATEWAY_SETTINGS_KEY, type Brand } from "../src/pages/settings/gateway-settings.ts";

function renderCompression(brand?: Brand, stats?: CompressionStats): string {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: Infinity } },
  });
  if (brand !== undefined) {
    client.setQueryData(GATEWAY_SETTINGS_KEY, brand);
  }
  if (stats !== undefined) {
    client.setQueryData([...qk.compressionStats(168), ""], stats);
  }
  return renderToStaticMarkup(
    createElement(QueryClientProvider, { client }, createElement(Compression)),
  );
}

test("formatCompressionEffect handles missing stats, older backends, and combined savings", () => {
  assert.deepEqual(formatCompressionEffect(undefined), {
    requests: "—",
    rtk: { range: "—", percent: null },
    contextMode: { range: "—", percent: null },
    tokensSaved: "—",
    cavemanRequests: "—",
  });

  const legacy: CompressionStats = {
    hours: 168,
    requests: 1204,
    rtk_requests: 1103,
    rtk_before: 18_400_000,
    rtk_after: 5_100_000,
    rtk_saved: 13_300_000,
    rtk_saved_tokens_estimate: 3_325_000,
    caveman_requests: 640,
  };
  assert.deepEqual(formatCompressionEffect(legacy), {
    requests: "1.2K",
    rtk: { range: "18.4M → 5.1M", percent: "−72.3%" },
    contextMode: { range: "—", percent: null },
    tokensSaved: "3.33M",
    cavemanRequests: "640",
  });

  const empty: CompressionStats = {
    hours: 168,
    requests: 0,
    rtk_requests: 0,
    rtk_before: 0,
    rtk_after: 0,
    rtk_saved: 0,
    rtk_saved_tokens_estimate: 0,
    caveman_requests: 0,
    context_requests: 0,
    context_before: 0,
    context_after: 0,
    context_saved: 0,
    context_saved_tokens_estimate: 0,
  };
  assert.deepEqual(formatCompressionEffect(empty), {
    requests: "0",
    rtk: { range: "0 → 0", percent: null },
    contextMode: { range: "0 → 0", percent: null },
    tokensSaved: "0",
    cavemanRequests: "0",
  });

  const combined: CompressionStats = {
    hours: 168,
    requests: 25,
    rtk_requests: 20,
    rtk_before: 100_000,
    rtk_after: 40_000,
    rtk_saved: 60_000,
    rtk_saved_tokens_estimate: 15_000,
    caveman_requests: 12,
    context_requests: 9,
    context_before: 48_213,
    context_after: 3_912,
    context_saved: 44_301,
    context_saved_tokens_estimate: 11_075,
  };
  assert.deepEqual(formatCompressionEffect(combined), {
    requests: "25",
    rtk: { range: "100K → 40K", percent: "−60.0%" },
    contextMode: { range: "48.2K → 3.91K", percent: "−91.9%" },
    tokensSaved: "26.1K",
    cavemanRequests: "12",
  });
});

test("Compression page renders Context Mode card, pipeline order, controls, and 5 effect cells", () => {
  const htmlOff = renderCompression(
    { compression: { rtk: true, context_mode: false, context_mode_level: "balanced", caveman: false } },
    {
      hours: 168,
      requests: 12,
      rtk_requests: 10,
      rtk_before: 20_000,
      rtk_after: 5_000,
      rtk_saved: 15_000,
      rtk_saved_tokens_estimate: 3_750,
      caveman_requests: 2,
    },
  );

  assert.match(htmlOff, /guardrails.*RTK.*Context Mode.*Caveman.*provider/);
  assert.match(htmlOff, /<span>Context Mode<\/span>/);
  assert.match(htmlOff, /input · large tool results/);
  assert.match(htmlOff, /aria-label="Context Mode"/);
  assert.match(htmlOff, /aria-label="Context Mode level: Balanced"/);
  assert.match(htmlOff, /disabled=""[^>]*aria-label="Context Mode level: Balanced"/);
  assert.match(htmlOff, /x-rrouter-context-mode: off/);
  assert.match(htmlOff, /What the model sees/);
  assert.match(htmlOff, /\[\.\.\. 212 lines omitted \.\.\.\]/);
  assert.match(htmlOff, /kept 3912 of 48213 bytes/);
  assert.match(
    htmlOff,
    /Full text for about an hour: GET \/v1\/context\/[0-9a-f]{32}\?q=&lt;words&gt; or \?offset=&lt;line&gt; on this API with the same key\./,
  );
  assert.match(htmlOff, /Otherwise re-run the tool with a narrower filter or range\./);
  assert.match(htmlOff, /for about an hour so the agent can fetch it with the same API key/);
  assert.match(htmlOff, /never written to disk or a database/);
  assert.match(htmlOff, /a restart clears it/);
  assert.match(htmlOff, /The same input always gives the same cut, so prompt caches stay valid/);
  assert.doesNotMatch(htmlOff, /Nothing is stored/);
  assert.match(htmlOff, /tool results over 16 KB keep the best 8 KB/);
  assert.match(htmlOff, /over 8 KB keep the best 4 KB/);
  assert.match(htmlOff, /over 4 KB keep the best 1 KB/);
  assert.match(htmlOff, /Requests compressed/);
  assert.match(htmlOff, /Est\. tokens saved/);
  assert.match(htmlOff, /Caveman requests/);
  assert.doesNotMatch(htmlOff, /<dt[^>]*>Removed<\/dt>/);
  assert.match(htmlOff, /RTK and Context Mode tool-result text only/);

  const rtkIndex = htmlOff.indexOf(">RTK</h2>");
  const contextIndex = htmlOff.indexOf(">Context Mode</h2>");
  const cavemanIndex = htmlOff.indexOf(">Caveman</h2>");
  assert.ok(rtkIndex > -1 && contextIndex > rtkIndex && cavemanIndex > contextIndex);

  const htmlOn = renderCompression({
    compression: { rtk: true, context_mode: true, context_mode_level: "aggressive", caveman: false },
  });
  assert.match(htmlOn, /<span class="text-fg">Context Mode<\/span>/);
  assert.match(htmlOn, /aria-label="Context Mode level: Aggressive"/);
  assert.doesNotMatch(htmlOn, /disabled=""[^>]*aria-label="Context Mode level: Aggressive"/);
});
