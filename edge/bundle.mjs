// Print the exact single-file artifact `egress_deploy` uploads for one platform.
//
//   node edge/bundle.mjs cloudflare
//   node edge/bundle.mjs vercel    > /tmp/api/v1/[...path].js
//   node edge/bundle.mjs netlify
//
// The deployer composes the same two files at compile time (`include_str!`), so this is a
// debugging view of the shipped artifact, not a second build path.
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const platform = process.argv[2];
const adapters = {
  cloudflare: "adapters/cloudflare.js",
  vercel: "adapters/vercel.js",
  netlify: "adapters/netlify.js",
};
const adapter = adapters[platform];
if (!adapter) {
  console.error(`usage: node edge/bundle.mjs <${Object.keys(adapters).join("|")}>`);
  process.exit(2);
}

const read = (path) => readFileSync(join(here, path), "utf8");
process.stdout.write(
  `// builtin:edge-worker (${platform}) — generated from edge/relay.js + edge/${adapter}\n` +
    `${read("relay.js")}\n${read(adapter)}`,
);
