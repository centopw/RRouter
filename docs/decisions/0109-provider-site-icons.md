# 0109 — Provider logos ship in the build; custom providers use their own site's icon

- **Status:** Accepted
- **Date:** 2026-12-22
- **Deciders:** maintainers

## Context

The dashboard drew some providers from vector paths and asked Google's favicon service for
the rest. That told Google which providers an installation uses, failed without internet
access in the browser, and never applied to custom providers, which all looked the same.

## Decision

1. **Every built-in provider has a vector logo in the build**
   (`ui/src/components/provider-brands.ts`). The paths come from `@lobehub/icons-static-svg`
   1.107.0 (MIT); only the marks in use are copied, so the package is not a dependency.
2. **A custom provider wears the icon of its own site.** `GET /api/models/providers/{id}/icon`
   takes the provider's saved base URL, reads the icons its page declares, then
   `/favicon.ico`, and repeats on the parent domain, because an `api.` host rarely has one.
   It answers 404 when nothing is found and the dashboard draws the neutral glyph.
3. **The gateway fetches, the browser does not.** No third party sees the provider list.
4. **The caller cannot choose the address.** The endpoint takes a provider id, and only an
   admin can save a base URL. The provider's own host is always allowed, private or not,
   because the gateway already sends it traffic. Every other link or redirect must be a
   public host: private, loopback, link-local and shared addresses, IPv6 literals,
   single-label names and private suffixes are refused.
5. **Only images are served.** The type comes from the bytes, never the site's header. The
   response carries `nosniff` and a sandboxing CSP so an SVG cannot run script. No account
   credential is sent.
6. **Bounded.** 8 seconds per lookup, 256 KiB per icon, 4 redirects. Found icons are kept in
   memory for 24 hours and misses for 1 hour.

## Consequences

- A public name that resolves to a private address is not caught: names are checked, not
  resolved addresses. A reply that is not an image is never returned, so what such a site
  could learn is limited to whether an address answers.
- The parent domain is found by dropping one label, so `api.example.co.uk` tries
  `example.co.uk`, and `example.co.uk` tries `co.uk`, which simply finds nothing.
- A provider that changes its icon shows the old one for up to a day.

## Where in the code

- `crates/rrouter-gateway/src/provider_icon.rs` — lookup, address rules, cache
- `crates/rrouter-gateway/src/routes/catalog/providers.rs` — `icon`
- `ui/src/components/provider-icon.tsx`, `ui/src/components/provider-brands.ts`
