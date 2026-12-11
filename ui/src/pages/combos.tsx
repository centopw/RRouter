import { QueryContent } from "../components/query-content";
import { useEffect, useMemo, useRef, useState } from "react";
import { Link, useSearchParams } from "react-router-dom";
import {
  CaretDown,
  CaretUp,
  Check,
  DotsSixVertical,
  MagnifyingGlass,
  Play,
  Plus,
  Trash,
  X,
} from "@phosphor-icons/react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  DndContext,
  KeyboardSensor,
  PointerSensor,
  closestCenter,
  useSensor,
  useSensors,
  type DragEndEvent,
} from "@dnd-kit/core";
import { restrictToVerticalAxis } from "@dnd-kit/modifiers";
import {
  SortableContext,
  arrayMove,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import {
  Button,
  ConfirmDialog,
  ErrorNote,
  Field,
  Input,
  Modal,
  PageHeader,
  Select,
  cx,
} from "../components/ui";
import { IconButton } from "../components/atoms";
import { qk, useCombos, useModels } from "../lib/queries";
import { api, type Combo, type ComboStrategy, type ComboTier } from "../lib/api";
import { canonicalSlug, normalisedPreview } from "../lib/model-name";

const STRATEGIES: Array<{
  id: ComboStrategy;
  label: string;
  badge: string;
  body: string;
  noun: string;
}> = [
  {
    id: "fallback",
    label: "Fallback",
    badge: "fallback",
    body: "Try the models in order; the next one takes over when the previous fails.",
    noun: "fallback chain",
  },
  {
    id: "round_robin",
    label: "Round robin",
    badge: "round robin",
    body: "Rotate which model starts each request; the rest stay the fallback order.",
    noun: "round-robin chain",
  },
  {
    id: "smart",
    label: "Smart routing",
    badge: "smart",
    body: "A router model picks the first candidate; the rest stay the fallback order.",
    noun: "smart chain",
  },
];

const TIERS: Array<{ id: ComboTier; label: string; tone: "neutral" | "accent" | "pos"; body: string }> = [
  {
    id: "subscription",
    label: "subscription",
    tone: "accent",
    body: "Spends an OAuth subscription window before anything metered.",
  },
  { id: "paid", label: "paid", tone: "neutral", body: "Metered API spend." },
  { id: "free", label: "free", tone: "pos", body: "Free-mode accounts; no metered spend." },
];

function tierOf(combo: Combo): ComboTier | null {
  return combo.tier ?? null;
}

function strategyOf(combo: Combo): ComboStrategy {
  return combo.strategy ?? "fallback";
}

function formProblem(
  name: string,
  models: string[],
  strategy: ComboStrategy,
  routerModel: string,
): string | null {
  const trimmed = name.trim();
  if (trimmed === "") return "Name the combo before saving.";
  if (models.filter(Boolean).length === 0) return "Add at least one model to the chain.";
  if (models.includes(trimmed)) return "A combo cannot list itself as a candidate.";
  if (strategy === "smart" && routerModel === "") return "Smart routing needs a router model.";
  if (strategy === "smart" && routerModel === trimmed) {
    return "A combo cannot use itself as its router.";
  }
  return null;
}

export default function Combos() {
  const combos = useCombos();
  const models = useModels();
  const client = useQueryClient();
  const [params, setParams] = useSearchParams();
  const formRef = useRef<HTMLFormElement>(null);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [name, setName] = useState("");
  const [chain, setChain] = useState<string[]>([]);
  const [strategy, setStrategy] = useState<ComboStrategy>("fallback");
  const [routerModel, setRouterModel] = useState("");
  const [tier, setTier] = useState<ComboTier | "">("");
  const [query, setQuery] = useState("");
  const [providerFilter, setProviderFilter] = useState("all");
  const [customRef, setCustomRef] = useState("");
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );
  const [pending, setPending] = useState<Combo | null>(null);
  const [editing, setEditing] = useState(false);
  const [opened, setOpened] = useState<{
    name: string;
    chain: string[];
    strategy: ComboStrategy;
    routerModel: string;
    tier: ComboTier | "";
  }>({ name: "", chain: [], strategy: "fallback", routerModel: "", tier: "" });

  const invalidate = () => {
    void client.invalidateQueries({ queryKey: qk.combos });
    void client.invalidateQueries({ queryKey: qk.models });
    void client.invalidateQueries({ queryKey: qk.system });
  };

  const reset = () => {
    setName("");
    setChain([]);
    setQuery("");
    setProviderFilter("all");
    setCustomRef("");
    setStrategy("fallback");
    setRouterModel("");
    setTier("");
    setEditing(false);
    setOpened({ name: "", chain: [], strategy: "fallback", routerModel: "", tier: "" });
    setDrawerOpen(false);
  };

  const openCreate = () => {
    setName("");
    setChain([]);
    setQuery("");
    setProviderFilter("all");
    setCustomRef("");
    setStrategy("fallback");
    setRouterModel("");
    setTier("");
    setEditing(false);
    setOpened({ name: "", chain: [], strategy: "fallback", routerModel: "", tier: "" });
    save.reset();
    setDrawerOpen(true);
  };

  const openEdit = (combo: Combo) => {
    const nextChain = combo.models.length > 0 ? combo.models : [];
    const nextStrategy = strategyOf(combo);
    const nextRouterModel = combo.router_model ?? "";
    const nextTier = tierOf(combo) ?? "";
    setName(combo.name);
    setChain(nextChain);
    setStrategy(nextStrategy);
    setRouterModel(nextRouterModel);
    setTier(nextTier);
    setQuery("");
    setProviderFilter("all");
    setCustomRef("");
    setEditing(true);
    setOpened({
      name: combo.name,
      chain: nextChain,
      strategy: nextStrategy,
      routerModel: nextRouterModel,
      tier: nextTier,
    });
    save.reset();
    setDrawerOpen(true);
  };

  const editParam = params.get("edit");
  useEffect(() => {
    if (!editParam || !combos.data) return;
    const match = combos.data.find((item) => item.name === editParam);
    if (match) openEdit(match);
    const next = new URLSearchParams(params);
    next.delete("edit");
    setParams(next, { replace: true });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editParam, combos.data]);

  const save = useMutation({
    mutationFn: () =>
      api.post<Combo>("/api/combos", {
        name: editing ? opened.name : name.trim(),
        models: chain.filter(Boolean),
        strategy,
        tier: tier === "" ? null : tier,
        ...(strategy === "smart" ? { router_model: routerModel } : {}),
      }),
    onSuccess: () => {
      reset();
      invalidate();
    },
  });

  const remove = useMutation({
    mutationFn: (combo: string) =>
      api.del<{ deleted: boolean }>(`/api/combos?name=${encodeURIComponent(combo)}`),
    onSuccess: invalidate,
  });

  const routers = useMemo(
    () => [...(models.data ?? [])].sort((a, b) => a.ref.localeCompare(b.ref)),
    [models.data],
  );

  const pendingStrategy = pending ? strategyOf(pending) : "fallback";
  const pendingNoun =
    STRATEGIES.find((entry) => entry.id === pendingStrategy)?.noun ?? "fallback chain";

  const problem = formProblem(name, chain, strategy, routerModel);
  const comboList = combos.data ?? [];
  const chainUnchanged =
    chain.length === opened.chain.length &&
    chain.every((model, index) => model === opened.chain[index]);
  const dirty =
    name !== opened.name ||
    strategy !== opened.strategy ||
    routerModel !== opened.routerModel ||
    tier !== opened.tier ||
    !chainUnchanged;
  const canonical = canonicalSlug(name.trim());
  const clash =
    editing || canonical === ""
      ? undefined
      : comboList.find((item) => canonicalSlug(item.name) === canonical);
  const nameError = clash
    ? `A combo named “${clash.name}” already exists. Edit it to change its chain.`
    : undefined;
  const namesPending = combos.data === undefined;
  const namesFailed = namesPending && combos.isError;
  const namesChecking = namesPending && !namesFailed;
  const blocked =
    problem !== null || nameError !== undefined || namesPending || save.isPending;
  const comboStats = (() => {
    const byStrategy = { fallback: 0, round_robin: 0, smart: 0 };
    let candidates = 0;
    for (const combo of comboList) {
      byStrategy[strategyOf(combo)] += 1;
      candidates += combo.models.length;
    }
    return { byStrategy, candidates };
  })();

  const providerOptions = useMemo(() => {
    const set = new Set<string>();
    for (const model of models.data ?? []) set.add(model.provider);
    return [...set].sort((a, b) => a.localeCompare(b));
  }, [models.data]);

  const pickerModels = useMemo(() => {
    const needle = query.trim().toLowerCase();
    const chosen = new Set(chain);
    return (models.data ?? [])
      .filter((model) => {
        if (providerFilter === "selected" && !chosen.has(model.ref)) return false;
        if (
          providerFilter !== "all" &&
          providerFilter !== "selected" &&
          model.provider !== providerFilter
        ) {
          return false;
        }
        if (needle === "") return true;
        return (
          model.ref.toLowerCase().includes(needle) ||
          (model.display ?? "").toLowerCase().includes(needle) ||
          model.provider.toLowerCase().includes(needle)
        );
      })
      .sort((a, b) => {
        const first = chain.indexOf(a.ref);
        const second = chain.indexOf(b.ref);
        if (first >= 0 && second >= 0) return first - second;
        if (first >= 0) return -1;
        if (second >= 0) return 1;
        return a.ref.localeCompare(b.ref);
      });
  }, [models.data, query, providerFilter, chain]);

  const toggleModel = (ref: string) => {
    setChain((prev) =>
      prev.includes(ref) ? prev.filter((item) => item !== ref) : [...prev, ref],
    );
  };

  const moveModel = (index: number, delta: number) => {
    setChain((prev) => {
      const to = index + delta;
      if (to < 0 || to >= prev.length) return prev;
      return arrayMove(prev, index, to);
    });
  };

  const onDragEnd = (event: DragEndEvent) => {
    const { active, over } = event;
    if (!over || active.id === over.id) return;
    setChain((prev) => {
      const from = prev.indexOf(String(active.id));
      const to = prev.indexOf(String(over.id));
      if (from < 0 || to < 0) return prev;
      return arrayMove(prev, from, to);
    });
  };

  const addCustom = () => {
    const ref = customRef.trim();
    if (ref === "") return;
    setChain((prev) => (prev.includes(ref) ? prev : [...prev, ref]));
    setCustomRef("");
  };

  return (
    <>
      <PageHeader
        title="Combos"
        subtitle="A named candidate chain. The strategy decides which model goes first; the rest stay the fallback order."
        actions={
          <Button variant="primary" onClick={openCreate}>
            <Plus size={15} aria-hidden />
            Create combo
          </Button>
        }
      />

      <div className="mb-6 grid grid-cols-1 gap-4 sm:grid-cols-3">
        <section className="flex flex-col justify-between gap-1 rounded-2xl border border-bgw-border bg-bgw-surface p-4">
          <span className="text-xs text-bgw-muted">Combos</span>
          <span className="font-mono text-2xl font-bold tabular-nums text-bgw-ink">{comboList.length}</span>
          <span className="text-[11px] text-bgw-muted">
            {comboList.length === 1 ? "chain" : "chains"} · {comboStats.candidates.toLocaleString()} candidate slots
          </span>
        </section>
        <section className="flex flex-col justify-between gap-1 rounded-2xl border border-bgw-border bg-bgw-surface p-4">
          <span className="text-xs text-bgw-muted">Strategy mix</span>
          <div className="flex flex-wrap items-center gap-1.5">
            {[
              { label: "Fallback", value: comboStats.byStrategy.fallback },
              { label: "Round robin", value: comboStats.byStrategy.round_robin },
              { label: "Smart", value: comboStats.byStrategy.smart },
            ].map((entry) => (
              <span
                key={entry.label}
                className="inline-flex items-center gap-1 rounded-lg bg-bgw-subtle px-2 py-1 font-mono text-[11px] tabular-nums text-bgw-ink"
              >
                {entry.label}
                <span className="font-semibold">{entry.value}</span>
              </span>
            ))}
          </div>
          <span className="text-[11px] text-bgw-muted">Fallback, round robin and smart routing</span>
        </section>
        <section className="flex flex-col justify-between gap-1 rounded-2xl border border-bgw-border bg-bgw-surface p-4">
          <span className="text-xs text-bgw-muted">Tiered chains</span>
          <span className="font-mono text-2xl font-bold tabular-nums text-bgw-sage">
            {comboList.filter((combo) => tierOf(combo) !== null).length}
          </span>
          <span className="text-[11px] text-bgw-sage">Subscription, paid or free labelled</span>
        </section>
      </div>

      <Modal
        open={drawerOpen}
        onClose={() => {
          if (!save.isPending) reset();
        }}
        dirty={dirty}
        title={editing ? `Edit combo · ${name}` : "Create combo"}
        description="Name a candidate chain and choose how requests select the starting model."
        width="lg"
        footer={({ requestClose }) => (
          <>
            {problem && (name.trim() !== "" || chain.length > 0) ? (
              <p className="w-full text-right text-xs text-[var(--color-neg-ink)]">{problem}</p>
            ) : null}
            <Button variant="quiet" onClick={requestClose} disabled={save.isPending}>
              Cancel
            </Button>
            <Button
              variant="primary"
              onClick={() => formRef.current?.requestSubmit()}
              disabled={blocked}
            >
              {save.isPending ? "Saving…" : editing ? "Update combo" : "Save combo"}
            </Button>
          </>
        )}
      >
        <form
          ref={formRef}
          className="flex min-w-0 flex-col gap-4"
          onSubmit={(event) => {
            event.preventDefault();
            if (!blocked) save.mutate();
          }}
        >
          {namesFailed ? (
            <ErrorNote
              title="Could not load existing combos to check names"
              error={combos.error}
              onRetry={() => void combos.refetch()}
            />
          ) : null}
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
            <div className="sm:col-span-2">
              <Field
                label="Combo name"
                hint={
                  editing
                    ? "The name is the combo's key. To rename it, delete this combo and create the new one."
                    : namesChecking
                      ? "Checking the saved combos for this name…"
                      : "The name clients send"
                }
                error={nameError}
              >
                <Input
                  value={name}
                  onChange={setName}
                  placeholder="smart"
                  ariaLabel="combo name"
                  autoFocus
                  disabled={save.isPending}
                  readOnly={editing}
                  className={editing ? "bg-bgw-subtle text-bgw-muted" : undefined}
                />
                <NamePreviewHint name={editing ? "" : name} />
              </Field>
            </div>
            <Field label="Tier" hint="Spend label; routing is unchanged">
              <Select
                ariaLabel="combo tier"
                value={tier}
                onChange={(next) => setTier(next as ComboTier | "")}
              >
                <option value="">unset</option>
                {TIERS.map((entry) => (
                  <option key={entry.id} value={entry.id}>
                    {entry.label}
                  </option>
                ))}
              </Select>
            </Field>
          </div>

          <fieldset className="min-w-0">
            <legend className="mb-2 font-mono text-[10px] font-semibold uppercase tracking-wider text-bgw-muted">
              Strategy
            </legend>
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
              {STRATEGIES.map((entry) => {
                const active = strategy === entry.id;
                return (
                  <button
                    key={entry.id}
                    type="button"
                    aria-pressed={active}
                    onClick={() => setStrategy(entry.id)}
                    className={cx(
                      "rounded-xl p-3 text-left transition-colors",
                      active
                        ? "border-2 border-bgw-primary bg-bgw-primary-soft/60"
                        : "border border-bgw-border bg-bgw-elevated hover:border-bgw-strong",
                    )}
                  >
                    <span
                      className={cx(
                        "block text-xs font-bold",
                        active ? "text-bgw-primary" : "text-bgw-ink",
                      )}
                    >
                      {entry.label}
                    </span>
                    <span className="mt-1 block text-[11px] leading-snug text-bgw-muted">
                      {entry.body}
                    </span>
                  </button>
                );
              })}
            </div>
          </fieldset>

          {strategy === "smart" ? (
            <div className="flex min-w-0 flex-col gap-1.5">
              <Field label="Router model" hint="The model that picks the first candidate">
                <Select
                  ariaLabel="router model"
                  value={routerModel}
                  onChange={setRouterModel}
                >
                  <option value="" disabled>
                    Choose a model…
                  </option>
                  {routers.map((model) => (
                    <option key={model.ref} value={model.ref}>
                      {model.display ?? model.id} · {model.provider}
                    </option>
                  ))}
                </Select>
              </Field>
              <p className="text-[11px] leading-relaxed text-bgw-amber">
                Costs one extra model call per request (latency plus tokens). If the router
                fails or returns nothing usable, the first candidate in the chain is used.
              </p>
            </div>
          ) : null}

          <div className="rounded-xl border border-bgw-border bg-bgw-elevated p-3">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs font-semibold text-bgw-ink">
                Selected chain ({chain.length})
              </span>
              <span className="font-mono text-[10px] text-bgw-muted">priority order</span>
            </div>
            {chain.length === 0 ? (
              <p className="mt-2 text-xs text-bgw-muted">
                Click models below to build your fallback chain.
              </p>
            ) : (
              <DndContext
                sensors={sensors}
                collisionDetection={closestCenter}
                modifiers={[restrictToVerticalAxis]}
                onDragEnd={onDragEnd}
              >
                <SortableContext items={chain} strategy={verticalListSortingStrategy}>
                  <ul className="mt-2 flex flex-col gap-1.5">
                    {chain.map((ref, index) => (
                      <ChainRow
                        key={ref}
                        modelRef={ref}
                        index={index}
                        total={chain.length}
                        onMove={(delta) => moveModel(index, delta)}
                        onRemove={() => toggleModel(ref)}
                      />
                    ))}
                  </ul>
                </SortableContext>
              </DndContext>
            )}
          </div>

          <Field
            label="Models"
            hint="Click a model to add or remove it. Picked models stay pinned on top with their slot."
          >
            <div className="flex flex-col gap-2">
              <div className="relative">
                <MagnifyingGlass
                  size={14}
                  aria-hidden
                  className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-bgw-muted"
                />
                <input
                  type="search"
                  value={query}
                  onChange={(event) => setQuery(event.target.value)}
                  placeholder="Search models or providers…"
                  aria-label="search models"
                  className="w-full rounded-lg border border-bgw-border bg-bgw-surface py-1.5 pl-8 pr-3 text-xs text-bgw-ink placeholder:text-bgw-muted focus:border-bgw-primary focus:outline-none"
                />
              </div>

              <div className="flex flex-wrap gap-1.5">
                {[
                  { id: "all", label: "All" },
                  { id: "selected", label: "Selected only" },
                  ...providerOptions.map((provider) => ({ id: provider, label: provider })),
                ].map((filter) => {
                  const active = providerFilter === filter.id;
                  return (
                    <button
                      key={filter.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => setProviderFilter(filter.id)}
                      className={cx(
                        "rounded-lg border px-2 py-1 text-[11px] font-medium transition-colors",
                        active
                          ? "border-bgw-primary bg-bgw-primary-soft text-bgw-primary"
                          : "border-bgw-border bg-bgw-surface text-bgw-muted hover:text-bgw-ink",
                      )}
                    >
                      {filter.label}
                    </button>
                  );
                })}
              </div>

              <div className="max-h-64 overflow-y-auto rounded-xl border border-bgw-border bg-bgw-surface">
                {pickerModels.length === 0 ? (
                  <p className="px-3 py-6 text-center text-xs text-bgw-muted">
                    No matching models.
                  </p>
                ) : (
                  <ul className="divide-y divide-bgw-border">
                    {pickerModels.map((model) => {
                      const slot = chain.indexOf(model.ref);
                      const picked = slot >= 0;
                      return (
                        <li key={model.ref}>
                          <button
                            type="button"
                            aria-pressed={picked}
                            onClick={() => toggleModel(model.ref)}
                            className={cx(
                              "flex w-full items-center gap-2 px-3 py-2 text-left text-xs transition-colors",
                              picked ? "bg-bgw-primary-soft/50" : "hover:bg-bgw-elevated",
                            )}
                          >
                            {picked ? (
                              <span className="shrink-0 rounded bg-bgw-primary px-1.5 py-0.5 font-mono text-[10px] font-semibold text-bgw-on-primary">
                                #{slot + 1}
                              </span>
                            ) : (
                              <span aria-hidden className="w-7 shrink-0" />
                            )}
                            <span
                              className="min-w-0 flex-1 truncate font-mono text-bgw-ink"
                              title={model.ref}
                            >
                              {model.ref}
                            </span>
                            <span className="shrink-0 rounded bg-bgw-subtle px-1.5 py-0.5 font-mono text-[10px] text-bgw-muted">
                              {model.provider}
                            </span>
                            {picked ? (
                              <Check
                                size={14}
                                weight="bold"
                                aria-hidden
                                className="shrink-0 text-bgw-primary"
                              />
                            ) : (
                              <Plus size={12} aria-hidden className="shrink-0 text-bgw-muted" />
                            )}
                          </button>
                        </li>
                      );
                    })}
                  </ul>
                )}
              </div>

              <div className="flex flex-wrap items-center gap-2">
                <div className="min-w-[180px] flex-1">
                  <Input
                    value={customRef}
                    onChange={setCustomRef}
                    placeholder="custom/model-id"
                    ariaLabel="custom model id"
                  />
                </div>
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={addCustom}
                  disabled={customRef.trim() === ""}
                >
                  <Plus size={12} aria-hidden />
                  Add model
                </Button>
              </div>
            </div>
          </Field>

          {save.isError ? <ErrorNote error={save.error} /> : null}
        </form>
      </Modal>

      <ConfirmDialog
        open={pending !== null}
        title="Delete combo"
        message={
          <>
            The {pendingNoun} <span className="font-mono">{pending?.name}</span> stops existing.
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
          <div className="flex flex-col items-center gap-3 rounded-2xl border border-bgw-border bg-bgw-surface p-10 text-center">
            <p className="text-sm text-bgw-muted">
              No combos yet. A combo is a name your clients can send in place of a model.
            </p>
            <Button variant="secondary" onClick={openCreate}>
              <Plus size={15} aria-hidden />
              Create combo
            </Button>
          </div>
        ) : (
          <div className="grid grid-cols-1 items-stretch gap-4 lg:grid-cols-2">
            {comboList.map((combo) => {
              const kind = strategyOf(combo);
              const strategyEntry = STRATEGIES.find((entry) => entry.id === kind) ?? STRATEGIES[0]!;
              const tierEntry = TIERS.find((entry) => entry.id === tierOf(combo));
              return (
                <article
                  key={combo.name}
                  className="flex flex-col justify-between gap-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5"
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <h2 className="min-w-0 truncate font-mono text-sm font-bold text-bgw-ink">
                          {combo.name}
                        </h2>
                        <span
                          className={cx(
                            "rounded px-2 py-0.5 font-mono text-[10px] font-semibold",
                            kind === "fallback"
                              ? "bg-bgw-primary-soft text-bgw-primary"
                              : kind === "smart"
                                ? "bg-bgw-amber-soft text-bgw-amber"
                                : "bg-bgw-subtle text-bgw-ink",
                          )}
                          title={strategyEntry.body}
                        >
                          {strategyEntry.label.toUpperCase()}
                        </span>
                        {tierEntry ? (
                          <span
                            className={cx(
                              "rounded px-2 py-0.5 font-mono text-[10px] font-semibold",
                              tierEntry.tone === "pos"
                                ? "bg-bgw-sage-soft text-bgw-sage"
                                : tierEntry.tone === "accent"
                                  ? "bg-bgw-primary-soft text-bgw-primary"
                                  : "bg-bgw-subtle text-bgw-muted",
                            )}
                            title={tierEntry.body}
                          >
                            {tierEntry.label.toUpperCase()}
                          </span>
                        ) : null}
                      </div>
                      <p className="mt-0.5 font-mono text-[11px] text-bgw-muted">
                        {combo.models.length} candidate{combo.models.length === 1 ? "" : "s"} · {strategyEntry.noun}
                      </p>
                    </div>
                    <span className="shrink-0 font-mono text-xs tabular-nums text-bgw-muted">
                      {combo.models.length} step{combo.models.length === 1 ? "" : "s"}
                    </span>
                  </div>

                  <div className="flex flex-col gap-1.5 rounded-xl border border-bgw-border bg-bgw-elevated p-3 font-mono text-xs">
                    {combo.models.length === 0 ? (
                      <span className="text-bgw-muted">no candidates</span>
                    ) : (
                      combo.models.map((candidate, index) => {
                        const provider = candidate.split("/")[0] ?? candidate;
                        return (
                          <div
                            key={`${candidate}-${index}`}
                            className={cx(
                              "flex items-center justify-between gap-2",
                              index === 0 ? "font-semibold text-bgw-ink" : "text-bgw-muted",
                            )}
                            title={candidate}
                          >
                            <span className="min-w-0 truncate">
                              {index + 1}. {candidate}
                            </span>
                            <span
                              className={cx(
                                "shrink-0 text-[11px]",
                                index === 0 ? "text-bgw-primary" : "text-bgw-muted",
                              )}
                            >
                              {provider}
                            </span>
                          </div>
                        );
                      })
                    )}
                    {kind === "smart" ? (
                      <div className="flex items-center justify-between gap-2 border-t border-bgw-border pt-1.5 text-bgw-muted">
                        <span className="min-w-0 truncate">router · {combo.router_model ?? "missing"}</span>
                        <span className="shrink-0 text-[11px]">first pick</span>
                      </div>
                    ) : null}
                  </div>

                  <div className="flex flex-wrap items-center justify-between gap-2 border-t border-bgw-border pt-2">
                    <span className="font-mono text-[11px] text-bgw-muted">{strategyEntry.body}</span>
                    <div className="flex items-center gap-1.5">
                      <Link
                        to={`/playground/chat?model=${encodeURIComponent(combo.name)}`}
                        title={`Test combo ${combo.name} in Playground`}
                        className="inline-flex h-7 shrink-0 items-center justify-center gap-1 whitespace-nowrap rounded-lg border border-bgw-border bg-bgw-elevated px-2.5 text-xs font-medium text-bgw-ink transition-colors hover:bg-bgw-subtle focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text"
                      >
                        <Play size={12} aria-hidden />
                        Test
                      </Link>
                      <button
                        type="button"
                        onClick={() => openEdit(combo)}
                        className="inline-flex h-7 shrink-0 items-center justify-center rounded-lg border border-bgw-border bg-bgw-elevated px-2.5 text-xs font-medium text-bgw-ink transition-colors hover:bg-bgw-subtle focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text"
                      >
                        Edit
                      </button>
                      <IconButton
                        label={`Delete combo ${combo.name}`}
                        onClick={() => setPending(combo)}
                        className="hover:bg-[var(--color-neg-tint)] hover:text-[var(--color-neg-ink)]"
                      >
                        <Trash size={15} aria-hidden />
                      </IconButton>
                    </div>
                  </div>
                </article>
              );
            })}
          </div>
        )}
      </QueryContent>
    </>
  );
}

