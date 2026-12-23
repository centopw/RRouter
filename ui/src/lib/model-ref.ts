import type { Model, UsageEvent } from "./api";


export type ModelRefRow = Pick<Model, "provider" | "id"> & {
  code?: string;
  ref?: string;
  reference?: string;
  also_matches?: readonly string[];
  group?: string;
};

export type ModelRefGroup = {
  id: string;
  name: string;
  slug?: string;
  provider?: string;
};

export function findModelRef(
  models: readonly Model[] | undefined,
  wanted: string,
): Model | undefined {
  const ref = wanted.trim();
  if (!ref || !models?.length) return undefined;
  const exact = models.find((model) => model.ref === ref) ?? models.find((model) => model.id === ref);
  if (exact) return exact;
  for (let at = ref.indexOf("/"); at > 0; at = ref.indexOf("/", at + 1)) {
    const head = ref.slice(0, at);
    const id = ref.slice(at + 1);
    const direct = models.find(
      (model) => (model.provider === head || model.code === head) && model.id === id,
    );
    if (direct) return direct;
    const lastSlash = head.lastIndexOf("/");
    if (lastSlash > 0) {
      const segment = head.slice(lastSlash + 1);
      const grouped = models.find(
        (model) => (model.provider === segment || model.code === segment) && model.id === id,
      );
      if (grouped) return grouped;
    }
  }
  return undefined;
}

export function canonicalRef(
  row: ModelRefRow,
  groups?: readonly ModelRefGroup[],
  groupId?: string,
): string {
  const id = row.id.trim();
  const provider = row.provider.trim();
  if (!id) return provider;
  if (!provider) return id;

  const targetGroupId = groupId ?? row.group;
  const group = targetGroupId ? groups?.find((candidate) => candidate.id === targetGroupId) : undefined;
  if (group && !group.provider) {
    const prefix = (group.slug ?? group.name).trim();
    if (prefix) {
      if (provider === "rrouter") return `${prefix}/${id}`;
      const code = (row.code ?? "").trim() || provider;
      return `${prefix}/${code}/${id}`;
    }
  }

  if (provider === "rrouter") return id;

  if (!group && row.reference?.trim()) {
    return row.reference.trim();
  }

  return `${provider}/${id}`;
}

export function alsoMatches(
  row: ModelRefRow,
  groups?: readonly ModelRefGroup[],
  groupId?: string,
): string[] {
  const id = row.id.trim();
  const provider = row.provider.trim();
  if (!id || !provider) return [];

  const canonical = canonicalRef(row, groups, groupId);
  if (provider === "rrouter") return canonical === id ? [] : [id];
  const code = (row.code ?? "").trim();
  const targetGroupId = groupId ?? row.group;
  const group = targetGroupId ? groups?.find((candidate) => candidate.id === targetGroupId) : undefined;

  const candidates: string[] = [];
  if (row.also_matches?.length) {
    for (const spelling of row.also_matches) {
      const trimmed = spelling.trim();
      if (trimmed) candidates.push(trimmed);
    }
  }
  if (group && !group.provider) {
    const slugPrefix = (group.slug ?? "").trim();
    const namePrefix = group.name.trim();
    const seg = code || provider;
    if (slugPrefix) candidates.push(`${slugPrefix}/${seg}/${id}`);
    if (namePrefix && namePrefix !== slugPrefix) {
      candidates.push(`${namePrefix}/${seg}/${id}`);
    }
  }
  if (code && code !== provider) {
    candidates.push(`${code}/${id}`);
  }
  candidates.push(`${provider}/${id}`);

  const seen = new Set<string>([canonical]);
  const out: string[] = [];
  for (const candidate of candidates) {
    if (!candidate || seen.has(candidate)) continue;
    seen.add(candidate);
    out.push(candidate);
  }
  return out;
}

export function requestedRefOf(event: Pick<UsageEvent, "requested_model" | "model">): string {
  const literal = event.requested_model?.trim();
  if (literal) return literal;
  return event.model.trim();
}

export function routedTargetOf(
  event: Pick<UsageEvent, "provider" | "model">,
  models?: readonly Model[],
): string {
  const serving = event.provider.trim();
  const raw = event.model.trim();
  if (!serving) return "";
  if (!raw) return serving;

  const exact = models?.find((entry) => entry.provider === serving && entry.id === raw);
  if (exact) return `${serving}/${exact.id}`;

  const matched = findModelRef(models, raw);
  if (matched && matched.provider === serving) {
    return `${serving}/${matched.id}`;
  }

  if (raw.startsWith(`${serving}/`)) return raw;
  return `${serving}/${raw}`;
}

export function canonicalEventRef(
  event: Pick<UsageEvent, "provider" | "model">,
  models?: readonly Model[],
): string {
  const serving = event.provider.trim();
  const raw = event.model.trim();
  if (!serving) return "";

  const exact = models?.find((entry) => entry.provider === serving && entry.id === raw);
  if (exact) return exact.ref;

  const matched = findModelRef(models, raw);
  if (matched && matched.provider === serving) return matched.ref;

  return routedTargetOf(event, models);
}

export function sameAsRef(
  event: Pick<UsageEvent, "provider" | "model" | "requested_model">,
  models?: readonly Model[],
): string | null {
  const requested = requestedRefOf(event);
  const canonical = canonicalEventRef(event, models);
  if (!requested || !canonical || requested === canonical) return null;
  return canonical;
}

export function modelRefFor(
  provider: string,
  model: string,
  models?: readonly Model[],
): string {
  const id = model.trim();
  const serving = provider.trim();
  if (!id) return serving;
  const listed = models?.find((entry) => entry.provider === serving && entry.id === id);
  if (listed) return listed.ref;
  const spelling = findModelRef(models, id);
  if (spelling && (!serving || spelling.provider === serving || spelling.provider === "rrouter")) {
    return spelling.ref;
  }
  if (id.startsWith("combo:") || id.includes("/") || !serving) return id;
  return `${serving}/${id}`;
}
