import { QueryContent } from "../components/query-content";
import { useCallback, useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  KeyIcon,
  MagnifyingGlassIcon,
  PlusIcon,
  TrashIcon,
  ArrowUpRightIcon,
} from "@phosphor-icons/react";
import { Button, ConfirmDialog } from "../components/ui";
import { useCopy } from "../components/atoms/useCopy";
import { CreateKeyModal } from "../components/create-key-modal";
import { qk, useKeys, useSystem, useTeams } from "../lib/queries";
import { useUrlFilterState } from "../lib/url-state";
import { api, type KeyResult } from "../lib/api";
import { when } from "../lib/format";
import { KeySettingsDrawer, PlaygroundKeyModal } from "./keys/key-settings-drawer";
import { SpendCell, LimitsCell, createdDay, modelScopeLabel, rowSummary, statusOf } from "./keys/spend-cell";

function CopyPill({ label, value }: { label: string; value: string }) {
  const [copied, copy] = useCopy();
  const done = copied === value;
  return (
    <div className="flex min-w-0 items-center justify-between gap-2 rounded-xl border border-bgw-border bg-bgw-elevated p-3">
      <div className="min-w-0">
        <div className="text-caption font-medium text-bgw-muted">{label}</div>
        <div className="mt-0.5 truncate font-mono text-caption text-bgw-ink" title={value}>
          {value}
        </div>
      </div>
      <button
        type="button"
        onClick={() => copy(value)}
        aria-label={done ? `Copied ${label}` : `Copy ${label}`}
        title={done ? "Copied" : `Copy ${label}`}
        className="shrink-0 rounded-lg p-1.5 text-bgw-muted transition-colors hover:bg-bgw-subtle hover:text-bgw-ink"
      >
        {done ? (
          <span className="text-caption font-semibold text-bgw-sage">Copied</span>
        ) : (
          <svg width="14" height="14" viewBox="0 0 256 256" aria-hidden="true" fill="currentColor">
            <path d="M216,32H88a8,8,0,0,0-8,8V80H40a8,8,0,0,0-8,8V216a8,8,0,0,0,8,8H168a8,8,0,0,0,8-8V176h40a8,8,0,0,0,8-8V40A8,8,0,0,0,216,32ZM160,208H48V96H160Zm48-48H176V88a8,8,0,0,0-8-8H96V48H208Z" />
          </svg>
        )}
      </button>
      <span role="status" aria-live="polite" className="sr-only">
        {done ? "Copied to clipboard" : ""}
      </span>
    </div>
  );
}

function StatusPill({ row }: { row: KeyResult }) {
  const { label } = statusOf(row);
  if (label === "active") {
    return (
      <span className="inline-flex shrink-0 items-center gap-1.5 rounded-full bg-bgw-sage-soft px-2 py-0.5 font-mono text-caption text-bgw-sage">
        <span className="h-1.5 w-1.5 rounded-full bg-bgw-sage" />
        active
      </span>
    );
  }
  if (label === "expired") {
    return (
      <span className="inline-flex shrink-0 items-center gap-1.5 rounded-full bg-bgw-amber-soft px-2 py-0.5 font-mono text-caption text-bgw-amber">
        <span className="h-1.5 w-1.5 rounded-full bg-bgw-amber" />
        expired
      </span>
    );
  }
  return (
    <span className="inline-flex shrink-0 items-center gap-1.5 rounded-full bg-bgw-subtle px-2 py-0.5 font-mono text-caption text-bgw-muted">
      <span className="h-1.5 w-1.5 rounded-full bg-bgw-strong" />
      disabled
    </span>
  );
}

function Chip({ children, title }: { children: string; title?: string }) {
  return (
    <span
      title={title}
      className="inline-flex min-w-0 max-w-full truncate rounded-md border border-bgw-border bg-bgw-elevated px-1.5 py-0.5 text-caption font-mono text-bgw-muted"
    >
      {children}
    </span>
  );
}

const FILTERS = [
  { id: "all", label: "All" },
  { id: "active", label: "Active" },
  { id: "disabled", label: "Disabled" },
] as const;

