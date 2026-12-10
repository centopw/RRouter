export const MAX_CANONICAL_NAME = 200;

export function canonicalName(raw: string): string {
  let out = "";
  let pendingDash = false;
  for (const ch of raw.trim()) {
    if (ch.trim() === "" || ch === "_" || ch === "\u3000") {
      pendingDash = true;
      continue;
    }
    if (ch === "/") {
      pendingDash = true;
      continue;
    }
    const keep = /[\p{L}\p{N}.:-]/u.test(ch);
    if (!keep) {
      pendingDash = true;
      continue;
    }
    if (ch === "-") {
      pendingDash = true;
      continue;
    }
    if (pendingDash && out !== "" && !out.endsWith("-") && !out.endsWith("/")) {
      out += "-";
    }
    pendingDash = false;
    out += ch.toLowerCase();
  }
  if (out.length > MAX_CANONICAL_NAME) out = out.slice(0, MAX_CANONICAL_NAME);
  let trimmed = out.replace(/^[-/.]+|[-/.]+$/g, "");
  while (trimmed !== out) {
    out = trimmed;
    trimmed = out.replace(/^[-/.]+|[-/.]+$/g, "");
  }
  return trimmed;
}

export function canonicalSlug(raw: string): string {
  const parts = raw
    .split("/")
    .map(canonicalName)
    .filter((part) => part !== "");
  let joined = parts.join("/");
  while (joined.length > MAX_CANONICAL_NAME && parts.length > 0) {
    const last = parts[parts.length - 1]!;
    if (last.length > 1) {
      parts[parts.length - 1] = last.slice(0, -1);
    } else {
      parts.pop();
    }
    joined = parts.join("/");
  }
  return joined;
}

export function normalisedPreview(raw: string): string | null {
  const typed = raw.trim();
  if (typed === "") return null;
  const canonical = canonicalSlug(typed);
  if (canonical === "" || canonical === typed) return null;
  return canonical;
}
