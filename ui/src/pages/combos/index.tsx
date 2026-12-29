import { useEffect, useMemo, useState } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { GitBranch, Leaf, Play, Plus, Tag, Trash, TreeStructure } from "@phosphor-icons/react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Tile, TileGrid } from "../../components/molecules/Tile";
import { ProviderLogo } from "../../components/provider-icon";
import { QueryContent } from "../../components/query-content";
import {
  Button,
  ConfirmDialog,
  CopyIconButton,
  IconButton,
  PageHeader,
  SearchField,
  Segmented,
  cx,
} from "../../components/ui";
import { classifyTarget, type TargetClassification } from "../../components/target-picker";
import { qk, useAliases, useCombos } from "../../lib/queries";
import { api, type Combo, type ComboListing, type ComboStrategy } from "../../lib/api";
import { canonicalSlug } from "../../lib/model-name";
import { ComboName } from "./combo-name";
import { ListingWarning, listingsByRef } from "./listing";
import { STRATEGIES, strategyEntry, strategyOf, tierEntry } from "./shared";

const MAX_STEPS = 12;

const FOCUS =
  "focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]";

const ACTION = `inline-flex h-10 max-sm:h-11 shrink-0 cursor-pointer items-center justify-center gap-1.5 whitespace-nowrap rounded-xl px-3.5 text-body font-semibold transition-colors duration-[var(--duration-state)] ease-[var(--ease-state)] ${FOCUS}`;

const ACTION_PRIMARY = `${ACTION} bg-[var(--comp-button-primary-bg)] text-[var(--comp-button-primary-fg)] hover:bg-[var(--comp-button-primary-hover)]`;

const ACTION_QUIET = `${ACTION} bg-surface-2 text-fg hover:bg-surface-3`;

const STRATEGY_LINE: Record<ComboStrategy, string> = {
  fallback: "moves to the next model when one fails.",
  round_robin: "starts each request on a different model.",
  smart: "lets a router model pick which model answers.",
};

const KIND_ICON = { combo: GitBranch, alias: Tag, free: Leaf } as const;

const KIND_WORD: Record<TargetClassification["kind"], string> = {
  provider: "",
  combo: "combo",
  alias: "alias",
  free: "free",
};

function ChainStep({
  modelRef,
  step,
  info,
  label,
  listing = null,
}: {
  modelRef: string;
  step: number | null;
  info: TargetClassification;
  label?: string;
  listing?: ComboListing | null;
}) {
  const Icon = info.kind === "provider" ? null : KIND_ICON[info.kind];
  const word = label ?? KIND_WORD[info.kind];
  return (
    <li
      className={cx(
        "flex min-w-0 max-w-full items-center gap-2 rounded-xl px-2.5 py-2",
        label ? "border border-bgw-strong bg-surface" : info.kind === "provider" ? "bg-surface-2" : "border border-dashed border-bgw-border bg-surface-2",
      )}
    >
      <span aria-hidden className="w-4 shrink-0 text-right text-caption tabular-nums text-faint">
        {step ?? ""}
      </span>
      {Icon ? (
        <Icon size={15} aria-hidden className="shrink-0 text-muted" />
      ) : (
        <ProviderLogo provider={modelRef.split("/")[0] ?? modelRef} size={20} className="rounded-lg" />
      )}
      <span className="min-w-0 truncate font-mono text-small" title={modelRef}>
        {modelRef}
      </span>
      {word ? (
        <span className="shrink-0 rounded-md bg-surface-3 px-1.5 py-0.5 text-caption font-medium text-muted">
          {word}
        </span>
      ) : null}
      <ListingWarning listing={listing} />
    </li>
  );
}

