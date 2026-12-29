import { useMemo, useState } from "react";
import {
  Badge,
  Button,
  ConfirmDialog,
  ErrorNote,
  Field,
  Input,
  Modal,
  PageHeader,
  cx,
} from "../components/ui";
import { Plus } from "@phosphor-icons/react";
import { EventsArt } from "../components/hero-art";
import { HERO_PRIMARY, HeroTile, Tile, TileGrid } from "../components/molecules/Tile";
import { DataTable, type Column } from "../components/table";
import { Checkbox, Heading, Toggle } from "../components/atoms";
import { when } from "../lib/format";
import {
  useCreateWebhook,
  useDeleteWebhook,
  useIsAdmin,
  useUpdateWebhook,
  useWebhookStatus,
  useWebhooks,
} from "../lib/queries";
import type { Webhook, WebhookAttempt, WebhookStatus } from "../lib/api";

export default function Webhooks() {
  const isAdmin = useIsAdmin();
  const list = useWebhooks(isAdmin);
  const status = useWebhookStatus(isAdmin);
  const update = useUpdateWebhook();
  const remove = useDeleteWebhook();

  const [editing, setEditing] = useState<Webhook | "new" | null>(null);
  const [deleting, setDeleting] = useState<Webhook | null>(null);
  const [failure, setFailure] = useState<unknown>(null);

  const rows = list.data?.webhooks ?? [];
  const vocabulary = useMemo(() => {
    const types = list.data?.event_types;
    if (Array.isArray(types) && types.length > 0) return types;
    return (list.data?.event_types_csv ?? "")
      .split(",")
      .map((entry) => entry.trim())
      .filter(Boolean);
  }, [list.data]);

  const unready = rows.filter((row) => row.enabled && !row.secret_configured);

  if (!isAdmin) {
    return (
      <Tile>
        <Heading level={2} className="text-body font-semibold">Webhooks are for admins</Heading>
        <p className="mt-1 text-body text-muted">Ask a gateway administrator to add or change an endpoint.</p>
      </Tile>
    );
  }

  const columns: Array<Column<Webhook>> = [
    {
      key: "url",
      title: "Endpoint",
      render: (row) => (
        <div className="min-w-0">
          <div className="max-w-[420px] truncate font-mono text-small text-fg" title={row.url}>
            {row.url}
          </div>
          <div className="mt-0.5 text-caption text-faint tnum">
            {row.updated_at ? `Updated ${when(row.updated_at)}` : `Added ${when(row.created_at)}`}
          </div>
        </div>
      ),
    },
    {
      key: "events",
      title: "Events",
      width: "16rem",
      render: (row) =>
        row.event_types.includes("*") ? (
          <Badge tone="accent" title="every event this gateway records">
            All events
          </Badge>
        ) : (
          <span className="flex flex-wrap gap-1">
            {row.event_types.map((type) => (
              <Badge key={type} tone="neutral">
                {type}
              </Badge>
            ))}
          </span>
        ),
    },
    {
      key: "secret",
      title: "Signing",
      width: "14rem",
      render: (row) => (
        <div className="min-w-0">
          <Badge
            tone={!row.has_secret ? "warn" : row.secret_configured ? "pos" : "warn"}
            title={
              !row.has_secret
                ? "no signing secret is configured for this endpoint"
                : row.secret_configured
                  ? "the signing variable resolves in the gateway environment"
                  : "the named variable is not set (or is not UTF-8) in the gateway environment"
            }
          >
            {!row.has_secret ? "Not signed" : row.secret_configured ? "Signed" : "Secret not set"}
          </Badge>
          <div
            className="mt-0.5 truncate font-mono text-caption text-faint"
            title="environment variable name, never its value"
          >
            {row.secret_env ?? "No secret"}
          </div>
          {!row.secret_configured && row.has_secret ? (
            <div className="mt-0.5 text-caption text-warn">
              Deliveries fail until it is set
            </div>
          ) : null}
        </div>
      ),
    },
    {
      key: "enabled",
      title: "Enabled",
      width: "6rem",
      wrap: true,
      render: (row) => (
        <div className="flex flex-col gap-0.5">
          <Toggle
            size="sm"
            checked={row.enabled}
            label={`${row.url} ${row.enabled ? "enabled" : "disabled"}`}
            disabled={update.isPending}
            onChange={(next) =>
              update.mutate({ id: row.id, patch: { enabled: next } }, { onError: setFailure })
            }
          />
          <span className="text-caption text-faint">
            {row.ready ? "Ready" : row.enabled ? "Cannot deliver" : "Off"}
          </span>
        </div>
      ),
    },
    {
      key: "actions",
      title: "Actions",
      srOnlyTitle: true,
      align: "right",
      width: "9rem",
      render: (row) => (
        <span className="flex justify-end gap-1.5">
          <Button variant="secondary" onClick={() => setEditing(row)}>
            Edit
          </Button>
          <Button variant="danger" onClick={() => setDeleting(row)}>
            Delete
          </Button>
        </span>
      ),
    },
  ];

  return (
    <>
      {editing ? (
        <WebhookModal
          webhook={editing === "new" ? null : editing}
          vocabulary={vocabulary}
          onClose={() => setEditing(null)}
        />
      ) : null}

      <ConfirmDialog
        open={deleting !== null}
        title="Delete webhook endpoint"
        message={
          <>
            Remove <span className="font-mono">{deleting?.url}</span>? It stops receiving
            events immediately. The signing secret lives in the environment, not in RRouter,
            so nothing else is touched.
          </>
        }
        confirmLabel="Delete endpoint"
        busy={remove.isPending}
        error={remove.error ?? failure}
        onConfirm={() => {
          if (deleting) {
            remove.mutate(deleting.id, {
              onError: setFailure,
              onSuccess: () => setDeleting(null),
            });
          }
        }}
        onClose={() => {
          if (!remove.isPending) {
            remove.reset();
            setFailure(null);
            setDeleting(null);
          }
        }}
      />

      <PageHeader title="Webhooks" />

      {unready.length > 0 ? (
        <div role="alert" className="mb-2.5 rounded-2xl bg-warn-tint px-[22px] py-4 text-body text-warn-ink">
          <p className="font-semibold">
            {unready.length === 1 ? "1 endpoint cannot deliver" : `${unready.length} endpoints cannot deliver`}
          </p>
          <p className="mt-1 text-small">
            Set {unready.map((row) => row.secret_env ?? "the signing variable").join(", ")} in the gateway's environment
            and restart it, or turn the endpoint off. Until then every matching event fails.
          </p>
        </div>
      ) : null}
      {failure ? (
        <div className="mb-4">
          <ErrorNote error={failure} />
        </div>
      ) : null}
      <TileGrid>
        <HeroTile
          tone="violet"
          title={!list.data ? "Webhooks" : rows.length === 0 ? "No webhooks yet" : rows.length === 1 ? "1 endpoint" : `${rows.length} endpoints`}
          detail="Send events such as a new key or a failing account to your own service, signed."
          art={<EventsArt on={rows.some((row) => row.enabled)} />}
        >
          <button
            type="button"
            className={HERO_PRIMARY}
            onClick={() => setEditing("new")}
            disabled={(list.data?.max ?? 0) > 0 && rows.length >= (list.data?.max ?? 0)}
          >
            <Plus size={18} aria-hidden />
            Add endpoint
          </button>
        </HeroTile>
        <Tile
          title="Deliveries"
          span="col-span-12 min-[1180px]:col-span-4"
          aside={
            <Button size="sm" variant="quiet" onClick={() => void status.refetch()} disabled={status.isFetching}>
              {status.isFetching ? "Refreshing…" : "Refresh"}
            </Button>
          }
        >
          <QueueHeadline status={status.data} error={status.isError} />
        </Tile>
        {list.isError ? (
          <div className="col-span-12">
            <ErrorNote title="Could not load webhook endpoints" error={list.error} onRetry={() => void list.refetch()} />
          </div>
        ) : rows.length > 0 ? (
          <Tile title="Endpoints" aside={list.data?.max ? `Up to ${list.data.max}` : undefined} flush>
            <DataTable
              columns={columns}
              rows={rows}
              rowKey={(row) => row.id}
              rowHeaderKey="url"
              scrollLabel="Webhook endpoints"
            />
          </Tile>
        ) : null}
        {status.isError ? (
          <div className="col-span-12">
            <ErrorNote title="Could not load deliveries" error={status.error} onRetry={() => void status.refetch()} />
          </div>
        ) : (
          <Tile title="Recent deliveries" flush>
            <QueueBreakdown status={status.data} />
            <DataTable
              columns={attemptColumns}
              rows={status.data?.recent}
              rowKey={(row) => String(row.id)}
              scrollLabel="Recent webhook attempts"
              maxBodyHeight="24rem"
              empty="No deliveries yet. Add an endpoint and events appear here as they happen."
            />
          </Tile>
        )}
      </TileGrid>
    </>
  );
}

