import { clockTime, compact } from "../../lib/format";
import type {
  ResourceCpu,
  ResourceDatabase,
  ResourceDataDir,
  ResourceHistoryField,
  ResourceHistoryPoint,
  ResourceMemory,
  ResourceNetwork,
  ResourceProcess,
  ResourceRedis,
  SystemResources,
} from "../../lib/api";

export const UNAVAILABLE = "Not available on this system";

export type Headline = { value: string; limit: string; percent: number | null };

export type SeriesPoint = { value: number; tip: string };

export type ResourceWarning = {
  key: "memory" | "disk" | "cpu" | "files" | "connections";
  title: string;
  body: string;
  action: string;
};

export type RankedTable = {
  key: string;
  label: string;
  bytes: number | null;
  rows: number | null;
  share: number | null;
};

export const MEMORY_WARN_PERCENT = 85;
export const DISK_WARN_PERCENT = 85;
export const THROTTLE_WARN_PERCENT = 5;
export const HEADROOM_WARN_PERCENT = 80;

const BYTE_UNITS = ["B", "KB", "MB", "GB", "TB", "PB"];

function finite(value: number | null | undefined): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function scaled(value: number, unit: string): string {
  const text = value >= 100 ? value.toFixed(0) : value.toFixed(1).replace(/\.0$/, "");
  return `${text} ${unit}`;
}

export function bytes(n: number | null | undefined): string {
  if (!finite(n)) return UNAVAILABLE;
  let value = Math.max(0, n);
  let unit = 0;
  while (value >= 1000 && unit < BYTE_UNITS.length - 1) {
    value /= 1000;
    unit += 1;
  }
  return scaled(value, BYTE_UNITS[unit]!);
}

export function rate(n: number | null | undefined): string {
  if (!finite(n)) return UNAVAILABLE;
  return `${bytes(n)}/s`;
}

function trimZeroes(text: string): string {
  return text.includes(".") ? text.replace(/0+$/, "").replace(/\.$/, "") : text;
}

export function cores(n: number | null | undefined): string {
  if (!finite(n)) return UNAVAILABLE;
  return trimZeroes(n.toFixed(n < 10 ? 2 : 0));
}

export function percent(n: number | null | undefined): string {
  if (!finite(n)) return UNAVAILABLE;
  const rounded = Math.round(n * 10) / 10;
  return `${Number.isInteger(rounded) ? rounded : rounded.toFixed(1)}%`;
}

export function count(n: number | null | undefined): string {
  if (!finite(n)) return "—";
  return compact(n);
}

export function tally(n: number | null | undefined): string {
  if (!finite(n)) return UNAVAILABLE;
  return Math.round(n).toLocaleString();
}

function ratio(part: number | null | undefined, whole: number | null | undefined): number | null {
  if (!finite(part) || !finite(whole) || whole <= 0) return null;
  return Math.round((part / whole) * 10_000) / 100;
}

export function diskPercent(dir: ResourceDataDir | null | undefined): number | null {
  if (!dir) return null;
  const free = dir.disk_free_bytes;
  const total = dir.disk_total_bytes;
  if (!finite(free) || !finite(total) || total <= 0) return null;
  return Math.round(((total - free) / total) * 10_000) / 100;
}

export function cpuHeadline(cpu: ResourceCpu | null | undefined): Headline {
  if (!cpu || !finite(cpu.cores_used)) return { value: UNAVAILABLE, limit: "CPU used", percent: null };
  const used = cores(cpu.cores_used);
  if (!finite(cpu.limit_cores)) return { value: used, limit: "vCPU used, limit unknown", percent: cpu.percent_of_limit };
  return {
    value: used,
    limit: `of ${cores(cpu.limit_cores)} vCPU`,
    percent: finite(cpu.percent_of_limit) ? cpu.percent_of_limit : ratio(cpu.cores_used, cpu.limit_cores),
  };
}

