import { QueryContent } from "../components/query-content";
import { useEffect, useMemo, useState } from "react";
import { useInfiniteQuery } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Card,
  CardHeader,
  CopyButton,
  EmptyState,
  ErrorNote,
  Modal,
  PageHeader,
  SectionLabel,
  Segmented,
  Select,
} from "../components/ui";
import { DataTable, type Column } from "../components/table";
import { AUDIT_PAGE_SIZE, listAudit, type AuditEvent } from "../lib/auth";
import { qk } from "../lib/queries";
import { when } from "../lib/format";

const CATEGORIES = [
  { id: "all", label: "All" },
  { id: "auth", label: "Auth" },
  { id: "keys", label: "Keys" },
  { id: "providers", label: "Providers" },
  { id: "routing", label: "Routing" },
] as const;

type Category = (typeof CATEGORIES)[number]["id"];

const MAX_SEARCH_PAGES = 20;

type WalkStop = "capped" | "full" | "end" | "manual" | null;

const KINDS = [
  "sign_in",
  "sign_in_failed",
  "sign_out",
  "setup",
  "invitation_created",
  "invitation_accepted",
  "key_created",
  "key_updated",
  "key_deleted",
  "team_created",
  "team_updated",
  "team_deleted",
  "team_member_added",
  "team_member_removed",
  "connection_created",
  "connection_updated",
  "connection_deleted",
  "provider_code_changed",
  "provider_created",
  "provider_deleted",
  "preset_created",
  "preset_updated",
  "preset_deleted",
  "preset_activated",
  "preset_layout_saved",
  "group_access_saved",
  "preset_default_set",
  "settings_updated",
  "password_reset",
  "password_changed",
  "password_change_failed",
  "profile_updated",
  "session_revoked",
  "sessions_revoked",
  "user_updated",
  "user_removed",
];

function categoryOf(kind: string): Exclude<Category, "all"> {
  if (kind.startsWith("key_")) return "keys";
  if (kind.startsWith("connection_") || kind.startsWith("provider_")) return "providers";
  if (
    kind.startsWith("preset_") ||
    kind.startsWith("group_") ||
    kind.startsWith("alias_") ||
    kind.startsWith("combo_") ||
    kind.startsWith("model_")
  ) {
    return "routing";
  }
  return "auth";
}

function fullWhen(ts: number): string {
  return new Date(ts * 1000).toLocaleString(undefined, {
    dateStyle: "full",
    timeStyle: "long",
  });
}

function AuditDetail({ event, onClose }: { event: AuditEvent; onClose: () => void }) {
  const detail = event.detail ?? "";
  return (
    <Modal
      title="Audit event"
      open
      onClose={onClose}
      width="md"
      description="One row of this gateway's security trail, shown in full."
      footer={
        <Button variant="primary" onClick={onClose}>
          Done
        </Button>
      }
    >
      <div className="flex flex-col gap-6">
        <dl className="grid grid-cols-[6.5rem_minmax(0,1fr)] gap-x-4 gap-y-3 text-small">
          <dt className="text-faint">when</dt>
          <dd className="text-fg tnum">{fullWhen(event.ts)}</dd>
          <dt className="text-faint">event</dt>
          <dd className="flex flex-wrap items-center gap-2">
            <Badge
              tone={
                event.kind.includes("failed")
                  ? "neg"
                  : event.kind === "sign_in"
                    ? "pos"
                    : "neutral"
              }
            >
              {event.kind.replaceAll("_", " ")}
            </Badge>
            <span className="font-mono text-caption text-muted">{event.kind}</span>
          </dd>
          <dt className="text-faint">actor</dt>
          <dd className="break-words text-fg">{event.actor ?? "—"}</dd>
          <dt className="text-faint">source</dt>
          <dd className="break-all font-mono text-fg tnum">{event.ip ?? "—"}</dd>
        </dl>

        <div className="flex flex-col gap-2">
          <div className="flex items-center justify-between gap-3">
            <SectionLabel>detail</SectionLabel>
            <CopyButton value={detail} label="Copy detail" />
          </div>
          <pre className="max-h-[50vh] overflow-auto whitespace-pre-wrap break-words rounded-[var(--radius-input)] border border-line bg-[var(--color-surface-2)] px-3 py-2.5 text-small text-fg">
            {detail || "—"}
          </pre>
        </div>
      </div>
    </Modal>
  );
}