export default function Keys() {
  const keys = useKeys();
  const system = useSystem();
  const teams = useTeams();
  const teamName = useCallback(
    (id: string | null | undefined) =>
      id === null || id === undefined
        ? null
        : (teams.data?.find((team) => team.id === id)?.name ?? id.slice(0, 8)),
    [teams.data],
  );
  const client = useQueryClient();
  const [editing, setEditing] = useState<KeyResult | null>(null);
  const [creating, setCreating] = useState(false);
  const [deleting, setDeleting] = useState<KeyResult | null>(null);
  const [revealing, setRevealing] = useState(false);
  const { searchDraft: query, setSearchDraft: setQuery, appliedSearch, resetFilters } =
    useUrlFilterState({
      defaults: { q: "" },
      searchKey: "q",
    });
  const [statusFilter, setStatusFilter] = useState<"all" | "active" | "disabled">("all");

  const origin = window.location.origin;
  const allRows = useMemo(() => keys.data ?? [], [keys.data]);
  const visibleRows = useMemo(() => {
    const needle = appliedSearch.trim().toLowerCase();
    return allRows.filter((row) => {
      const status = statusOf(row).label;
      if (statusFilter === "active" && status !== "active") return false;
      if (statusFilter === "disabled" && status !== "disabled") return false;
      if (!needle) return true;
      const haystack = [
        row.name ?? "",
        row.id,
        row.kind,
        row.scope,
        teamName(row.team_id) ?? "",
        modelScopeLabel(row),
      ]
        .join(" ")
        .toLowerCase();
      return haystack.includes(needle);
    });
  }, [allRows, appliedSearch, statusFilter, teamName]);

  const configured = allRows.filter((row) => row.kind !== "playground").length;
  const activeCount = allRows.filter((row) => statusOf(row).label === "active").length;
  const filtering = query.trim().length > 0 || statusFilter !== "all";
  const clearFilters = () => {
    resetFilters(["q"], true);
    setStatusFilter("all");
  };

  const closeEdit = useCallback(() => setEditing(null), []);

  const remove = useMutation({
    mutationFn: (id: string) => api.del<{ deleted: boolean }>(`/api/keys/${id}`),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: qk.keys });
      void client.invalidateQueries({ queryKey: qk.system });
    },
  });

  const emptyState = (
    <div className="flex flex-col items-center gap-2 px-5 py-10 text-center">
      <span className="text-caption text-bgw-muted">
        {query.trim()
          ? `No keys match “${query.trim()}”.`
          : statusFilter === "active"
            ? "No active keys."
            : statusFilter === "disabled"
              ? "No disabled keys."
              : "No keys yet. Create one above to require authentication on /v1."}
      </span>
      {filtering ? (
        <Button variant="quiet" onClick={clearFilters}>
          Clear filters
        </Button>
      ) : null}
    </div>
  );

  return (
    <>
      <ConfirmDialog
        open={deleting !== null}
        title="Delete key"
        message={
          <>
            Delete <span className="font-mono">{deleting?.name ?? deleting?.id}</span>? It stops
            authenticating immediately, and the key&apos;s id, spend and quota history are removed
            with it. This cannot be undone.
          </>
        }
        confirmLabel="Delete key"
        busy={remove.isPending}
        error={remove.error}
        onConfirm={() => {
          if (deleting) {
            remove.mutate(deleting.id, { onSuccess: () => setDeleting(null) });
          }
        }}
        onClose={() => {
          if (!remove.isPending) {
            remove.reset();
            setDeleting(null);
          }
        }}
      />

      <div className="flex flex-col gap-6">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h1 className="text-2xl font-bold tracking-tight text-bgw-ink">API keys</h1>
            <p className="mt-0.5 text-caption text-bgw-muted">
              Clients authenticate against <code className="font-mono">/v1</code>. Keys are stored
              as SHA-256 hashes; the plaintext is shown once.
            </p>
          </div>
          <Button variant="primary" onClick={() => setCreating(true)}>
            <PlusIcon size={14} weight="bold" aria-hidden />
            Create key
          </Button>
        </div>

        <section className="rounded-2xl border border-bgw-border bg-bgw-surface p-5">
          <div className="flex flex-wrap items-start justify-between gap-2">
            <div>
              <h2 className="text-body font-bold text-bgw-ink">Connection details</h2>
              <p className="mt-0.5 text-caption text-bgw-muted">
                OpenAI-compatible clients use <code className="font-mono">/v1</code>; Anthropic
                clients append <code className="font-mono">/v1/messages</code>.
              </p>
            </div>
            <Link
              to="/quickstart"
              className="inline-flex shrink-0 items-center gap-1 text-caption font-semibold text-bgw-primary hover:underline"
            >
              Quick start
              <ArrowUpRightIcon size={12} aria-hidden />
            </Link>
          </div>
          <div className="mt-4 grid grid-cols-1 gap-3 md:grid-cols-3">
            <CopyPill label="OpenAI base URL" value={`${origin}/v1`} />
            <CopyPill label="Anthropic base URL" value={origin} />
            <CopyPill label="Authorization header" value="Authorization: Bearer sk-rr-…" />
          </div>
        </section>

        <QueryContent query={keys} label="API keys">
          <section className="rounded-2xl border border-bgw-border bg-bgw-surface">
            <div className="flex flex-wrap items-start justify-between gap-3 border-b border-bgw-border px-5 py-3.5">
              <div>
                <div className="flex items-center gap-2">
                  <h2 className="text-body font-bold text-bgw-ink">Keys</h2>
                  <span className="rounded-md bg-bgw-subtle px-1.5 py-0.5 font-mono text-caption tabular-nums text-bgw-muted">
                    {filtering ? `${visibleRows.length}/${allRows.length}` : allRows.length}
                  </span>
                </div>
                <div className="mt-0.5 text-caption text-bgw-muted">
                  {activeCount} active · {configured} operator {configured === 1 ? "key" : "keys"}
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-2">
                <div className="relative">
                  <MagnifyingGlassIcon
                    size={13}
                    aria-hidden
                    className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-bgw-muted"
                  />
                  <input
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder="Search keys…"
                    aria-label="Search keys"
                    className="h-7 w-44 rounded-lg border border-bgw-border bg-bgw-elevated pl-7 pr-2.5 text-caption text-bgw-ink placeholder:text-bgw-muted focus:border-bgw-primary focus:outline-none"
                  />
                </div>
                <div className="inline-flex items-center gap-0.5 rounded-lg border border-bgw-border bg-bgw-subtle p-1 text-caption font-medium">
                  {FILTERS.map((filter) => {
                    const on = statusFilter === filter.id;
                    return (
                      <button
                        key={filter.id}
                        type="button"
                        aria-pressed={on}
                        onClick={() => setStatusFilter(filter.id)}
                        className={
                          on
                            ? "rounded bg-bgw-surface px-2.5 py-0.5 font-semibold text-bgw-ink"
                            : "rounded px-2.5 py-0.5 text-bgw-muted hover:text-bgw-ink"
                        }
                      >
                        {filter.label}
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>

            {visibleRows.length === 0 ? (
              emptyState
            ) : (
              <div className="divide-y divide-bgw-border">
                {visibleRows.map((row) => {
                  const label = row.name ?? row.id.slice(0, 8);
                  const team = teamName(row.team_id);
                  return (
                    <div
                      key={row.id}
                      title={rowSummary(row, team)}
                      onClick={() => setEditing(row)}
                      className="flex cursor-pointer flex-wrap items-center gap-x-5 gap-y-2.5 px-5 py-3.5 transition-colors hover:bg-bgw-elevated"
                    >
                      <div className="min-w-0 flex-1 basis-[13rem]">
                        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                          <button
                            type="button"
                            onClick={(event) => {
                              event.stopPropagation();
                              setEditing(row);
                            }}
                            aria-label={`Open settings for ${label}`}
                            className="min-w-0 truncate rounded-sm text-left text-body font-bold text-bgw-ink underline-offset-2 hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                          >
                            {row.name ?? (
                              <span className="font-normal text-bgw-muted">unnamed</span>
                            )}
                          </button>
                          {team ? <Chip title={`team ${team}`}>{team}</Chip> : null}
                          {row.kind === "playground" ? (
                            <Chip title="issued by the gateway; /v1 accepts it only from the playground">
                              playground
                            </Chip>
                          ) : null}
                          {row.scope === "admin" ? (
                            <Chip title="manages the gateway; cannot call /v1 or spend tokens">
                              admin
                            </Chip>
                          ) : null}
                        </div>
                        <div className="mt-0.5 flex min-w-0 flex-wrap items-center gap-x-1.5 font-mono text-caption text-bgw-muted">
                          <span title={`key id ${row.id}`}>{row.id.slice(0, 8)}••••</span>
                          <span aria-hidden>·</span>
                          <span className="tnum" title={`created ${when(row.created_at)}`}>
                            {createdDay(row.created_at)}
                          </span>
                          <span aria-hidden>·</span>
                          <span className="min-w-0 truncate">{modelScopeLabel(row)}</span>
                        </div>
                      </div>

                      <StatusPill row={row} />

                      <div className="hidden min-w-0 max-w-[15rem] md:block">
                        <LimitsCell row={row} />
                      </div>

                      <div className="shrink-0">
                        <SpendCell row={row} />
                      </div>

                      <div className="hidden w-[92px] shrink-0 text-right font-mono text-caption tabular-nums text-bgw-muted sm:block">
                        {row.last_used_at ? when(row.last_used_at) : "never"}
                      </div>

                      <span className="flex shrink-0 items-center gap-0.5">
                        {row.kind === "playground" ? (
                          <button
                            type="button"
                            title="Show the playground key"
                            aria-label="Show the playground key"
                            onClick={(event) => {
                              event.stopPropagation();
                              setRevealing(true);
                            }}
                            className="rounded p-1 text-bgw-muted hover:bg-bgw-subtle hover:text-bgw-ink"
                          >
                            <KeyIcon size={15} aria-hidden />
                          </button>
                        ) : null}
                        <button
                          type="button"
                          title={`Delete key ${label}`}
                          aria-label={`Delete key ${label}`}
                          onClick={(event) => {
                            event.stopPropagation();
                            setDeleting(row);
                          }}
                          className="rounded p-1 text-bgw-muted hover:bg-[var(--color-neg-tint)] hover:text-neg"
                        >
                          <TrashIcon size={15} aria-hidden />
                        </button>
                      </span>
                    </div>
                  );
                })}
              </div>
            )}

            <div className="flex flex-wrap items-center gap-2 border-t border-bgw-border px-5 py-3 text-caption text-bgw-muted">
              <span className="ml-auto flex flex-wrap items-center gap-1.5">
                {system.isPending ? (
                  <span role="status">checking enforcement…</span>
                ) : system.isError ? (
                  <>
                    enforcement unknown ·{" "}
                    <code className="font-mono">RROUTER_REQUIRE_API_KEY</code> was not reported
                    <Button variant="quiet" size="sm" onClick={() => void system.refetch()}>
                      Retry
                    </Button>
                  </>
                ) : system.data?.require_api_key ? (
                  <>
                    clients must present a key ·{" "}
                    <code className="font-mono">RROUTER_REQUIRE_API_KEY=true</code>
                  </>
                ) : (
                  <>
                    enforcement is off ·{" "}
                    <code className="font-mono">RROUTER_REQUIRE_API_KEY=false</code>
                  </>
                )}
              </span>
            </div>
          </section>
        </QueryContent>
      </div>

      {creating ? (
        <CreateKeyModal
          onClose={() => setCreating(false)}
          onCreated={() => {
            setCreating(false);
            void client.invalidateQueries({ queryKey: qk.keys });
            void client.invalidateQueries({ queryKey: qk.system });
          }}
        />
      ) : null}

      {editing ? (
        <KeySettingsDrawer key={editing.id} row={editing} onClose={closeEdit} />
      ) : null}

      {revealing ? <PlaygroundKeyModal onClose={() => setRevealing(false)} /> : null}
    </>
  );
}