export function cpuFootnote(cpu: ResourceCpu | null | undefined): string | null {
  if (!cpu) return null;
  const parts: string[] = [];
  if (finite(cpu.host_cores)) parts.push(`${compact(cpu.host_cores)} cores on the host`);
  if (finite(cpu.throttled_percent) && cpu.throttled_percent > 0) {
    parts.push(`throttled ${percent(cpu.throttled_percent)} of the time`);
  }
  return parts.length > 0 ? parts.join(" · ") : null;
}

export function memoryHeadline(memory: ResourceMemory | null | undefined): Headline {
  if (!memory || !finite(memory.used_bytes)) {
    return { value: UNAVAILABLE, limit: "memory in use", percent: null };
  }
  const used = bytes(memory.used_bytes);
  if (!finite(memory.limit_bytes)) return { value: used, limit: "in use, limit unknown", percent: null };
  return {
    value: used,
    limit: `of ${bytes(memory.limit_bytes)}`,
    percent: ratio(memory.used_bytes, memory.limit_bytes),
  };
}

export function memoryFootnote(memory: ResourceMemory | null | undefined): string | null {
  if (!memory) return null;
  const rss = memory.process_rss_bytes;
  const peak = memory.process_peak_bytes;
  if (!finite(rss) && !finite(peak)) return null;
  const now = finite(rss) ? `${bytes(rss)} in this process` : null;
  const at = finite(peak) ? `${bytes(peak)} at peak` : null;
  return [now, at].filter(Boolean).join(", ") || null;
}

export function storageHeadline(dir: ResourceDataDir | null | undefined): Headline {
  if (!dir) return { value: UNAVAILABLE, limit: "on the data volume", percent: null };
  const total = dir.disk_total_bytes;
  const free = dir.disk_free_bytes;
  if (finite(total) && finite(free)) {
    return {
      value: bytes(total - free),
      limit: `of ${bytes(total)} on the data volume`,
      percent: diskPercent(dir),
    };
  }
  if (!finite(dir.used_bytes)) return { value: UNAVAILABLE, limit: "on the data volume", percent: null };
  return { value: bytes(dir.used_bytes), limit: "in RRouter's data folder", percent: null };
}

export function storageFolderLine(dir: ResourceDataDir | null | undefined): string | null {
  if (!dir || !finite(dir.disk_total_bytes) || !finite(dir.used_bytes)) return null;
  return `RRouter's data folder: ${bytes(dir.used_bytes)}`;
}

export function storageFootnote(dir: ResourceDataDir | null | undefined): string | null {
  if (!dir) return null;
  const parts: string[] = [];
  if (finite(dir.disk_free_bytes)) parts.push(`${bytes(dir.disk_free_bytes)} free`);
  if (dir.path) parts.push(dir.path);
  return parts.length > 0 ? parts.join(" · ") : null;
}

export function networkHeadline(network: ResourceNetwork | null | undefined): Headline {
  if (!network) return { value: UNAVAILABLE, limit: "through the network", percent: null };
  const down = network.received_per_sec;
  const up = network.sent_per_sec;
  if (!finite(down) && !finite(up)) {
    return { value: UNAVAILABLE, limit: "through the network", percent: null };
  }
  return {
    value: finite(down) ? rate(down) : rate(up),
    limit: finite(down) && finite(up) ? `received · ${rate(up)} sent` : finite(down) ? "received" : "sent",
    percent: null,
  };
}

export function networkFootnote(network: ResourceNetwork | null | undefined): string | null {
  if (!network) return null;
  const down = network.received_bytes_total;
  const up = network.sent_bytes_total;
  if (!finite(down) && !finite(up)) return null;
  if (finite(down) && finite(up)) return `${bytes(down)} received, ${bytes(up)} sent since this network came up`;
  return finite(down) ? `${bytes(down)} received since this network came up` : `${bytes(up)} sent since this network came up`;
}