export default function Audit() {
  const [category, setCategory] = useState<Category>("all");
  const [kind, setKind] = useState("");
  const [selected, setSelected] = useState<AuditEvent | null>(null);
  const [walkStop, setWalkStop] = useState<WalkStop>(null);

  const audit = useInfiniteQuery({
    queryKey: qk.auditPages(kind),
    queryFn: ({ pageParam }) => listAudit(kind || undefined, pageParam ?? undefined),
    initialPageParam: null as number | null,
    getNextPageParam: (last) =>
      last.length < AUDIT_PAGE_SIZE ? undefined : (last[last.length - 1]?.id ?? undefined),
  });

  const loaded = useMemo(() => audit.data?.pages.flat() ?? [], [audit.data]);
  const pageCount = audit.data?.pages.length ?? 0;
  const capped = walkStop === "capped" && pageCount === MAX_SEARCH_PAGES;
  const { fetchNextPage, hasNextPage, isFetching, isFetchingNextPage } = audit;
  const failedPage = audit.isError || audit.isFetchNextPageError;
  const showFirstPageError = failedPage && loaded.length === 0;

  const filteredKinds = useMemo(
    () => (category === "all" ? KINDS : KINDS.filter((k) => categoryOf(k) === category)),
    [category],
  );
  const rows = useMemo(
    () =>
      category === "all"
        ? loaded
        : loaded.filter((event) => categoryOf(event.kind) === category),
    [loaded, category],
  );

  useEffect(() => {
    setWalkStop(null);
  }, [category, kind]);

  useEffect(() => {
    if (category === "all") return;
    if (walkStop !== null) return;
    if (isFetching) return;
    if (failedPage) return;
    if (rows.length >= AUDIT_PAGE_SIZE) {
      setWalkStop("full");
      return;
    }
    if (!hasNextPage) {
      setWalkStop("end");
      return;
    }
    if (pageCount >= MAX_SEARCH_PAGES) {
      setWalkStop("capped");
      return;
    }
    void fetchNextPage();
  }, [
    category,
    walkStop,
    rows.length,
    pageCount,
    hasNextPage,
    isFetching,
    failedPage,
    fetchNextPage,
  ]);

  const onCategoryChange = (next: Category) => {
    setCategory(next);
    if (next !== "all" && kind !== "" && categoryOf(kind) !== next) {
      setKind("");
    }
  };

  const dirty = category !== "all" || kind !== "";
  const categoryLabel = CATEGORIES.find((entry) => entry.id === category)?.label ?? "";
  const searching = category !== "all" && isFetchingNextPage;
  const walking = category !== "all" && walkStop === null;
  const searchSettled = category !== "all" && !walking && !isFetchingNextPage;

  const queryView = {
    status: showFirstPageError
      ? ("error" as const)
      : loaded.length > 0
        ? ("success" as const)
        : audit.status,
    error: audit.error,
    refetch: () => audit.refetch(),
  };

  const columns: Array<Column<AuditEvent>> = [
    {
      key: "ts",
      title: "when",
      width: "12rem",
      cellTitle: (event) => fullWhen(event.ts),
      render: (event) => <span className="font-mono text-small text-muted tnum">{when(event.ts)}</span>,
    },
    {
      key: "kind",
      title: "event",
      cellTitle: (event) => event.kind.replaceAll("_", " "),
      render: (event) => (
        <Badge tone={event.kind.includes("failed") ? "neg" : event.kind === "sign_in" ? "pos" : "neutral"}>
          {event.kind.replaceAll("_", " ")}
        </Badge>
      ),
    },
    {
      key: "actor",
      title: "actor",
      cellTitle: (event) => event.actor,
      render: (event) => event.actor ?? "—",
    },
    {
      key: "ip",
      title: "source",
      width: "10rem",
      cellTitle: (event) => event.ip,
      render: (event) => <span className="font-mono text-caption text-muted tnum">{event.ip ?? "—"}</span>,
    },
    {
      key: "detail",
      title: "detail",
      cellTitle: (event) => event.detail,
      render: (event) => <span className="text-muted">{event.detail ?? "—"}</span>,
    },
  ];

  const clearFilters = () => {
    setCategory("all");
    setKind("");
  };

  const loadOlder = () => {
    setWalkStop((current) => current ?? "manual");
    void fetchNextPage();
  };

  return (
    <>
      <PageHeader
        title="Audit"
        subtitle="Security events for this gateway: sign-ins, invitations, role changes, API key changes, provider updates, routing presets, and session revocations."
        actions={
          <Button variant="quiet" onClick={() => void audit.refetch()} disabled={audit.isFetching}>
            {audit.isFetching ? "Refreshing…" : "Refresh"}
          </Button>
        }
      />

      <QueryContent query={queryView} label="audit events">
        <Card>
          <span role="status" aria-live="polite" className="sr-only">
            {searchSettled
              ? `Searched the newest ${loaded.length.toLocaleString()} events: ${rows.length.toLocaleString()} matching${capped ? "; the search limit stopped it there" : ""}.`
              : ""}
          </span>
          <CardHeader
            title="Events"
            action={
              <div className="flex flex-wrap items-center gap-2">
                <Segmented
                  options={CATEGORIES}
                  value={category}
                  onChange={onCategoryChange}
                  ariaLabel="event category"
                />
                <div className="w-[200px]">
                  <Select
                    value={kind}
                    onChange={setKind}
                    ariaLabel="event kind"
                  >
                    <option value="">All events</option>
                    {filteredKinds.map((name) => (
                      <option key={name} value={name}>
                        {name.replaceAll("_", " ")}
                      </option>
                    ))}
                  </Select>
                </div>
                {dirty ? (
                  <Button variant="quiet" onClick={clearFilters}>
                    Clear filters
                  </Button>
                ) : null}
              </div>
            }
          />
          {failedPage && loaded.length > 0 ? (
            <div className="px-4 pb-4">
              <ErrorNote
                title="Could not load older events"
                error={audit.error}
                onRetry={() =>
                  void (audit.isFetchNextPageError ? fetchNextPage() : audit.refetch())
                }
              />
            </div>
          ) : null}
          {rows.length === 0 ? (
            <EmptyState>
              {loaded.length === 0 ? (
                kind !== "" ? (
                  <>
                    <div>
                      No {kind.replaceAll("_", " ")} events recorded on this gateway.
                    </div>
                    <div className="mt-3">
                      <Button variant="quiet" onClick={clearFilters}>
                        Clear filters
                      </Button>
                    </div>
                  </>
                ) : dirty ? (
                  <>
                    <div>No audit events match the active filters.</div>
                    <div className="mt-3">
                      <Button variant="quiet" onClick={clearFilters}>
                        Clear filters
                      </Button>
                    </div>
                  </>
                ) : (
                  "No audit events yet. Signing in or inviting someone writes the first one."
                )
              ) : category !== "all" ? (
                <>
                  <div>
                    No events in {categoryLabel} among the newest{" "}
                    <span className="tnum">{loaded.length.toLocaleString()}</span>{" "}
                    {loaded.length === 1 ? "event" : "events"}.
                  </div>
                  <div className="mt-1 text-muted">
                    {audit.hasNextPage
                      ? capped
                        ? `Older events were not searched: the automatic search stops after ${(
                            MAX_SEARCH_PAGES * AUDIT_PAGE_SIZE
                          ).toLocaleString()} events.`
                        : "Older events were not searched yet."
                      : "That is the whole log."}
                  </div>
                  <div className="mt-3 flex flex-wrap items-center gap-2">
                    {audit.hasNextPage ? (
                      <Button
                        variant="primary"
                        loading={audit.isFetchingNextPage}
                        pendingLabel="Loading older events…"
                        onClick={loadOlder}
                      >
                        Load older events
                      </Button>
                    ) : null}
                    <Button variant="quiet" onClick={clearFilters}>
                      Clear filters
                    </Button>
                  </div>
                </>
              ) : (
                <>
                  <div>No audit events match the active filters.</div>
                  <div className="mt-3">
                    <Button variant="quiet" onClick={clearFilters}>
                      Clear filters
                    </Button>
                  </div>
                </>
              )}
            </EmptyState>
          ) : (
            <>
              <DataTable
                columns={columns}
                rows={rows}
                rowKey={(event) => String(event.id)}
                selectedKey={selected?.id}
                onRowClick={setSelected}
                caption={category === "all" ? "events loaded" : "matching events"}
              />
              <div className="flex flex-wrap items-center justify-between gap-3 border-t border-line px-4 py-3">
                <p className="text-caption text-muted tnum">
                  {category === "all"
                    ? `${loaded.length.toLocaleString()} events loaded`
                    : `Searched the newest ${loaded.length.toLocaleString()} events`}
                  {audit.hasNextPage ? " · older events are not loaded" : " · that is the whole log"}
                  {capped && audit.hasNextPage
                    ? ` · search stopped at ${(MAX_SEARCH_PAGES * AUDIT_PAGE_SIZE).toLocaleString()} events`
                    : null}
                  {searching ? " · searching older events…" : null}
                </p>
                {audit.hasNextPage ? (
                  <Button
                    variant="quiet"
                    loading={audit.isFetchingNextPage}
                    pendingLabel="Loading older events…"
                    onClick={loadOlder}
                  >
                    Load older events
                  </Button>
                ) : null}
              </div>
            </>
          )}
        </Card>
      </QueryContent>

      {selected ? (
        <AuditDetail event={selected} onClose={() => setSelected(null)} />
      ) : null}
    </>
  );
}
