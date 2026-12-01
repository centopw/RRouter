export type LegacyRewrite = "diagnostics" | "provider";

/** Preserve the operator's filters, selection and anchor when resolving an old bookmark. */
export function legacyDestination(
  location: { search: string; hash: string },
  pathname: string,
  rewrite?: LegacyRewrite,
) {
  const { search, hash } = location;
  if (!rewrite) return { pathname, search, hash };

  const params = new URLSearchParams(search);
  if (rewrite === "diagnostics") {
    const tab = params.get("tab");
    if (tab === "logs") pathname = "/system/logs";
    params.delete("tab");
  } else {
    const protocol = params.get("custom");
    if (protocol === "openai" || protocol === "anthropic") {
      params.delete("custom");
      params.set("add", "custom");
      params.set("protocol", protocol);
    }
  }
  return { pathname, search: params.toString(), hash };
}