const TABLE_LABELS: Record<string, string> = {
  request_captures: "Captured requests",
  capture_blocks: "Captured requests",
  capture_block_orphans: "Captured requests",
  usage: "Request history",
  attempts: "Attempts",
  audit_events: "Audit log",
  compression_events: "Compression events",
  context_snapshots: "Context snapshots",
  context_tool_groups: "Context tool groups",
  response_cache: "Response cache",
  semantic_cache: "Semantic cache",
  doctor_findings: "Doctor findings",
  doctor_runs: "Doctor runs",
  doctor_dismissals: "Doctor dismissals",
  connection_stats: "Per-account usage",
  quota_ping_samples: "Quota samples",
  quota_pings: "Quota pings",
  probe_runs: "Probe runs",
  connections: "Accounts",
  api_keys: "API keys",
  users: "Users",
  user_sessions: "Sessions",
  user_recovery_codes: "Recovery codes",
  teams: "Teams",
  team_members: "Team members",
  invites: "Invites",
  models: "Models",
  disabled_models: "Disabled models",
  model_aliases: "Aliases",
  model_presets: "Presets",
  model_preferences: "Model preferences",
  combos: "Combos",
  prompt_templates: "Templates",
  prompt_template_versions: "Template versions",
  eval_runs: "Eval runs",
  eval_results: "Eval results",
  webhook_endpoints: "Webhooks",
  free_models: "Free models",
  free_mode: "Free mode",
  credit_accounts: "Credits",
  credit_ledger: "Credit ledger",
  events_outbox: "Event queue",
  provider_profiles: "Provider profiles",
  account_quotas: "Account quotas",
  key_models: "Key models",
  data_migrations: "Schema bookkeeping",
};

const ROW_SOURCES: Record<string, string> = { "captured requests": "request_captures" };

export function tableLabel(name: string): string {
  return TABLE_LABELS[name] ?? name;
}

export function databaseName(backend: ResourceDatabase["backend"] | null | undefined): string {
  if (backend === "postgres") return "Postgres";
  if (backend === "sqlite") return "SQLite";
  return UNAVAILABLE;
}

export function databasePlacement(backend: ResourceDatabase["backend"] | null | undefined): string | null {
  if (backend === "postgres") {
    return "The database lives in Postgres's own data directory, here or on another machine, and is reported separately from the storage figures.";
  }
  if (backend === "sqlite") return "The database sits inside RRouter's data folder, so it is included in the storage figures.";
  return null;
}

export function rankedTables(
  database: ResourceDatabase | null | undefined,
  limit = 6,
): RankedTable[] {
  const tables = database?.tables ?? [];
  const merged = new Map<string, { label: string; bytes: number | null; rows: number | null }>();
  for (const table of tables) {
    const label = tableLabel(table.name);
    const key = label.toLowerCase();
    const source = ROW_SOURCES[key];
    const rows = finite(table.rows) && table.rows >= 0 ? table.rows : null;
    const row = merged.get(key);
    if (!row) {
      merged.set(key, { label, bytes: table.bytes, rows: source === undefined || source === table.name ? rows : null });
      continue;
    }
    row.bytes = add(row.bytes, table.bytes);
    if (source === undefined) row.rows = add(row.rows, rows);
    else if (source === table.name) row.rows = rows;
  }
  const total = finite(database?.total_bytes) ? database.total_bytes : null;
  return [...merged.entries()]
    .map(([key, row]) => ({
      key,
      label: row.label,
      bytes: row.bytes,
      rows: row.rows,
      share: ratio(row.bytes, total),
    }))
    .sort((a, b) => {
      if (a.bytes === null && b.bytes === null) return 0;
      if (a.bytes === null) return 1;
      if (b.bytes === null) return -1;
      return b.bytes - a.bytes;
    })
    .slice(0, limit);
}

function add(a: number | null, b: number | null): number | null {
  if (a === null) return b;
  if (b === null) return a;
  return a + b;
}