export default function Combos() {
  const combos = useCombos();
  const aliases = useAliases();
  const client = useQueryClient();
  const navigate = useNavigate();
  const [params] = useSearchParams();
  const [query, setQuery] = useState("");
  const [strategyFilter, setStrategyFilter] = useState<ComboStrategy | "all">("all");
  const [pending, setPending] = useState<Combo | null>(null);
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

  const counts = useMemo(() => {
    const byStrategy = { fallback: 0, round_robin: 0, smart: 0 };
    for (const combo of comboList) byStrategy[strategyOf(combo)] += 1;
    return byStrategy;
  }, [comboList]);

  const filtered = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return comboList.filter((combo) => {
      if (strategyFilter !== "all" && strategyOf(combo) !== strategyFilter) return false;
      if (!needle) return true;
      return [
        combo.name,
        combo.reference ?? "",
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

  const filters = [
    { id: "all" as const, label: "All" },
    ...STRATEGIES.filter((entry) => counts[entry.id] > 0).map(({ id, label }) => ({ id, label })),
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
        subtitle="One name your clients call: several models, tried in an order you set."
        actions={
          <Link to="/combos/new" className={comboList.length === 0 ? ACTION_QUIET : ACTION_PRIMARY}>
            <Plus size={15} aria-hidden />
            New combo
          </Link>
        }
      />

      {comboList.length > 0 ? (
        <>
          <p className="mb-2.5 px-2 text-small leading-relaxed text-muted">
            {STRATEGIES.map((entry, index) => (
              <span key={entry.id}>
                {index > 0 ? " " : null}
                <span className="font-semibold text-fg">{entry.label}</span> {STRATEGY_LINE[entry.id]}
              </span>
            ))}
          </p>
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
            The {pendingEntry.noun} <span className="font-mono">{pending?.reference ?? pending?.name}</span> stops
            existing. Requests naming it fail until they use another model.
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
          <div className="flex flex-col items-center gap-2 rounded-2xl bg-surface px-6 py-12 text-center">
            <span className="flex h-11 w-11 items-center justify-center rounded-2xl bg-surface-2 text-muted">
              <TreeStructure size={22} aria-hidden />
            </span>
            <h2 className="mt-1 text-body font-semibold">No combos yet</h2>
            <p className="max-w-md text-caption text-muted">
              A combo is a model name your clients can call to try several models in order —
              failover, round robin, or a router model picking the first one.
            </p>
            <Link to="/combos/new" className={cx(ACTION_PRIMARY, "mt-3")}>
              <Plus size={15} aria-hidden />
              New combo
            </Link>
          </div>
        ) : filtered.length === 0 ? (
          <div className="flex flex-col items-center gap-3 rounded-2xl bg-surface px-6 py-10 text-center">
            <p className="text-body font-medium">No combo matches</p>
            <p className="text-caption text-muted">Clear the search or switch the strategy filter.</p>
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
          <div role="group" aria-label="Combos">
            <TileGrid>
              {filtered.map((combo) => {
                const kind = strategyOf(combo);
                const tier = tierEntry(combo.tier);
                const reference = combo.reference ?? combo.name;
                const editHref = `/combos/edit/${encodeURIComponent(combo.name)}`;
                const listings = listingsByRef(combo);
                const shown = combo.models.slice(0, MAX_STEPS);
                const rest = combo.models.length - shown.length;
                const facts = [
                  strategyEntry(kind).label,
                  tier ? tier.label.charAt(0).toUpperCase() + tier.label.slice(1) : null,
                  `${combo.models.length} ${combo.models.length === 1 ? "model" : "models"}`,
                ].filter(Boolean);
                return (
                  <Tile key={combo.name} span="col-span-12">
                    <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between sm:gap-x-4">
                      <div className="min-w-0 flex-1">
                        <div className="flex min-w-0 items-center gap-1">
                          <h2 className="min-w-0 text-subtitle font-bold">
                            <Link
                              to={editHref}
                              className={cx("inline-flex min-w-0 max-w-full items-baseline rounded-md underline-offset-4 hover:underline", FOCUS)}
                            >
                              <ComboName reference={combo.reference} name={combo.name} className="font-mono" />
                            </Link>
                          </h2>
                          <CopyIconButton
                            value={reference}
                            label={`Copy ${reference}`}
                            className="-my-1 max-sm:size-11"
                          />
                        </div>
                        <p className="mt-0.5 text-small text-muted">{facts.join(" · ")}</p>
                      </div>
                      <div className="flex flex-wrap items-center gap-2">
                        <Link to={editHref} className={ACTION_QUIET}>
                          Edit
                        </Link>
                        <Link
                          to={`/playground/chat?model=${encodeURIComponent(combo.name)}`}
                          title={`Test ${reference} in Playground`}
                          className={ACTION_QUIET}
                        >
                          <Play size={13} aria-hidden />
                          Test in Playground
                        </Link>
                        <IconButton
                          label={`Delete combo ${combo.name}`}
                          onClick={() => setPending(combo)}
                          className="max-sm:size-11 hover:bg-[var(--color-neg-tint)] hover:text-[var(--color-neg-ink)]"
                        >
                          <Trash size={15} aria-hidden />
                        </IconButton>
                      </div>
                    </div>

                    <div className="mt-4 flex flex-col gap-2">
                      {kind === "smart" ? (
                        <p className="text-small text-muted">
                          {combo.router_model
                            ? "The router model picks one; this is the fallback order."
                            : "No router model is set on this combo."}
                        </p>
                      ) : null}
                      {shown.length === 0 && !(kind === "smart" && combo.router_model) ? (
                        <p className="font-mono text-caption text-faint">No models yet</p>
                      ) : (
                        <ol className="flex flex-wrap items-center gap-1.5" aria-label={`${reference} chain`}>
                          {kind === "smart" && combo.router_model ? (
                            <ChainStep
                              modelRef={combo.router_model}
                              step={null}
                              info={classifyTarget(combo.router_model, comboSlugs, aliasSlugs)}
                              label="router"
                              listing={listings.get(combo.router_model)}
                            />
                          ) : null}
                          {shown.map((modelRef, index) => (
                            <ChainStep
                              key={`${modelRef}-${index}`}
                              modelRef={modelRef}
                              step={index + 1}
                              info={classifyTarget(modelRef, comboSlugs, aliasSlugs)}
                              listing={listings.get(modelRef)}
                            />
                          ))}
                          {rest > 0 ? (
                            <li>
                              <Link
                                to={editHref}
                                className={cx("inline-flex h-9 max-sm:h-11 items-center rounded-xl px-2.5 text-small font-medium text-accent-text hover:bg-surface-2", FOCUS)}
                              >
                                +{rest} more
                              </Link>
                            </li>
                          ) : null}
                        </ol>
                      )}
                    </div>
                  </Tile>
                );
              })}
            </TileGrid>
          </div>
        )}
      </QueryContent>
    </>
  );
}
