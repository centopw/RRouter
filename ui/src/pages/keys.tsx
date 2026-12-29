import { QueryContent } from "../components/query-content";
import { useCallback, useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { CaretDownIcon, CheckIcon, CopyIcon, KeyIcon, TrashIcon } from "@phosphor-icons/react";
import { SplitBar } from "../components/charts";
import { GatewayLines } from "../components/gateway-lines";
import { HERO_PRIMARY, HERO_SECONDARY, HeroTile, StatTile, Tile, TileGrid } from "../components/molecules/Tile";
import { Button, ConfirmDialog, IconButton, PageHeader, SearchField, Segmented, cx } from "../components/ui";
import { useCopy } from "../components/atoms/useCopy";
import { CreateKeyModal } from "../components/create-key-modal";
import { qk, useKeys, useSystem, useTeams } from "../lib/queries";
import { useUrlFilterState } from "../lib/url-state";
import { api, type KeyResult } from "../lib/api";
import { ago, when } from "../lib/format";
import { swapView } from "../lib/view-transition";
import { KeySettingsDrawer, PlaygroundKeyModal } from "./keys/key-settings-drawer";
import { KeyCell, LimitsCell, SpendCell, modelScopeLabel, statusOf } from "./keys/spend-cell";

const FILTERS = [
  { id: "all", label: "All" },
  { id: "active", label: "Active" },
  { id: "disabled", label: "Off" },
] as const;

type StatusFilter = (typeof FILTERS)[number]["id"];

const WEEK_S = 7 * 86_400;
const PAGE = 15;
const COLUMNS = "lg:grid-cols-[minmax(0,2fr)_100px_minmax(0,1.3fr)_150px_84px]";
const AVATARS = ["bg-tile-violet", "bg-tile-cyan", "bg-tile-amber", "bg-tile-mint", "bg-tile-blue", "bg-tile-coral"];

function avatarTone(name: string): string {
  return AVATARS[[...name].reduce((sum, char) => sum + char.charCodeAt(0), 0) % AVATARS.length]!;
}

function KeyRow({ row, team, onOpen, onReveal, onDelete }: {
  row: KeyResult;
  team: string | null;
  onOpen: () => void;
  onReveal: () => void;
  onDelete: () => void;
}) {
  const label = row.name ?? row.id.slice(0, 8);
  const status = statusOf(row).label;
  return (
    <li
      onClick={onOpen}
      className={cx(
        "-mx-2 grid cursor-pointer grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 gap-y-1 rounded-xl px-2 py-2.5 transition-colors hover:bg-row-hover",
        COLUMNS,
      )}
    >
      <div className="flex min-w-0 items-center gap-3">
        <span aria-hidden className={cx("grid size-[38px] shrink-0 place-items-center rounded-xl text-body font-bold text-tile-ink", avatarTone(label))}>
          {label.slice(0, 1).toUpperCase()}
        </span>
        <KeyCell row={row} team={team} status={status === "active" ? null : status} />
      </div>
      <span className="hidden text-small text-muted lg:block" title={row.last_used_at ? when(row.last_used_at) : undefined}>
        {row.last_used_at ? ago(row.last_used_at) : "Never"}
      </span>
      <div className="hidden min-w-0 lg:block"><LimitsCell row={row} /></div>
      <SpendCell row={row} />
      <span className="hidden items-center justify-end lg:flex" onClick={(event) => event.stopPropagation()}>
        {row.kind === "playground" ? (
          <IconButton label="Show the playground key" onClick={onReveal}>
            <KeyIcon size={16} aria-hidden />
          </IconButton>
        ) : null}
        <IconButton label={`Delete key ${label}`} onClick={onDelete}>
          <TrashIcon size={16} aria-hidden />
        </IconButton>
      </span>
    </li>
  );
}

function CopyAddress({ value }: { value: string }) {
  const [copied, copy] = useCopy();
  const done = copied === value;
  return (
    <button type="button" onClick={() => copy(value)} aria-label={`Copy ${value}`} className={cx(HERO_SECONDARY, "min-w-0 max-w-full")}>
      {done ? <CheckIcon size={16} weight="bold" aria-hidden /> : <CopyIcon size={16} aria-hidden />}
      <span className="truncate">{value.replace(/^https?:\/\//, "")}</span>
      <span role="status" className="sr-only">{done ? "Copied to clipboard" : ""}</span>
    </button>
  );
}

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
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");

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

  const now = Date.now() / 1000;
  const ownKeys = allRows.filter((row) => row.kind === "user");
  const usedThisWeek = (row: KeyResult) => (row.last_used_at ?? 0) > now - WEEK_S;
  const busy = ownKeys.filter(usedThisWeek).length;
  const unused = ownKeys.filter((row) => !row.last_used_at).length;
  const withBudget = ownKeys.filter((row) => row.budget_micros > 0).length;
  const filtering = query.trim().length > 0 || statusFilter !== "all";
  const ordered = [...visibleRows].sort((a, b) => (b.last_used_at ?? 0) - (a.last_used_at ?? 0));
  const main = filtering ? ordered : ordered.filter(usedThisWeek);
  const quiet = filtering ? [] : ordered.filter((row) => !usedThisWeek(row));
  const [limit, setLimit] = useState(PAGE);
  const renderRow = (row: KeyResult) => (
    <KeyRow
      key={row.id}
      row={row}
      team={teamName(row.team_id)}
      onOpen={() => setEditing(row)}
      onReveal={() => setRevealing(true)}
      onDelete={() => setDeleting(row)}
    />
  );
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

      <PageHeader
        title="API keys"
        actions={<Segmented options={FILTERS} value={statusFilter} onChange={(next) => swapView(() => setStatusFilter(next))} ariaLabel="Show keys" />}
      />

      <QueryContent query={keys} label="API keys">
        <TileGrid>
          <HeroTile
            tone="mint"
            title="Connect a client"
            detail="Use this address with any key below. Anthropic clients leave out /v1."
            art={<GatewayLines />}
          >
            <button type="button" onClick={() => setCreating(true)} className={HERO_PRIMARY}>Create key</button>
            <CopyAddress value={`${window.location.origin}/v1`} />
          </HeroTile>
          <StatTile value={ownKeys.length} label={ownKeys.length === 1 ? "key" : "keys"}>
            <SplitBar
              parts={[
                { label: "Used this week", value: busy, color: "var(--color-pos-fill)" },
                { label: "Quiet", value: ownKeys.length - busy - unused, color: "var(--color-series-6)" },
                { label: "Never used", value: unused, color: "var(--color-surface-3)" },
              ]}
            />
          </StatTile>
          <StatTile value={withBudget} label={withBudget === 1 ? "has a spend limit" : "have a spend limit"}>
            <SplitBar
              parts={[
                { label: "Limited", value: withBudget, color: "var(--color-series-1)" },
                { label: "No limit", value: ownKeys.length - withBudget, color: "var(--color-surface-3)" },
              ]}
            />
          </StatTile>

          <Tile
            title={filtering ? "Matching keys" : "Used this week"}
            aside={<SearchField value={query} onChange={setQuery} label="Search keys" placeholder="Find a key" className="w-[220px]" />}
          >
            {main.length > 0 ? (
              <>
                <div className={cx("hidden gap-x-4 pb-1 text-small text-muted lg:grid", COLUMNS)}>
                  <span>Key</span>
                  <span>Last used</span>
                  <span>Limits</span>
                  <span className="text-right">Spent</span>
                </div>
                <ul>{main.slice(0, limit).map(renderRow)}</ul>
                {main.length > limit ? (
                  <Button variant="quiet" onClick={() => setLimit(limit + PAGE)} className="mt-2 self-start">
                    Show {Math.min(PAGE, main.length - limit)} more
                  </Button>
                ) : null}
              </>
            ) : (
              <div className="flex flex-col items-center gap-3 py-10 text-center text-body text-muted">
                <p>
                  {allRows.length === 0
                    ? "No keys yet. Create one to let a client in."
                    : filtering
                      ? "No key matches."
                      : "No key was used in the last 7 days."}
                </p>
                {filtering ? <Button variant="secondary" onClick={clearFilters}>Show all keys</Button> : null}
              </div>
            )}

            {quiet.length > 0 ? (
              <details className="group mt-2" open={main.length === 0}>
                <summary className="flex min-h-11 cursor-pointer list-none items-center gap-3 text-body font-semibold [&::-webkit-details-marker]:hidden">
                  {quiet.length} quiet key{quiet.length === 1 ? "" : "s"}
                  <span className="text-small font-normal text-muted">not used in 7 days</span>
                  <CaretDownIcon size={14} aria-hidden className="text-muted transition-transform duration-[var(--duration-exit)] group-open:rotate-180" />
                </summary>
                <ul>{quiet.map(renderRow)}</ul>
              </details>
            ) : null}

            <p className="mt-3 text-small text-muted">
              {system.isPending ? (
                "Checking whether clients must present a key…"
              ) : system.isError ? (
                <>
                  Could not check whether clients must present a key.{" "}
                  <button type="button" onClick={() => void system.refetch()} className="inline-flex max-sm:min-h-11 items-center text-accent-text">Try again</button>
                </>
              ) : system.data?.require_api_key ? (
                <>Clients must present a key. The full key is shown once, when you create it. <Link to="/quickstart" viewTransition className="inline-flex max-sm:min-h-11 items-center text-accent-text">Quick start</Link></>
              ) : (
                <span className="text-warn">
                  Clients can connect without a key. Set <code className="font-mono">RROUTER_REQUIRE_API_KEY=true</code> to require one.
                </span>
              )}
            </p>
          </Tile>
        </TileGrid>
      </QueryContent>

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