export function resourceWarnings(sample: SystemResources | undefined | null): ResourceWarning[] {
  if (!sample) return [];
  const warnings: ResourceWarning[] = [];
  const memory = sample.memory;
  const memoryPercent = ratio(memory?.used_bytes, memory?.limit_bytes);
  if (memoryPercent !== null && memoryPercent > MEMORY_WARN_PERCENT) {
    warnings.push({
      key: "memory",
      title: "Memory is nearly full",
      body: `The gateway is using ${bytes(memory!.used_bytes)} of its ${bytes(memory!.limit_bytes)} limit. Past the limit the kernel kills the process without a warning.`,
      action: "Restart with a higher memory limit.",
    });
  }
  const dir = sample.storage?.data_dir;
  const disk = diskPercent(dir);
  if (disk !== null && disk > DISK_WARN_PERCENT) {
    const postgres = sample.storage?.database?.backend === "postgres";
    warnings.push({
      key: "disk",
      title: "The filesystem is nearly full",
      body: `The filesystem holding ${dir?.path ?? "the data directory"} has ${bytes(dir?.disk_free_bytes)} free of ${bytes(dir?.disk_total_bytes)}.${postgres ? " Postgres keeps its own data directory, here or on another machine, and is reported separately." : ""}`,
      action: postgres
        ? "Move the data directory to a larger filesystem."
        : "Shorten what Runtime keeps, or move the data directory to a larger filesystem.",
    });
  }
  const throttled = sample.cpu?.throttled_percent;
  if (finite(throttled) && throttled > THROTTLE_WARN_PERCENT) {
    warnings.push(cpuWarning(sample.cpu));
  }
  const open = ratio(sample.process?.open_files, sample.process?.open_files_limit);
  if (open !== null && open > HEADROOM_WARN_PERCENT) {
    warnings.push({
      key: "files",
      title: "Open files are close to the limit",
      body: `${tally(sample.process?.open_files)} of ${tally(sample.process?.open_files_limit)} file handles are in use. A refused handle fails the request it was opened for.`,
      action: "Raise the file limit for the container, for example ulimit -n 65535.",
    });
  }
  const database = sample.storage?.database;
  const connections = ratio(database?.connections, database?.max_connections);
  if (connections !== null && connections > HEADROOM_WARN_PERCENT) {
    warnings.push({
      key: "connections",
      title: "Database connections are nearly used up",
      body: `${tally(database?.connections)} of ${tally(database?.max_connections)} connections are open. A request that cannot get one waits, then fails.`,
      action: "Lower the connection pool size, or raise max_connections on the database server.",
    });
  }
  return warnings;
}

export function cpuRaise(cpu: ResourceCpu | null | undefined): { from: string; to: string } | null {
  const limit = cpu?.limit_cores;
  const host = cpu?.host_cores;
  if (!finite(limit) || !finite(host) || host <= 0) return null;
  const target = Math.min(limit * 2, host);
  const from = cores(limit);
  const to = cores(target);
  if (target > limit && from !== to) return { from, to };
  return null;
}

export function throttleAdvice(cpu: ResourceCpu | null | undefined): string {
  const raise = cpuRaise(cpu);
  if (raise) return `Raise the CPU limit from ${raise.from} to ${raise.to} vCPU.`;
  const host = cpu?.host_cores;
  if (finite(cpu?.limit_cores) && finite(host) && host > 0) {
    return `The limit already covers all ${compact(host)} cores on the host; the gateway is CPU-bound, not held back by the limit.`;
  }
  return "Raise the CPU limit for the container.";
}

export function cpuWarning(cpu: ResourceCpu | null | undefined): ResourceWarning {
  const spent = percent(cpu?.throttled_percent);
  const limit = cpu?.limit_cores;
  const host = cpu?.host_cores;
  const raise = cpuRaise(cpu);
  const known = finite(host) && host > 0;
  const covers = !raise && finite(limit) && known;
  const held = `The gateway was held back for ${spent} of the sample window`;
  return {
    key: "cpu",
    title: covers ? "The gateway has no CPU headroom" : "The CPU limit is slowing the gateway",
    body: raise
      ? `The limit held the gateway back for ${spent} of the sample window, at ${raise.from} vCPU.`
      : covers
        ? `${held}, and its limit already covers all ${compact(host)} cores on the host.`
        : finite(limit)
          ? `${held}, at ${cores(limit)} vCPU.`
          : `${held}.`,
    action: throttleAdvice(cpu),
  };
}