const attemptColumns: Array<Column<WebhookAttempt>> = [
  {
    key: "when",
    title: "Queued",
    width: "10rem",
    render: (row) => <span className="whitespace-nowrap text-muted tnum">{when(row.created_at)}</span>,
  },
  {
    key: "type",
    title: "Event",
    render: (row) => <span className="font-mono text-small">{row.type}</span>,
  },
  {
    key: "status",
    title: "Status",
    width: "8rem",
    render: (row) => (
      <Badge
        tone={STATUS[row.status]?.tone ?? "neutral"}
        title={
          row.status === "unmatched"
            ? "No enabled endpoint listens for this event, so it was not sent"
            : undefined
        }
      >
        {STATUS[row.status]?.label ?? row.status}
      </Badge>
    ),
  },
  {
    key: "attempts",
    title: "Attempt",
    align: "right",
    width: "6rem",
    render: (row) => <span className="text-muted tnum">{row.attempts}</span>,
  },
  {
    key: "error",
    title: "Last error",
    render: (row) => (
      <span
        className={cx(
          "block max-w-[360px] truncate font-mono text-caption",
          row.status === "unmatched" ? "text-muted" : row.last_error ? "text-neg" : "text-faint",
        )}
        title={row.last_error ?? ""}
      >
        {row.status === "unmatched" ? "—" : row.last_error ?? "—"}
      </span>
    ),
  },
  {
    key: "next",
    title: "Next",
    width: "10rem",
    render: (row) =>
      row.status === "unmatched" ? (
        <span className="whitespace-nowrap text-caption text-faint">Not sent</span>
      ) : row.delivered_at ? (
        <span className="whitespace-nowrap text-caption text-pos">Done</span>
      ) : row.next_attempt_at ? (
        <span className="whitespace-nowrap text-caption text-muted tnum">
          {when(row.next_attempt_at)}
        </span>
      ) : (
        <span className="text-faint">—</span>
      ),
  },
];

