import { useState } from "react";
import { QueryContent } from "../components/query-content";
import { Link } from "react-router-dom";
import { ArrowsClockwise } from "@phosphor-icons/react";
import { PulseArt } from "../components/hero-art";
import { HERO_PRIMARY, HeroTile, Tile, TileGrid } from "../components/molecules/Tile";
import { ProviderLogo } from "../components/provider-icon";
import { Dot, PageHeader } from "../components/ui";
import { KpiTile } from "../components/molecules/KpiTile";
import { ApiError, type Connection } from "../lib/api";
import { useConnections, useReady, useSystem } from "../lib/queries";
import { uptime } from "../lib/format";

const POLL_MS = 5_000;

function clock(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function yesNo(value: boolean | undefined, yes: string, no: string): string {
  if (value === undefined) return "—";
  return value ? yes : no;
}

function phrase(token: string): string {
  return token.replace(/[_-]+/g, " ");
}

function keySource(source: string | undefined): string {
  if (source === undefined) return "—";
  if (source === "env") return "From the environment";
  if (source === "file") return "From a key file";
  return phrase(source);
}

function readable(value: unknown): string {
  if (typeof value === "boolean") return value ? "yes" : "no";
  if (typeof value === "number") return value.toLocaleString();
  if (typeof value === "string") return phrase(value);
  return "—";
}

function label(key: string): string {
  const words = phrase(key);
  return words.charAt(0).toUpperCase() + words.slice(1);
}

const CONFIGURED = new Set([
  "version",
  "uptime_secs",
  "require_api_key",
  "allow_remote_admin",
  "static_assets",
  "custom_cors",
  "master_key_source",
  "counts",
]);

type Snapshot = {
  status: "pending" | "error" | "success";
  data: unknown;
  error: unknown;
  refetch: () => Promise<unknown>;
};

function keepSnapshot(query: Snapshot): Snapshot {
  return query.data === undefined ? query : { ...query, status: "success" };
}

export function Health() {
  const ready = useReady();
  const system = useSystem(true, { refetchInterval: POLL_MS });
  const connections = useConnections(true, undefined, { refetchInterval: POLL_MS });
  const [refreshing, setRefreshing] = useState(false);

  const counts = system.data?.counts;

  const degraded = connections.data?.filter((c) => c.backoff_level > 0) ?? [];

  const probeMissing =
    ready.isError && !(ready.error instanceof ApiError && ready.error.status === 503);
  const readiness: { tone: "neutral" | "pos" | "neg"; label: string; detail: string } =
    ready.isPending || (probeMissing && system.isPending)
      ? { tone: "neutral", label: "Checking", detail: "Asking the gateway and its database." }
      : ready.isSuccess || (probeMissing && system.isSuccess)
        ? { tone: "pos", label: "Ready", detail: "The gateway is running and can read its database." }
        : probeMissing
          ? { tone: "neg", label: "Gateway not answering", detail: "Check that RRouter is running and that this browser can reach it." }
          : { tone: "neg", label: "Database not answering", detail: "Requests will fail. Check the database and the logs." };

  const answeredAt = Math.max(ready.dataUpdatedAt, system.dataUpdatedAt, connections.dataUpdatedAt);
  const stale =
    (system.isError && system.data !== undefined) ||
    (connections.isError && connections.data !== undefined);
  const connectionsAt = connections.dataUpdatedAt === 0 ? null : clock(connections.dataUpdatedAt);

  const refresh = async () => {
    setRefreshing(true);
    try {
      await Promise.all([ready.refetch(), system.refetch(), connections.refetch()]);
    } finally {
      setRefreshing(false);
    }
  };

  const configuration: Array<[string, string]> = [
    ["API keys", yesNo(system.data?.require_api_key, "Required", "Not required")],
    ["Remote admin", yesNo(system.data?.allow_remote_admin, "Allowed", "This machine only")],
    ["Dashboard files", yesNo(system.data?.static_assets, "Served from disk", "Built in")],
    ["Master key", keySource(system.data?.master_key_source)],
    ["Other websites", yesNo(system.data?.custom_cors, "Listed ones allowed", "Not allowed")],
    ["Models turned off", (counts?.disabled_models ?? 0).toLocaleString()],
    ["Aliases", (counts?.aliases ?? 0).toLocaleString()],
    ["Combos", (counts?.combos ?? 0).toLocaleString()],
  ];
  const payload: Record<string, unknown> = system.data ?? {};
  for (const [key, value] of Object.entries(payload)) {
    if (CONFIGURED.has(key)) continue;
    if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
      configuration.push([label(key), readable(value)]);
    }
  }

  return (
    <>
      <PageHeader
        title="Health"
        actions={
          <Link to="/system/logs" className="inline-flex h-11 items-center rounded-xl bg-surface px-4 text-body font-medium text-fg transition-colors hover:bg-surface-2">
            Open logs
          </Link>
        }
      />

      <TileGrid>
        <HeroTile
          tone={readiness.tone === "neg" ? "coral" : readiness.tone === "neutral" ? "blue" : "mint"}
          title={readiness.label}
          detail={readiness.detail}
          art={<PulseArt />}
        >
          <button type="button" className={HERO_PRIMARY} disabled={refreshing} onClick={() => void refresh()}>
            <ArrowsClockwise size={18} aria-hidden />
            {refreshing ? "Checking…" : "Check again"}
          </button>
        </HeroTile>
        <Tile title="Running" span="col-span-12 min-[1180px]:col-span-4">
          <p className="text-kpi font-bold tnum">{system.data ? uptime(system.data.uptime_secs) : "—"}</p>
          <p className="text-small text-muted">Version {system.data?.version ?? "—"}</p>
          <p role="status" className="mt-auto pt-3 text-small text-muted tnum">
            {stale
              ? "The last check failed, so these figures are older."
              : answeredAt === 0 ? "Waiting for the first answer" : `Checked at ${clock(answeredAt)}, every ${POLL_MS / 1000} seconds`}
          </p>
        </Tile>
      </TileGrid>

      <div className="mt-2.5">
        <QueryContent query={keepSnapshot(system)} label="gateway status">
          <TileGrid>
            <KpiTile className="col-span-6 md:col-span-3" label="Accounts on" value={counts?.active_connections ?? "—"} suffix={`of ${counts?.connections ?? 0}`} />
            <KpiTile className="col-span-6 md:col-span-3" label="Waiting to retry" value={connections.data ? degraded.length : "—"} />
            <KpiTile className="col-span-6 md:col-span-3" label="Providers" value={counts?.providers.length ?? "—"} />
            <KpiTile className="col-span-6 md:col-span-3" label="API keys" value={counts?.api_keys ?? 0} />
          </TileGrid>
        </QueryContent>
      </div>

      <TileGrid className="mt-2.5">
        <Tile title="Accounts" aside={connectionsAt ? `Checked at ${connectionsAt}` : undefined} span="col-span-12 min-[1180px]:col-span-8">
          <QueryContent query={keepSnapshot(connections)} label="connection state">
            {connections.data?.length ? (
              <ul className="grid grid-cols-1 gap-x-8 gap-y-4 md:grid-cols-2">
                {connections.data.map((connection) => (
                  <li key={connection.id} className="flex min-w-0 items-center gap-3">
                    <ProviderLogo provider={connection.provider} />
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-body font-medium" title={connection.name ?? undefined}>{connection.name ?? connection.provider}</p>
                      <p className="truncate text-small text-muted">{connection.provider}</p>
                    </div>
                    <AccountState connection={connection} />
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-body text-muted">
                No accounts yet. <Link to="/providers" className="font-semibold text-accent-text">Add a provider</Link>
              </p>
            )}
          </QueryContent>
        </Tile>
        <Tile title="Configuration" span="col-span-12 min-[1180px]:col-span-4">
          <dl className="grid gap-2.5 text-body">
            {configuration.map(([term, value]) => (
              <div key={term} className="flex items-baseline justify-between gap-4">
                <dt className="text-muted">{term}</dt>
                <dd className="text-right font-medium tnum">{value}</dd>
              </div>
            ))}
          </dl>
        </Tile>
      </TileGrid>
    </>
  );
}

function AccountState({ connection }: { connection: Connection }) {
  const waiting = connection.is_active && connection.backoff_level > 0;
  return (
    <span className="inline-flex shrink-0 items-center gap-2 text-small text-muted">
      <Dot tone={!connection.is_active ? "muted" : waiting ? "warn" : "pos"} />
      {!connection.is_active ? "Off" : waiting ? "Waiting to retry" : "Working"}
    </span>
  );
}

export default Health;
