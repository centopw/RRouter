import type { ModelProvider } from "../../lib/api";
import {
  alsoMatches,
  canonicalRef,
  type ModelRefGroup,
  type ModelRefRow,
} from "../../lib/model-ref";

/**
 * Provider identity as the registry states it: the display name a reader sees, and the
 * code every model ref uses in its provider segment. Built-in and operator-defined
 * providers resolve through this one map so a custom provider can never fall back to its
 * slug/id where the compiled catalog would have shown a name or shorthand.
 */
export type ProviderLabel = { display: string; code: string };
export type ProviderLabelMap = ReadonlyMap<string, ProviderLabel>;

/** One entry per provider, defaulting to the id when the API omits a name or code. */
export function providerLabelMap(
  providers: readonly ModelProvider[] | undefined,
): Map<string, ProviderLabel> {
  const map = new Map<string, ProviderLabel>();
  for (const provider of providers ?? []) {
    const id = provider.id.trim();
    if (!id) continue;
    const display = (provider.display ?? "").trim() || id;
    const code = (provider.code ?? "").trim() || id;
    map.set(id, { display, code });
  }
  return map;
}

export function providerDisplayOf(labels: ProviderLabelMap, provider: string): string {
  return labels.get(provider)?.display ?? provider;
}

export function providerCodeOf(labels: ProviderLabelMap, provider: string): string {
  return labels.get(provider)?.code ?? provider;
}

/** Filter/picker label: the display name, then the code that appears in model refs. */
export function providerOptionLabel(label: { display: string; code: string }): string {
  const display = label.display.trim();
  const code = label.code.trim();
  if (!display) return code;
  return code && code !== display ? `${display} · ${code}` : display;
}

function groupFor(
  row: ModelRefRow,
  groups: readonly ModelRefGroup[] | undefined,
  groupId: string | undefined,
): ModelRefGroup | undefined {
  const target = groupId ?? row.group;
  return target ? groups?.find((group) => group.id === target) : undefined;
}

/**
 * The canonical ref the Models table shows and copies. A free-form group keeps the
 * `<group>/<code>/<id>` shape `canonicalRef` builds; everywhere else the provider segment
 * is the provider's code, matching what `/v1/models` advertises for the same row.
 */
export function refWithCode(
  row: ModelRefRow,
  groups: readonly ModelRefGroup[] | undefined,
  groupId: string | undefined,
  labels: ProviderLabelMap,
): string {
  const provider = row.provider.trim();
  const id = row.id.trim();
  if (provider === "rrouter" || provider === "") return id || provider;
  const group = groupFor(row, groups, groupId);
  if (group && !group.provider) return canonicalRef(row, groups, groupId);
  const code = (row.code ?? "").trim() || providerCodeOf(labels, provider);
  return id ? `${code}/${id}` : code;
}

/**
 * Every spelling the gateway accepts for the row, excluding the canonical ref: the
 * provider id, the code, the bare id, and any group-qualified variants.
 */
export function spellingsWithCode(
  row: ModelRefRow,
  groups: readonly ModelRefGroup[] | undefined,
  groupId: string | undefined,
  labels: ProviderLabelMap,
): string[] {
  const reference = refWithCode(row, groups, groupId, labels);
  const provider = row.provider.trim();
  const id = row.id.trim();
  if (!id || provider === "" || provider === "rrouter") return [];
  const seen = new Set(alsoMatches(row, groups, groupId));
  seen.add(`${provider}/${id}`);
  const code = (row.code ?? "").trim() || providerCodeOf(labels, provider);
  if (code) seen.add(`${code}/${id}`);
  seen.delete(reference);
  return [...seen];
}

/**
 * Rewrite the provider segment of a stored layout ref into its current code. Group and
 * model segments are left untouched; `rrouter` names have no provider segment to rename.
 */
export function codeRef(ref: string, labels: ProviderLabelMap): string {
  const cut = ref.indexOf("/");
  if (cut <= 0) return ref;
  const provider = ref.slice(0, cut);
  if (provider === "rrouter") return ref;
  const code = providerCodeOf(labels, provider);
  return code === provider ? ref : `${code}${ref.slice(cut)}`;
}
