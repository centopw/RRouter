// Vercel Node function entry (`api/v1/[...path].js`).
//
// Vercel refuses the Edge runtime for deployments (`invalid_function_runtime`, then
// "Edge runtime is deprecated and cannot be used for anonymous deployments"), so this is
// a Node function. It converts the Node `req`/`res` pair to a Fetch `Request`/`Response`
// and pipes the upstream body back with `Readable.fromWeb` — the whole point being that
// the body is never buffered on the way out.
//
// `egress_deploy` appends this file to `edge/relay.js` before upload.
const { Readable } = require("node:stream");

/** Headers Node has already resolved and fetch must recompute or must not repeat. */
const NODE_ONLY_HEADERS = new Set(["host", "connection", "content-length", "transfer-encoding", "accept-encoding"]);

module.exports = async function vercelRelay(req, res) {
  const origin = `http://${req.headers.host || "localhost"}`;
  const url = new URL(req.url || "/", origin);

  const headers = new Headers();
  for (const [name, value] of Object.entries(req.headers)) {
    const lower = name.toLowerCase();
    if (NODE_ONLY_HEADERS.has(lower)) continue;
    if (Array.isArray(value)) headers.set(name, value.join(", "));
    else if (value !== undefined) headers.set(name, String(value));
  }

  let body;
  if (req.method !== "GET" && req.method !== "HEAD") {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    body = chunks.length ? Buffer.concat(chunks) : undefined;
  }

  const request = new Request(url, { method: req.method || "GET", headers, body });
  const response = await handleRelay(request, process.env);

  res.statusCode = response.status;
  response.headers.forEach((value, name) => {
    try {
      res.setHeader(name, value);
    } catch {
      // A response header the Node server refuses (for example a hop-by-hop name) must
      // not fail an otherwise complete answer.
    }
  });

  if (!response.body) {
    res.end();
    return;
  }
  const stream = Readable.fromWeb(response.body);
  stream.on("error", () => {
    // The upstream died mid-body: the status line is already out, so the only honest
    // signal left is to end the response rather than fabricate bytes.
    res.destroy();
  });
  stream.pipe(res);
};