export function coverageNotes(sample: SystemResources | undefined | null): string[] {
  if (!sample) return [];
  const notes: string[] = [];
  if (sample.scope === "process") {
    notes.push(
      "CPU, memory and disk reads and writes cover only the gateway process. Network traffic is the whole machine's.",
    );
  } else if (sample.scope === "container") {
    notes.push("Figures cover this container.");
  }
  if (sample.scope === "process" || sample.scope === "container") {
    if (sample.storage?.data_dir) {
      notes.push(
        "Free disk space is for the filesystem that holds the data directory, not for every disk on the machine.",
      );
    }
    notes.push("With several replicas, only the one that answered this page is shown.");
  }
  if (sample.storage?.database?.backend === "postgres") {
    notes.push(
      "The database size and connection count come from Postgres itself, and the count includes every client on this database. Postgres keeps its data in its own directory, here or on another machine, so the database size is separate from the storage figures. Postgres's own CPU and memory are not visible to RRouter.",
    );
  }
  return notes;
}

export function sampleTimeMs(at: number | string | null | undefined): number | null {
  if (at === null || at === undefined) return null;
  if (typeof at === "string") {
    const parsed = Date.parse(at);
    return Number.isFinite(parsed) ? parsed : null;
  }
  if (!Number.isFinite(at)) return null;
  return at > 1e12 ? at : at * 1000;
}

export function sampledLine(sample: SystemResources | undefined | null): string | undefined {
  if (!sample) return undefined;
  const at = sampleTimeMs(sample.sampled_at);
  const coverage =
    sample.scope === "container" ? "for this container only" : sample.scope === "process" ? "for this process only" : "coverage unknown";
  const every = finite(sample.interval_secs) ? `Sampled every ${sample.interval_secs} s` : "Sampled";
  return at === null ? `${every}, ${coverage}` : `${every} · read at ${clockTime(at)} · ${coverage}`;
}

export function historyNote(history: ResourceHistoryPoint[] | null | undefined): string | null {
  if (!history || history.length === 0) {
    return "History starts empty after a restart and fills in over the first hour.";
  }
  return null;
}

type Sample = { at: number; value: number };

function samples(history: ResourceHistoryPoint[] | null | undefined, field: ResourceHistoryField): Sample[] {
  const points: Sample[] = [];
  for (const entry of history ?? []) {
    const at = sampleTimeMs(entry.at);
    const value = entry[field];
    if (at === null || !finite(value)) continue;
    points.push({ at, value });
  }
  return points;
}

function peaks(points: Sample[], buckets: number): Sample[] {
  if (points.length < 2) return [];
  const size = Math.max(1, Math.ceil(points.length / buckets));
  const series: Sample[] = [];
  for (let start = 0; start < points.length; start += size) {
    const bucket = points.slice(start, start + size);
    series.push(bucket.reduce((best, point) => (point.value > best.value ? point : best), bucket[0]!));
  }
  return series;
}

export function historySeries(
  history: ResourceHistoryPoint[] | null | undefined,
  field: ResourceHistoryField,
  format: (n: number) => string,
  buckets = 48,
): SeriesPoint[] {
  return peaks(samples(history, field), buckets).map((peak) => ({
    value: peak.value,
    tip: `${clockTime(peak.at)} · ${format(peak.value)}`,
  }));
}

export function cpuSeries(
  history: ResourceHistoryPoint[] | null | undefined,
  limit: number | null | undefined,
  buckets = 48,
): SeriesPoint[] {
  const ofLimit = finite(limit) && limit > 0;
  const top = ofLimit ? limit : 1;
  return peaks(samples(history, "cpu_cores"), buckets).map((peak) => ({
    value: (peak.value / top) * 100,
    tip: ofLimit
      ? `${clockTime(peak.at)} · ${percent((peak.value / top) * 100)} of the limit (${cores(peak.value)} vCPU)`
      : `${clockTime(peak.at)} · ${cores(peak.value)} vCPU`,
  }));
}