const STATUS: Record<string, { label: string; tone: "pos" | "warn" | "neg" | "accent" | "neutral" }> = {
  delivered: { label: "Delivered", tone: "pos" },
  dead: { label: "Gave up", tone: "neg" },
  pending: { label: "Waiting", tone: "warn" },
  delivering: { label: "Sending", tone: "accent" },
  unmatched: { label: "No endpoint", tone: "neutral" },
};

function QueueHeadline({ status, error }: { status?: WebhookStatus; error: boolean }) {
  if (error || !status) return <p className="text-body text-muted">{error ? "Not available right now." : "Reading deliveries…"}</p>;
  return (
    <>
      <p className="text-kpi font-bold tnum">{status.outbox.delivered.toLocaleString()}</p>
      <p className="text-small text-muted">Delivered</p>
    </>
  );
}

function QueueBreakdown({ status }: { status?: WebhookStatus }) {
  if (!status) return null;
  const { pending, delivering, dead, unmatched } = status.outbox;
  const rest: Array<[string, number]> = [
    ["Waiting or sending", pending + delivering],
    ["Gave up", dead],
    ["No endpoint for the event", unmatched],
  ];
  return (
    <dl className="flex flex-wrap items-center gap-x-4 gap-y-1 border-b border-line px-4 py-2 text-small">
      {rest.map(([label, value]) => (
        <div key={label} className="flex items-center gap-1.5">
          <dt className="text-muted">{label}</dt>
          <dd className={cx("font-medium tnum", label === "Gave up" && value > 0 && "text-neg-ink")}>{value.toLocaleString()}</dd>
        </div>
      ))}
    </dl>
  );
}

