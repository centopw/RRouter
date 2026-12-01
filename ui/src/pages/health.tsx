import { useState } from "react";
import { QueryContent } from "../components/query-content";
import { Link } from "react-router-dom";
import { DataTable, type Column } from "../components/table";
import { Badge, Button, Card, CardHeader, Dot, PageHeader } from "../components/ui";
import { ApiError, type Connection } from "../lib/api";
import { useConnections, useReady, useSystem } from "../lib/queries";
import { uptime } from "../lib/format";

/**
 * One cadence for the readiness badge, the facts and the connection table. They used to have
 * three: the badge polled, the rest froze at mount, and the page called both "live".
 */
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

/** An unknown token still reads as words rather than as a schema key. */
function phrase(token: string): string {
  return token.replace(/[_-]+/g, " ");
}

/** `master_key_source` is `env` or `file`; an unknown token still reads as words. */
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

/** Keys the Configuration card gives a sentence to; anything else still renders readably. */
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

/**
 * A poll failure must not wipe the page: `QueryContent` paints an error in place of
 * everything, so a query that has already answered keeps rendering its last snapshot and
 * the freshness line above says the refresh failed.
 */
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

  // Readiness is `/ready`, not `/health`: the latter only proves the process is up, which is
  // exactly the green pill this page used to show while the store was unreachable. Where the
  // probe itself cannot answer (a proxy that forwards only `/api`, which the dev server does),
  // the system read stands in: it reads the store too. `via` says which one answered.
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

  // The newest answer on screen, so "as of" can never be newer than the numbers under it.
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
  // A build newer than this page adds a flag: show it in words instead of dropping it.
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
        <div className="grid gap-3 md:grid-cols-3">
          <Card className="px-5 py-4">
            <div className="text-small text-muted">Version</div>
            <div className="mt-1 text-subtitle font-semibold tnum">v{system.data?.version ?? "—"}</div>
            <div className="mt-2 text-caption text-faint tnum">
              uptime {system.data ? uptime(system.data.uptime_secs) : "—"}
            </div>
          </Card>
          <Card className="px-5 py-4">
            <div className="text-small text-muted">Connections</div>
            <div className="mt-1 text-subtitle font-semibold tnum">
              {counts?.active_connections ?? "—"}
              <span className="text-body font-normal text-faint tnum"> / {counts?.connections ?? 0} active</span>
            </div>
            <div className="mt-2 text-caption text-faint tnum">
              {connections.data ? `${degraded.length} in backoff` : "Backoff status unavailable"}
            </div>
          </Card>
          <Card className="px-5 py-4">
            <div className="text-small text-muted">API keys</div>
            <div className="mt-1 text-subtitle font-semibold tnum">{counts?.api_keys ?? 0}</div>
            <div className="mt-2 text-caption text-faint">
              {system.data?.require_api_key ? "enforced" : "not enforced"}
            </div>
          </Card>
        </div>

        <div className="mt-3 grid gap-3 lg:grid-cols-2">
          <Card>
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
          <Card>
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