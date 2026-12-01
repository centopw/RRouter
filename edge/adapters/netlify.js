// Netlify Edge Function entry.
//
// `egress_deploy` appends this file to `edge/relay.js` and uploads the pair as
// `netlify/edge-functions/relay.js`, matched by the `config` below.
function netlifyEnv() {
  try {
    if (globalThis.Netlify && globalThis.Netlify.env && typeof globalThis.Netlify.env.get === "function") {
      return { get: (name) => globalThis.Netlify.env.get(name) };
    }
    if (globalThis.Deno && globalThis.Deno.env && typeof globalThis.Deno.env.get === "function") {
      return { get: (name) => globalThis.Deno.env.get(name) };
    }
  } catch {
    // Falls through to an empty environment: the relay then reports itself unconfigured
    // instead of failing silently with a listener-only failure.
  }
  return {};
}

export default async function netlifyRelay(request) {
  return handleRelay(request, netlifyEnv());
}

export const config = { path: ["/v1/*", "/health"] };