export function databaseConnections(database: ResourceDatabase | null | undefined): string {
  if (!database) return UNAVAILABLE;
  const open = database.connections;
  const max = database.max_connections;
  if (finite(open) && finite(max)) return `${tally(open)} of ${tally(max)}`;
  if (finite(open)) return `${tally(open)} open`;
  if (finite(max)) return `Limit ${tally(max)}`;
  return UNAVAILABLE;
}

export function openFiles(process: ResourceProcess | null | undefined): string {
  if (!process) return UNAVAILABLE;
  const open = process.open_files;
  const max = process.open_files_limit;
  if (finite(open) && finite(max)) return `${tally(open)} of ${tally(max)}`;
  if (finite(open)) return `${tally(open)} open`;
  if (finite(max)) return `Limit ${tally(max)}`;
  return UNAVAILABLE;
}

export function redisLine(redis: ResourceRedis | null | undefined): string {
  if (!redis) return "Not connected";
  const parts: string[] = [];
  if (finite(redis.used_memory_bytes)) parts.push(`${bytes(redis.used_memory_bytes)} in use`);
  if (finite(redis.connected_clients)) parts.push(`${tally(redis.connected_clients)} clients`);
  return parts.length > 0 ? parts.join(", ") : UNAVAILABLE;
}

export type ResourceFact = { label: string; value: string };

export function resourceFacts(sample: SystemResources | undefined | null): ResourceFact[] {
  if (!sample) return [];
  const cpu = sample.cpu;
  const process = sample.process;
  const facts: ResourceFact[] = [
    {
      label: "CPU limit",
      value: finite(cpu?.limit_cores) ? `${cores(cpu.limit_cores)} vCPU` : UNAVAILABLE,
    },
    {
      label: "Cores on the host",
      value: finite(cpu?.host_cores) ? compact(cpu.host_cores) : UNAVAILABLE,
    },
    {
      label: "CPU throttling",
      value: finite(cpu?.throttled_percent) ? `${percent(cpu.throttled_percent)} of the time` : UNAVAILABLE,
    },
    {
      label: "Threads",
      value: tally(process?.threads),
    },
    { label: "Open files", value: openFiles(process) },
    { label: "Database connections", value: databaseConnections(sample.storage?.database) },
    { label: "Disk reads and writes", value: diskIoLine(sample) },
    {
      label: "Requests in flight",
      value: tally(process?.requests_in_flight),
    },
    {
      label: "Uptime",
      value: finite(process?.uptime_secs) ? uptimeWords(process.uptime_secs) : UNAVAILABLE,
    },
    {
      label: "Process memory",
      value:
        finite(sample.memory?.process_rss_bytes) && finite(sample.memory?.process_peak_bytes)
          ? `${bytes(sample.memory.process_rss_bytes)} now · ${bytes(sample.memory.process_peak_bytes)} at peak`
          : UNAVAILABLE,
    },
    { label: "Redis", value: redisLine(sample.redis) },
  ];
  return facts;
}

export function uptimeWords(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  const days = Math.floor(s / 86_400);
  const hours = Math.floor((s % 86_400) / 3600);
  const minutes = Math.floor((s % 3600) / 60);
  if (days > 0) return `${days} ${days === 1 ? "day" : "days"}, ${hours} h`;
  if (hours > 0) return `${hours} h, ${minutes} min`;
  return `${minutes} min`;
}

export function diskIoLine(sample: SystemResources | undefined | null): string {
  const io = sample?.disk_io;
  if (!io) return UNAVAILABLE;
  const read = finite(io.read_per_sec) ? `${rate(io.read_per_sec)} read` : null;
  const written = finite(io.written_per_sec) ? `${rate(io.written_per_sec)} written` : null;
  if (read && written) return `${read} · ${written}`;
  return read ?? written ?? UNAVAILABLE;
}