function secretProblem(value: string, required: boolean): string | null {
  const trimmed = value.trim();
  if (trimmed === "") return required ? "Name the environment variable that holds the signing secret." : null;
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(trimmed)) {
    return "Use an environment variable name: letters, digits and underscores, not starting with a digit.";
  }
  return null;
}

function urlProblem(value: string): string | null {
  const trimmed = value.trim();
  if (trimmed === "") return "An https:// URL is required.";
  if (trimmed.startsWith("https://")) return null;
  if (trimmed.startsWith("http://")) {
    const host = trimmed.slice("http://".length).split(/[/?#]/)[0]?.split(":")[0] ?? "";
    if (["localhost", "127.0.0.1", "[::1]"].includes(host)) return null;
    return "Plain http:// is only accepted for a loopback receiver; use https://.";
  }
  return "The URL must start with https://.";
}

function WebhookModal({
  webhook,
  vocabulary,
  onClose,
}: {
  webhook: Webhook | null;
  vocabulary: string[];
  onClose: () => void;
}) {
  const create = useCreateWebhook();
  const update = useUpdateWebhook();

  const [url, setUrl] = useState(webhook?.url ?? "");
  const [secret, setSecret] = useState("");
  const [enabled, setEnabled] = useState(webhook?.enabled ?? true);
  const [star, setStar] = useState(webhook?.event_types.includes("*") ?? false);
  const [selected, setSelected] = useState<string[]>(
    (webhook?.event_types ?? []).filter((type) => type !== "*"),
  );
  const [problem, setProblem] = useState<string | null>(null);

  const busy = create.isPending || update.isPending;
  const named = vocabulary.filter((type) => type !== "*");
  const urlIssue = url.trim() === "" ? null : urlProblem(url);
  const secretIssue = secretProblem(secret, webhook === null);
  const events = star ? ["*"] : selected;
  const openedEvents = (webhook?.event_types ?? []).filter((type) => type !== "*");
  const dirty =
    url !== (webhook?.url ?? "") ||
    secret !== "" ||
    enabled !== (webhook?.enabled ?? true) ||
    star !== (webhook?.event_types.includes("*") ?? false) ||
    selected.length !== openedEvents.length ||
    selected.some((type) => !openedEvents.includes(type));

  const submit = () => {
    const problem =
      urlProblem(url) ??
      secretProblem(secret, webhook === null) ??
      (star || selected.length > 0 ? null : "Choose at least one event type, or all events.");
    if (problem) {
      setProblem(problem);
      return;
    }
    setProblem(null);
    if (webhook === null) {
      create.mutate(
        { url: url.trim(), event_types: events, secret_env: secret.trim() },
        { onSuccess: onClose },
      );
    } else {
      update.mutate(
        {
          id: webhook.id,
          patch: {
            url: url.trim(),
            event_types: events,
            enabled,
            ...(secret.trim() ? { secret_env: secret.trim() } : {}),
          },
        },
        { onSuccess: onClose },
      );
    }
  };

  return (
    <Modal
      title={webhook ? "Edit webhook" : "Add webhook endpoint"}
      width="lg"
      open
      onClose={onClose}
      dirty={dirty}
      description="Deliveries are POSTed with an HMAC signature derived from the named environment variable. The dashboard never stores or displays that value."
      footer={({ requestClose }) => (
        <>
          <Button onClick={requestClose} disabled={busy}>
            Cancel
          </Button>
          <Button variant="primary" onClick={submit} disabled={busy}>
            {busy ? "Saving…" : webhook ? "Save" : "Add endpoint"}
          </Button>
        </>
      )}
    >
      <div className="flex flex-col gap-4">
        <Field label="URL" hint="https:// is required; http:// only for a loopback receiver">
          <Input
            value={url}
            onChange={setUrl}
            placeholder="https://hooks.example.com/rrouter"
            ariaLabel="webhook url"
            disabled={busy}
          />
        </Field>
        {urlIssue ? (
          <span role="alert" className="text-caption text-neg">
            {urlIssue}
          </span>
        ) : null}

        <Field
          label="Signing secret variable"
          hint={
            webhook?.secret_env
              ? `The name of the environment variable, now ${webhook.secret_env}. Leave blank to keep it.`
              : "The name of the environment variable that holds the signing secret"
          }
        >
          <Input
            value={secret}
            onChange={setSecret}
            placeholder={webhook?.secret_env ?? "RR_WEBHOOK_SECRET"}
            ariaLabel="webhook secret environment variable"
            disabled={busy}
          />
        </Field>
        {secret !== "" && secretIssue ? (
          <span role="alert" className="text-caption text-neg">
            {secretIssue}
          </span>
        ) : null}

        <section className="flex min-w-0 flex-col gap-2">
          <div className="flex items-baseline justify-between gap-3">
            <span className="text-caption font-medium text-faint">
              Events
            </span>
            <span className="text-caption text-faint tnum">
              {star ? "All events" : `${selected.length} selected`}
            </span>
          </div>
          <div className="flex items-start gap-2 text-body text-fg">
            <Checkbox
              checked={star}
              disabled={busy}
              ariaLabel="subscribe to all events"
              onChange={(next) => {
                setStar(next);
                if (next) setSelected([]);
              }}
              className="mt-0.5"
            />
            <span>
              All events
              <span className="mt-0.5 block text-caption text-faint">
                Includes events added in later releases
              </span>
            </span>
          </div>
          <div className="grid gap-x-4 gap-y-1.5 sm:grid-cols-2">
            {named.map((type) => (
              <label
                key={type}
                className={cx(
                  "flex items-center gap-2 rounded px-1 py-0.5 text-small",
                  star || busy ? "cursor-not-allowed opacity-60" : "cursor-pointer hover:bg-surface-3",
                )}
              >
                <Checkbox
                  checked={selected.includes(type)}
                  disabled={star || busy}
                  ariaLabel={`subscribe to ${type}`}
                  onChange={() =>
                    setSelected((current) =>
                      current.includes(type)
                        ? current.filter((entry) => entry !== type)
                        : [...current, type],
                    )
                  }
                />
                <span className="font-mono">{type}</span>
              </label>
            ))}
          </div>
          {vocabulary.length === 0 ? (
            <p className="text-caption text-faint">
              The event vocabulary could not be loaded; reload this page before saving.
            </p>
          ) : null}
        </section>

        {webhook ? (
          <div className="flex items-start gap-2 text-body text-fg">
            <Checkbox
              checked={enabled}
              disabled={busy}
              ariaLabel="endpoint enabled"
              onChange={setEnabled}
              className="mt-0.5"
            />
            <span>
              Enabled
              <span className="mt-0.5 block text-caption text-faint">
                Turn it off to keep the endpoint without sending to it
              </span>
            </span>
          </div>
        ) : null}

        {problem ? (
          <span role="alert" className="text-caption text-neg">
            {problem}
          </span>
        ) : null}
        {create.isError ? <ErrorNote error={create.error} /> : null}
        {update.isError ? <ErrorNote error={update.error} /> : null}
      </div>
    </Modal>
  );
}
