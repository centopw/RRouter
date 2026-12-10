import type { ModelProvider } from "../../lib/api";
import {
  alsoMatches,
  canonicalRef,
  type ModelRefGroup,
  type ModelRefRow,
} from "../../lib/model-ref";

export type ProviderLabel = { display: string; code: string };
export type ProviderLabelMap = ReadonlyMap<string, ProviderLabel>;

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

export function codeRef(ref: string, labels: ProviderLabelMap): string {
  const cut = ref.indexOf("/");
  if (cut <= 0) return ref;
  const provider = ref.slice(0, cut);
  if (provider === "rrouter") return ref;
  const code = providerCodeOf(labels, provider);
  return code === provider ? ref : `${code}${ref.slice(cut)}`;
}
