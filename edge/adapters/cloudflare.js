// Cloudflare Workers (module worker) entry.
//
// `egress_deploy` appends this file to `edge/relay.js` before uploading, so the deployed
// script is one module whose top-level scope already defines `handleRelay`.
export default {
  async fetch(request, env, ctx) {
    return handleRelay(request, env, ctx);
  },
};
