import { useEffect, useMemo, useState } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { Play, Plus, Trash, TreeStructure } from "@phosphor-icons/react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { KpiTile } from "../../components/molecules/KpiTile";
import { ProviderLogo } from "../../components/provider-icon";
import { QueryContent } from "../../components/query-content";
import {
  Button,
  ConfirmDialog,
  Badge,
  IconButton,
  PageHeader,
  SearchField,
  Segmented,
  cx,
} from "../../components/ui";
import { classifyTarget } from "../../components/target-picker";
import { qk, useAliases, useCombos } from "../../lib/queries";
import { api, type Combo, type ComboStrategy } from "../../lib/api";
import { useMedia } from "../../lib/media";
import { canonicalSlug } from "../../lib/model-name";
import {
  PRIMARY_LINK,
  QUIET_LINK,
  STRATEGIES,
  splitColumns,
  strategyEntry,
  strategyOf,
  targetKindLabel,
  tierEntry,
  tierOf,
} from "./shared";

const MAX_PREVIEW = 4;

export default function Combos() {
  const combos = useCombos();
  const aliases = useAliases();
  const client = useQueryClient();
  const navigate = useNavigate();
  const [params] = useSearchParams();
  const [query, setQuery] = useState("");
  const [strategyFilter, setStrategyFilter] = useState<ComboStrategy | "all">("all");
  const [pending, setPending] = useState<Combo | null>(null);
  const wide = useMedia("(min-width: 1024px)");
  const editParam = params.get("edit");

  useEffect(() => {
    if (!editParam) return;
    navigate(`/combos/edit/${encodeURIComponent(editParam)}`, { replace: true });
  }, [editParam, navigate]);

  const comboList = combos.data ?? [];
  const comboSlugs = useMemo(
    () => new Set(comboList.map((combo) => canonicalSlug(combo.name))),
    [comboList],
  );
  const aliasSlugs = useMemo(
    () => new Set((aliases.data ?? []).map((alias) => canonicalSlug(alias.alias))),
    [aliases.data],
  );

  const stats = useMemo(() => {
    const byStrategy = { fallback: 0, round_robin: 0, smart: 0 };
    let candidates = 0;
    let tiered = 0;
    for (const combo of comboList) {
      byStrategy[strategyOf(combo)] += 1;
      candidates += combo.models.length;
      if (tierOf(combo) !== null) tiered += 1;
    }
    return { byStrategy, candidates, tiered };
  }, [comboList]);

  const filtered = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return comboList.filter((combo) => {
      if (strategyFilter !== "all" && strategyOf(combo) !== strategyFilter) return false;
      if (!needle) return true;
      return [
        combo.name,
        strategyOf(combo),
        combo.tier ?? "",
        combo.router_model ?? "",
        ...combo.models,
      ]
        .join(" ")
        .toLowerCase()
        .includes(needle);
    });
  }, [comboList, query, strategyFilter]);

  const columns = splitColumns(filtered, wide && filtered.length > 1 ? 2 : 1);
  const filters = [
    { id: "all" as const, label: "All" },
    ...STRATEGIES.filter((entry) => stats.byStrategy[entry.id] > 0).map(({ id, label }) => ({ id, label })),
  ];

  const remove = useMutation({
    mutationFn: (combo: string) =>
      api.del<{ deleted: boolean }>(`/api/combos?name=${encodeURIComponent(combo)}`),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: qk.combos });
      void client.invalidateQueries({ queryKey: qk.models });
      void client.invalidateQueries({ queryKey: qk.system });
    },
  });

  const pendingEntry = pending ? strategyEntry(strategyOf(pending)) : STRATEGIES[0]!;

  return (
    <>
      <PageHeader
        title="Combos"
        subtitle="A named candidate chain. The strategy decides which model goes first; the rest stay the fallback order."
        actions={
          <Link to="/combos/new" className={PRIMARY_LINK}>
            <Plus size={15} aria-hidden />
            New combo
          </Link>
        }
      />

      {comboList.length > 0 ? (
        <>
          <div className="mb-2.5 grid grid-cols-1 gap-2.5 sm:grid-cols-3">
            <KpiTile value={comboList.length} label={comboList.length === 1 ? "Combo" : "Combos"} detail="Names your clients can call" />
            <KpiTile value={stats.candidates.toLocaleString()} label="Candidates" detail="Across every combo" />
            <KpiTile value={stats.tiered} label="Tiered combos" detail="Labelled subscription, paid or free" />
          </div>
          <div className="mb-2.5 flex flex-wrap items-center justify-between gap-2.5">
            <Segmented options={filters} value={strategyFilter} onChange={setStrategyFilter} ariaLabel="Filter by strategy" />
            <SearchField value={query} onChange={setQuery} label="Search combos" placeholder="Find a combo or model" className="w-full bg-surface sm:w-[260px]" />
          </div>
        </>
      ) : null}

      <ConfirmDialog
        open={pending !== null}
        title="Delete combo"
        message={
          <>
            The {pendingEntry.noun} <span className="font-mono">{pending?.name}</span> stops existing.
            Requests naming it fail until they use another model.
          </>
        }
        confirmLabel="Delete combo"
        busy={remove.isPending}
        error={remove.error}
        onConfirm={() => {
          if (pending) {
            remove.mutate(pending.name, { onSuccess: () => setPending(null) });
          }
        }}
        onClose={() => {
          if (!remove.isPending) {
            remove.reset();
            setPending(null);
          }
        }}
      />

      <QueryContent query={combos} label="combos">
        {comboList.length === 0 ? (
          <div className="flex flex-col items-center gap-2 rounded-2xl border border-bgw-border bg-bgw-surface px-6 py-12 text-center">
            <span className="flex h-11 w-11 items-center justify-center rounded-2xl bg-bgw-elevated text-bgw-muted">
              <TreeStructure size={22} aria-hidden />
            </span>
            <h2 className="mt-1 text-body font-semibold text-bgw-ink">No combos yet</h2>
            <p className="max-w-md text-caption text-bgw-muted">
              A combo is a model name your clients can call to try several targets in order —
              failover, round robin, or a router model picking the first candidate.
            </p>
            <Link to="/combos/new" className={cx(PRIMARY_LINK, "mt-3")}>
              <Plus size={15} aria-hidden />
              New combo
            </Link>
          </div>
        ) : filtered.length === 0 ? (
          <div className="flex flex-col items-center gap-3 rounded-2xl border border-bgw-border bg-bgw-surface px-6 py-10 text-center">
            <p className="text-body font-medium text-bgw-ink">No combo matches</p>
            <p className="text-caption text-bgw-muted">Clear the search or switch the strategy filter.</p>
            <Button
              variant="quiet"
              size="sm"
              onClick={() => {
                setQuery("");
                setStrategyFilter("all");
              }}
            >
              Clear filters
            </Button>
          </div>
        ) : (
          <div role="group" aria-label="Combo chains" className="grid grid-cols-1 items-start gap-2.5 lg:grid-cols-2">
            {columns.map((column, columnIndex) => (
              <ul key={columnIndex} className="flex min-w-0 flex-col gap-2.5">
                {column.map((combo) => {
                  const kind = strategyOf(combo);
                  const entry = strategyEntry(kind);
                  const tier = tierEntry(tierOf(combo));
                  const shown = combo.models.slice(0, MAX_PREVIEW);
                  const rest = combo.models.length - shown.length;
                  const editHref = `/combos/edit/${encodeURIComponent(combo.name)}`;
                  return (
                    <li
                      key={combo.name}
                      className="flex min-w-0 flex-col gap-3 rounded-2xl border border-bgw-border bg-bgw-surface p-5"
                    >
                      <header className="flex items-start justify-between gap-3">
                        <div className="min-w-0">
                          <div className="flex flex-wrap items-center gap-2">
                            <Link
                              to={editHref}
                              className="min-w-0 truncate font-mono text-body font-bold text-bgw-ink underline-offset-2 hover:text-bgw-primary hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                            >
                              {combo.name}
                            </Link>
                            <Badge>{entry.label}</Badge>
                            {tier ? <Badge tone={tier.tone} title={tier.body}><span className="capitalize">{tier.label}</span></Badge> : null}
                          </div>
                          <p className="mt-1 text-small leading-relaxed text-muted">
                            {entry.body}
                          </p>
                        </div>
                        <IconButton
                          label={`Delete combo ${combo.name}`}
                          onClick={() => setPending(combo)}
                          className="hover:bg-[var(--color-neg-tint)] hover:text-[var(--color-neg-ink)]"
                        >
                          <Trash size={15} aria-hidden />
                        </IconButton>
                      </header>

                      <div className="min-w-0 rounded-xl border border-bgw-border bg-bgw-elevated">
                        <div className="flex items-center justify-between gap-2 border-b border-bgw-border px-3 py-1.5 text-caption font-semibold text-bgw-muted">
                          <span>{kind === "smart" ? "Router first, then order" : "Order"}</span>
                          <span className="font-mono font-medium tabular-nums">
                            {combo.models.length} candidate{combo.models.length === 1 ? "" : "s"}
                          </span>
                        </div>
                        {kind === "smart" ? (
                          <div className="flex items-center justify-between gap-2 border-b border-bgw-border px-3 py-1.5 text-caption">
                            <span className="shrink-0 text-bgw-muted">Router</span>
                            <span
                              className="min-w-0 truncate font-mono text-bgw-ink"
                              title={combo.router_model ?? undefined}
                            >
                              {combo.router_model ?? "missing"}
                            </span>
                          </div>
                        ) : null}
                        {shown.length === 0 ? (
                          <p className="px-3 py-2 font-mono text-caption text-bgw-muted">no candidates</p>
                        ) : (
                          <ol className="flex flex-col">
                            {shown.map((candidate, index) => {
                              const info = classifyTarget(candidate, comboSlugs, aliasSlugs);
                              return (
                                <li
                                  key={`${candidate}-${index}`}
                                  className={cx(
                                    "flex items-center gap-2.5 px-3 py-1.5",
                                  )}
                                  title={candidate}
                                >
                                  <span className="w-4 shrink-0 text-right text-caption tabular-nums text-bgw-muted">
                                    {index + 1}
                                  </span>
                                  {info.kind === "provider" ? <ProviderLogo provider={targetKindLabel(candidate, info)} size={24} className="rounded-lg" /> : null}
                                  <span className="min-w-0 flex-1 truncate font-mono text-small text-bgw-ink">
                                    {candidate}
                                  </span>
                                  <span
                                    className={cx(
                                      "shrink-0 rounded px-1.5 py-0.5 font-mono text-caption",
                                      info.kind === "free"
                                        ? "bg-bgw-sage-soft text-bgw-sage"
                                        : info.kind === "combo" || info.kind === "alias"
                                          ? "bg-bgw-primary-soft text-bgw-primary"
                                          : "text-bgw-muted",
                                    )}
                                  >
                                    {targetKindLabel(candidate, info)}
                                  </span>
                                </li>
                              );
                            })}
                          </ol>
                        )}
                        {rest > 0 ? (
                          <div className="flex items-center justify-between gap-2 border-t border-bgw-border px-3 py-1.5 text-caption text-bgw-muted">
                            <span>+{rest} more candidate{rest === 1 ? "" : "s"}</span>
                            <Link
                              to={editHref}
                              className="font-medium text-bgw-primary underline-offset-2 hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                            >
                              Open chain
                            </Link>
                          </div>
                        ) : null}
                      </div>

                      <footer className="flex flex-wrap items-center justify-between gap-2 ">
                        <Link
                          to={`/playground/chat?model=${encodeURIComponent(combo.name)}`}
                          title={`Test combo ${combo.name} in Playground`}
                          className={QUIET_LINK}
                        >
                          <Play size={12} aria-hidden />
                          Test
                        </Link>
                        <span className="flex items-center gap-1.5">
                          <Link to={editHref} className={QUIET_LINK}>
                            Edit combo
                          </Link>
                        </span>
                      </footer>
                    </li>
                  );
                })}
              </ul>
            ))}
          </div>
        )}
      </QueryContent>
    </>
  );
}