function NamePreviewHint({ name }: { name: string }) {
  const preview = normalisedPreview(name);
  if (!preview) return null;
  return (
    <span className="block font-mono text-caption text-faint">
      saved as <span className="text-muted">{preview}</span>
    </span>
  );
}

function ChainRow({
  modelRef,
  index,
  total,
  onMove,
  onRemove,
}: {
  modelRef: string;
  index: number;
  total: number;
  onMove: (delta: number) => void;
  onRemove: () => void;
}) {
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({
    id: modelRef,
  });
  const provider = modelRef.split("/")[0] ?? modelRef;
  return (
    <li
      ref={setNodeRef}
      style={{ transform: CSS.Transform.toString(transform), transition }}
      className={cx(
        "flex items-center gap-1.5 rounded-lg border border-bgw-border bg-bgw-surface px-2 py-1.5",
        isDragging && "opacity-70",
      )}
    >
      <button
        type="button"
        {...attributes}
        {...listeners}
        aria-label={`Reorder ${modelRef}`}
        className="cursor-grab touch-none rounded p-0.5 text-bgw-muted hover:text-bgw-ink active:cursor-grabbing"
      >
        <DotsSixVertical size={14} aria-hidden />
      </button>
      <span className="shrink-0 rounded bg-bgw-primary-soft px-1.5 py-0.5 font-mono text-[10px] font-semibold text-bgw-primary">
        #{index + 1}
      </span>
      <span className="min-w-0 flex-1 truncate font-mono text-xs text-bgw-ink" title={modelRef}>
        {modelRef}
      </span>
      <span className="shrink-0 rounded bg-bgw-subtle px-1.5 py-0.5 font-mono text-[10px] text-bgw-muted">
        {provider}
      </span>
      <button
        type="button"
        onClick={() => onMove(-1)}
        disabled={index === 0}
        aria-label={`Move ${modelRef} up`}
        className="rounded p-0.5 text-bgw-muted transition-colors hover:text-bgw-ink disabled:opacity-30"
      >
        <CaretUp size={12} aria-hidden />
      </button>
      <button
        type="button"
        onClick={() => onMove(1)}
        disabled={index === total - 1}
        aria-label={`Move ${modelRef} down`}
        className="rounded p-0.5 text-bgw-muted transition-colors hover:text-bgw-ink disabled:opacity-30"
      >
        <CaretDown size={12} aria-hidden />
      </button>
      <button
        type="button"
        onClick={onRemove}
        aria-label={`Remove ${modelRef}`}
        className="rounded p-0.5 text-bgw-muted transition-colors hover:text-[var(--color-neg-ink)]"
      >
        <X size={12} aria-hidden />
      </button>
    </li>
  );
}
