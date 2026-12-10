export type AttributionGroup = "session" | "end_user" | "tag";

export type AttributionFilters = {
  hours: number | null;
  group: AttributionGroup;
  session: string;
  endUser: string;
  tag: string;
};

export type UsageAttributionRow = {
  value: string | null;
  requests: number;
  errors: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  cost_micros: number;
  avg_latency_ms: number;
};

export const ATTRIBUTION_GROUPS: ReadonlyArray<{
  id: AttributionGroup;
  label: string;
  empty: string;
}> = [
  { id: "session", label: "Sessions", empty: "No session" },
  { id: "end_user", label: "End users", empty: "No end user" },
  { id: "tag", label: "Tags", empty: "No tag" },
];

export function attributionGroupLabel(group: AttributionGroup): string {
  return ATTRIBUTION_GROUPS.find((item) => item.id === group)?.label ?? "Sessions";
}

export function attributionEmptyLabel(group: AttributionGroup): string {
  return ATTRIBUTION_GROUPS.find((item) => item.id === group)?.empty ?? "Unattributed";
}

export function attributionQuery(filters: AttributionFilters): string {
  const query = new URLSearchParams({ group_by: filters.group });
  if (filters.hours !== null) query.set("hours", String(filters.hours));
  const session = filters.session.trim();
  const endUser = filters.endUser.trim();
  const tag = filters.tag.trim();
  if (session !== "") query.set("session_id", session);
  if (endUser !== "") query.set("end_user", endUser);
  if (tag !== "") query.set("tag", tag);
  return query.toString();
}

export function hasAttributionFilters(filters: AttributionFilters): boolean {
  return (
    filters.session.trim() !== "" ||
    filters.endUser.trim() !== "" ||
    filters.tag.trim() !== ""
  );
}

function count(value: unknown): number {
  const parsed = typeof value === "number" ? value : Number(value);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : 0;
}

export function attributionRow(raw: unknown): UsageAttributionRow | null {
  if (raw === null || typeof raw !== "object") return null;
  const read = (key: string): unknown => Reflect.get(raw, key);
  const value = read("value");
  return {
    value: typeof value === "string" ? value : null,
    requests: count(read("requests")),
    errors: count(read("errors")),
    input_tokens: count(read("input_tokens")),
    output_tokens: count(read("output_tokens")),
    cache_read_tokens: count(read("cache_read_tokens")),
    cache_write_tokens: count(read("cache_write_tokens")),
    cost_micros: count(read("cost_micros")),
    avg_latency_ms: count(read("avg_latency_ms")),
  };
}

export function attributionRows(body: unknown): UsageAttributionRow[] {
  if (body === null || typeof body !== "object" || !("data" in body)) return [];
  const data = body.data;
  if (!Array.isArray(data)) return [];
  const rows: UsageAttributionRow[] = [];
  for (const item of data) {
    const row = attributionRow(item);
    if (row !== null) rows.push(row);
  }
  return rows;
}

export function attributionTokens(row: UsageAttributionRow): number {
  return (
    row.input_tokens +
    row.output_tokens +
    row.cache_read_tokens +
    row.cache_write_tokens
  );
}

export function attributionErrorRate(row: UsageAttributionRow): number {
  return row.requests === 0 ? 0 : (row.errors / row.requests) * 100;
}
