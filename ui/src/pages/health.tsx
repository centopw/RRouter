import { useState } from "react";
import { QueryContent } from "../components/query-content";
import { Link } from "react-router-dom";
import { DataTable, type Column } from "../components/table";
import { Badge, Button, Card, CardHeader, Dot, PageHeader, SectionLabel } from "../components/ui";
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
  if (source === "env") return "from the environment";
  if (source === "file") return "from a key file";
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
  const subtitle = "Process, storage, and provider state as the gateway itself reports it.";

  const probeMissing =
    ready.isError && !(ready.error instanceof ApiError && ready.error.status === 503);
  const readiness: { tone: "neutral" | "pos" | "neg"; label: string; via: string } =
    ready.isPending || (probeMissing && system.isPending)
      ? { tone: "neutral", label: "checking readiness", via: "GET /ready" }
      : ready.isSuccess
        ? { tone: "pos", label: "ready · store reachable", via: "GET /ready" }
        : probeMissing && system.isSuccess
          ? { tone: "pos", label: "ready · store reachable", via: "GET /api/system" }
          : probeMissing
            ? { tone: "neg", label: "not ready · gateway unreachable", via: "GET /api/system" }
            : { tone: "neg", label: "not ready · store unreachable", via: "GET /ready" };

  const statusBadge = (
    <Badge
      tone={readiness.tone}
      title={`Readiness from ${readiness.via}: the gateway process plus a read of its store, every 5 s`}
    >
      <Dot tone={readiness.tone === "neutral" ? "muted" : readiness.tone} />
      {readiness.label}
    </Badge>
  );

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
    ["API keys required", yesNo(system.data?.require_api_key, "yes", "no")],
    ["Remote admin", yesNo(system.data?.allow_remote_admin, "allowed", "blocked")],
    ["Static assets", yesNo(system.data?.static_assets, "served from disk", "served by your proxy")],
    ["Master key", keySource(system.data?.master_key_source)],
    ["Custom CORS", yesNo(system.data?.custom_cors, "listed origins allowed", "same origin only")],
    ["Disabled models", (counts?.disabled_models ?? 0).toLocaleString()],
    ["Aliases / combos", `${counts?.aliases ?? 0} / ${counts?.combos ?? 0}`],
  ];
  const payload: Record<string, unknown> = system.data ?? {};
  for (const [key, value] of Object.entries(payload)) {
    if (CONFIGURED.has(key)) continue;
    if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
      configuration.push([label(key), readable(value)]);
    }
  }

  const connectionColumns: Array<Column<Connection>> = [
    {
      key: "name",
      title: "Connection",
      render: (connection) => connection.name ?? connection.provider,
      cellTitle: (connection) => connection.name ?? connection.provider,
    },
    {
      key: "provider",
      title: "Provider",
      width: "160px",
      className: "text-muted",
      render: (connection) => connection.provider,
    },
    {
      key: "backoff",
      title: "Backoff",
      width: "120px",
      align: "right",
      render: (connection) =>
        connection.backoff_level > 0 ? (
          <Badge tone="warn">
            <span className="font-mono tnum">{connection.backoff_level}</span>
          </Badge>
        ) : (
          "—"
        ),
      cellTitle: (connection) =>
        connection.backoff_level > 0 ? `backoff ${connection.backoff_level}` : "no backoff",
    },
    {
      key: "state",
      title: "State",
      width: "110px",
      render: (connection) => (
        <span className="inline-flex items-center gap-1.5">
          <Dot
            tone={
              !connection.is_active ? "muted" : connection.backoff_level > 0 ? "warn" : "pos"
            }
          />
          {connection.is_active ? "active" : "off"}
        </span>
      ),
      cellTitle: (connection) => (connection.is_active ? "active" : "off"),
    },
  ];

  const setupLink = (
    <Link
      to="/setup"
      className="inline-flex h-8 items-center rounded-full border border-line bg-surface-2 px-3 text-body text-fg transition-colors hover:border-line-strong hover:bg-surface-3"
    >
      Run setup again
    </Link>
  );

  return (
    <>
      <PageHeader
        title="Health"
        subtitle={subtitle}
        actions={
          <>
            <Link
              to="/system/logs"
              className="inline-flex h-8 items-center rounded-full border border-line bg-surface px-3 text-body text-muted transition-colors hover:border-line-strong hover:bg-surface-3 hover:text-fg"
            >
              System logs →
            </Link>
            <Button variant="quiet" onClick={() => void refresh()} loading={refreshing} pendingLabel="Refreshing…">
              Refresh
            </Button>
            {setupLink}
            {statusBadge}
          </>
        }
      />

      <p className="mb-4 flex flex-wrap items-center gap-x-2 gap-y-1 text-caption text-faint tnum">
        <Dot tone={stale ? "warn" : answeredAt === 0 ? "muted" : "pos"} />
        <span>
          {answeredAt === 0 ? "Waiting for the first answer" : `Updated ${clock(answeredAt)}`} · readiness
          via {readiness.via} · every {POLL_MS / 1000} s
        </span>
        {stale ? (
          <span className="text-[var(--color-warn-ink)]">
            The last refresh failed; these figures are the previous snapshot.
          </span>
        ) : null}
      </p>

      <QueryContent query={keepSnapshot(system)} label="gateway status">
        <div className="grid grid-cols-1 gap-3 xl:grid-cols-12">
          <div className="grid grid-cols-2 gap-3 xl:col-span-7">
            <KpiTile
              label="Version"
              value={`v${system.data?.version ?? "—"}`}
              tone="info"
              detail={`uptime ${system.data ? uptime(system.data.uptime_secs) : "—"}`}
            />
            <KpiTile
              label="Connections"
              value={counts?.active_connections ?? "—"}
              suffix={`/ ${counts?.connections ?? 0} active`}
              tone={degraded.length > 0 ? "warn" : "pos"}
              detail={
                connections.data ? `${degraded.length} in backoff` : "Backoff status unavailable"
              }
            />
            <KpiTile
              label="API keys"
              value={counts?.api_keys ?? 0}
              tone="accent"
              detail={system.data?.require_api_key ? "enforced" : "not enforced"}
            />
            <KpiTile
              label="Aliases / combos"
              value={`${counts?.aliases ?? 0} / ${counts?.combos ?? 0}`}
              tone="neutral"
              detail={`${(counts?.disabled_models ?? 0).toLocaleString()} disabled models`}
            />
          </div>
          <Card className="flex flex-col justify-between gap-3 rounded-[var(--radius-overlay)] p-4 xl:col-span-5">
            <div className="flex items-center justify-between gap-2">
              <SectionLabel>Readiness</SectionLabel>
              <span className="font-mono text-caption tabular-nums text-faint">every 5 s</span>
            </div>
            <div className="flex items-center gap-2">
              <Dot tone={readiness.tone === "neutral" ? "muted" : readiness.tone} />
              <span className="text-small font-medium text-fg">{readiness.label}</span>
            </div>
            <dl className="grid grid-cols-2 gap-x-3 gap-y-2 border-t border-line pt-3 text-caption">
              <div>
                <dt className="text-faint">source</dt>
                <dd className="font-mono tabular-nums text-fg">{readiness.via}</dd>
              </div>
              <div>
                <dt className="text-faint">updated</dt>
                <dd className="font-mono tabular-nums text-fg">
                  {answeredAt === 0 ? "—" : clock(answeredAt)}
                </dd>
              </div>
            </dl>
          </Card>
        </div>

        <div className="mt-3 grid grid-cols-1 gap-3 xl:grid-cols-12">
          <Card className="xl:col-span-7">
            <CardHeader title="Connected providers" />
            <div className="px-5 pb-4">
              {counts?.providers.length ? (
                <div className="flex flex-wrap gap-1.5">
                  {counts.providers.map((p) => (
                    <Badge key={p} tone="accent">
                      {p}
                    </Badge>
                  ))}
                </div>
              ) : (
                <p className="text-body text-faint">No provider is connected yet.</p>
              )}
            </div>
          </Card>
          <Card className="xl:col-span-5">
            <CardHeader title="Configuration" />
            <dl className="space-y-2 px-5 pb-4 text-body">
              {configuration.map(([term, value]) => (
                <div key={term} className="flex items-baseline justify-between gap-4">
                  <dt className="text-muted">{term}</dt>
                  <dd className="text-right text-ink-soft tnum">{value}</dd>
                </div>
              ))}
            </dl>
          </Card>
        </div>
      </QueryContent>

      <QueryContent query={keepSnapshot(connections)} label="connection state">
        <Card className="mt-3">
          <CardHeader
            title="Connection state"
            action={
              <span className="text-caption text-faint tnum">
                polled every {POLL_MS / 1000} s{connectionsAt ? ` · as of ${connectionsAt}` : ""}
              </span>
            }
          />
          <DataTable<Connection>
            columns={connectionColumns}
            rows={connections.data}
            rowKey={(connection) => connection.id}
            empty="No connections. Add one under Providers."
            caption="Connection state"
            scrollLabel="connections"
          />
        </Card>
      </QueryContent>
    </>
  );
}

export default Health;
