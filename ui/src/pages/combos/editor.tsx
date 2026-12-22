import { useMemo, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { CaretLeft } from "@phosphor-icons/react";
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
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { QueryContent } from "../../components/query-content";
import { RoutePreview } from "../../components/route-preview";
import { TargetPicker, classifyTarget } from "../../components/target-picker";
import {
  Button,
  ConfirmDialog,
  CopyButton,
  ErrorNote,
  Field,
  Input,
  PageHeader,
  Select,
  cx,
} from "../../components/ui";
import { api, type Combo, type ComboStrategy, type ComboTier } from "../../lib/api";
import { qk, useAliases, useCombos, useFreeMode, useModels } from "../../lib/queries";
import { canonicalSlug } from "../../lib/model-name";
import {
  ChainRow,
  NamePreviewHint,
  QUIET_LINK,
  STRATEGIES,
  TIERS,
  formProblem,
  strategyEntry,
  strategyOf,
  tierEntry,
} from "./shared";

export default function ComboEditor() {
  const { name } = useParams();
  const combos = useCombos();
  const editing = name !== undefined;
  return (
    <QueryContent query={combos} label="combos">
      <ComboEditorBody
        key={name ?? "__new__"}
        paramName={name}
        editing={editing}
        comboList={combos.data ?? []}
      />
    </QueryContent>
  );
}

function ComboEditorBody({
  paramName,
  editing,
  comboList,
}: {
  paramName: string | undefined;
  editing: boolean;
  comboList: Combo[];
}) {
  const existing = editing
    ? comboList.find((item) => item.name === paramName) ??
      comboList.find((item) => canonicalSlug(item.name) === canonicalSlug(paramName ?? ""))
    : undefined;

  if (editing && !existing) {
    return (
      <>
        <Link to="/combos" className="mb-3 inline-flex items-center gap-1 text-caption font-medium text-bgw-muted transition-colors hover:text-bgw-ink focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]">
          <CaretLeft size={12} aria-hidden />
          All combos
        </Link>
        <PageHeader title="Combo not found" subtitle={`No combo is named “${paramName ?? ""}”.`} />
        <div className="flex flex-col items-start gap-3 rounded-2xl border border-bgw-border bg-bgw-surface p-6">
          <p className="text-caption text-bgw-muted">
            It may have been deleted. Pick an existing combo from the list or create a new one.
          </p>
          <Link to="/combos" className={QUIET_LINK}>
            Back to combos
          </Link>
        </div>
      </>
    );
  }

  return <ComboForm existing={existing ?? null} comboList={comboList} />;
}

function ComboForm({
  existing,
  comboList,
}: {
  existing: Combo | null;
  comboList: Combo[];
}) {
  const navigate = useNavigate();
  const client = useQueryClient();
  const models = useModels();
  const aliases = useAliases();
  const freeMode = useFreeMode();
  const editing = existing !== null;

  const [nameInput, setNameInput] = useState(existing?.name ?? "");
  const [chain, setChain] = useState<string[]>(existing?.models ?? []);
  const [strategy, setStrategy] = useState<ComboStrategy>(
    existing ? strategyOf(existing) : "fallback",
  );
  const [routerModel, setRouterModel] = useState(existing?.router_model ?? "");
  const [tier, setTier] = useState<ComboTier | "">(existing?.tier ?? "");
  const [pendingDelete, setPendingDelete] = useState(false);

  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );

  const comboSlugs = useMemo(
    () => new Set(comboList.map((combo) => canonicalSlug(combo.name))),
    [comboList],
  );
  const aliasSlugs = useMemo(
    () => new Set((aliases.data ?? []).map((alias) => canonicalSlug(alias.alias))),
    [aliases.data],
  );
  const routers = useMemo(
    () => [...(models.data ?? [])].sort((a, b) => a.ref.localeCompare(b.ref)),
    [models.data],
  );

  const opened = {
    name: existing?.name ?? "",
    chain: existing?.models ?? [],
    strategy: existing ? strategyOf(existing) : ("fallback" as ComboStrategy),
    routerModel: existing?.router_model ?? "",
    tier: existing?.tier ?? ("" as ComboTier | ""),
  };
  const chainUnchanged =
    chain.length === opened.chain.length &&
    chain.every((model, index) => model === opened.chain[index]);
  const dirty =
    nameInput !== opened.name ||
    strategy !== opened.strategy ||
    routerModel !== opened.routerModel ||
    tier !== opened.tier ||
    !chainUnchanged;

  const invalidate = () => {
    void client.invalidateQueries({ queryKey: qk.combos });
    void client.invalidateQueries({ queryKey: qk.models });
    void client.invalidateQueries({ queryKey: qk.system });
  };

  const save = useMutation({
    mutationFn: () =>
      api.post<Combo>("/api/combos", {
        name: editing && existing ? existing.name : nameInput.trim(),
        models: chain.filter(Boolean),
        strategy,
        tier: tier === "" ? null : tier,
        ...(strategy === "smart" ? { router_model: routerModel } : {}),
      }),
    onSuccess: () => {
      invalidate();
      navigate("/combos");
    },
  });

  const remove = useMutation({
    mutationFn: (combo: string) =>
      api.del<{ deleted: boolean }>(`/api/combos?name=${encodeURIComponent(combo)}`),
    onSuccess: () => {
      invalidate();
      navigate("/combos");
    },
  });

  const problem = formProblem(nameInput, chain, strategy, routerModel);
  const canonical = canonicalSlug(nameInput.trim());
  const clash =
    editing || canonical === ""
      ? undefined
      : comboList.find((item) => canonicalSlug(item.name) === canonical);
  const nameError = clash
    ? `A combo named “${clash.name}” already exists. Edit that combo instead.`
    : undefined;
  const blocked = problem !== null || nameError !== undefined || save.isPending;
  const showProblem =
    problem !== null &&
    nameError === undefined &&
    (nameInput.trim() !== "" || chain.length > 0);

  const strategyMeta = strategyEntry(strategy);
  const tierMeta = tierEntry(tier === "" ? null : tier);
  const savedAs = editing && existing ? existing.name : canonical;
  const callValue = savedAs ? `combo:${savedAs}` : "combo:<name>";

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

  return (
    <>
      <Link
        to="/combos"
        className="mb-3 inline-flex items-center gap-1 rounded text-caption font-medium text-bgw-muted transition-colors hover:text-bgw-ink focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
      >
        <CaretLeft size={12} aria-hidden />
        All combos
      </Link>
      <PageHeader
        title={existing ? `Edit combo: ${existing.name}` : "New combo"}
        subtitle={
          existing
            ? "The name is the combo's key so existing clients keep working. Update its chain, strategy or tier."
            : "A named candidate chain your clients call like a model. Pick a strategy and order the targets to try."
        }
        actions={
          <>
            {dirty ? <span className="text-caption text-bgw-muted">Unsaved changes</span> : null}
            <Button
              variant="quiet"
              onClick={() => navigate("/combos")}
              disabled={save.isPending}
            >
              Cancel
            </Button>
            <Button
              variant="primary"
              type="submit"
              form="combo-form"
              disabled={blocked}
              loading={save.isPending}
              pendingLabel="Saving…"
            >
              Save combo
            </Button>
          </>
        }
      />

      {showProblem ? (
        <p
          role="alert"
          className="mb-4 rounded-xl border border-[var(--color-warn-line)] bg-[var(--color-warn-tint)] px-3 py-2 text-caption text-[var(--color-warn-ink)]"
        >
          {problem}
        </p>
      ) : null}
      {save.isError ? <ErrorNote error={save.error} className="mb-4" /> : null}

      <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-12">
        <form
          id="combo-form"
          className="flex min-w-0 flex-col gap-4 xl:col-span-7"
          onSubmit={(event) => {
            event.preventDefault();
            if (!blocked) save.mutate();
          }}
        >
          <section className="flex min-w-0 flex-col gap-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <div>
              <h2 className="text-body font-semibold text-bgw-ink">Identity</h2>
              <p className="mt-0.5 text-caption text-bgw-muted">
                What clients send and how the chain is labelled across the dashboard.
              </p>
            </div>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div className="sm:col-span-2">
                <Field
                  label="Name"
                  hint={
                    editing
                      ? "The name is the combo's key and cannot be changed here."
                      : "The model name clients send."
                  }
                  error={nameError}
                >
                  <Input
                    value={nameInput}
                    onChange={setNameInput}
                    placeholder="prod-chat"
                    ariaLabel="combo name"
                    autoFocus={!editing}
                    disabled={save.isPending}
                    readOnly={editing}
                    className={editing ? "bg-bgw-subtle text-bgw-muted" : undefined}
                  />
                  <NamePreviewHint name={editing ? "" : nameInput} />
                </Field>
              </div>
              <Field label="Tier" hint={tierMeta?.body}>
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
          </section>

          <section className="flex min-w-0 flex-col gap-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <div>
              <h2 className="text-body font-semibold text-bgw-ink">Strategy</h2>
              <p className="mt-0.5 text-caption text-bgw-muted">
                How the first candidate is chosen. The remaining order is always the fallback.
              </p>
            </div>
            <fieldset className="min-w-0">
              <legend className="sr-only">Strategy</legend>
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                {STRATEGIES.map((entry) => {
                  const active = strategy === entry.id;
                  return (
                    <button
                      key={entry.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => setStrategy(entry.id)}
                      disabled={save.isPending}
                      className={cx(
                        "flex min-w-0 flex-col gap-1 rounded-xl border p-3 text-left transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)] disabled:cursor-not-allowed disabled:opacity-60",
                        active
                          ? "border-bgw-primary bg-bgw-primary-soft"
                          : "border-bgw-border bg-bgw-elevated hover:border-bgw-strong",
                      )}
                    >
                      <span
                        className={cx(
                          "text-caption font-semibold",
                          active ? "text-bgw-primary" : "text-bgw-ink",
                        )}
                      >
                        {entry.label}
                      </span>
                      <span className="text-caption leading-relaxed text-bgw-muted">
                        {entry.body}
                      </span>
                    </button>
                  );
                })}
              </div>
            </fieldset>
            {strategy === "smart" ? (
              <div className="flex min-w-0 flex-col gap-2 rounded-xl border border-bgw-border bg-bgw-elevated p-3">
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
                <p className="text-caption leading-relaxed text-bgw-amber">
                  Costs one extra model call per request (latency plus tokens). If the router
                  fails or returns nothing usable, the first candidate in the chain is used.
                </p>
              </div>
            ) : null}
          </section>

          <section className="flex min-w-0 flex-col gap-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <div className="flex flex-wrap items-end justify-between gap-2">
              <div>
                <h2 className="text-body font-semibold text-bgw-ink">Ordered chain</h2>
                <p className="mt-0.5 text-caption text-bgw-muted">
                  The first target is tried first. Drag rows or use the arrows to change priority.
                </p>
              </div>
              <span className="font-mono text-caption tabular-nums text-bgw-muted">
                {chain.length} candidate{chain.length === 1 ? "" : "s"}
              </span>
            </div>
            {chain.length === 0 ? (
              <div className="rounded-xl border border-dashed border-bgw-border bg-bgw-elevated/50 px-3 py-5 text-center text-caption text-bgw-muted">
                Add provider models, nested combos, aliases, or free pool targets below.
              </div>
            ) : (
              <DndContext
                sensors={sensors}
                collisionDetection={closestCenter}
                modifiers={[restrictToVerticalAxis]}
                onDragEnd={onDragEnd}
              >
                <SortableContext items={chain} strategy={verticalListSortingStrategy}>
                  <ul className="flex flex-col gap-2">
                    {chain.map((ref, index) => (
                      <ChainRow
                        key={ref}
                        modelRef={ref}
                        index={index}
                        total={chain.length}
                        classification={classifyTarget(ref, comboSlugs, aliasSlugs)}
                        disabled={save.isPending}
                        onMove={(delta) => moveModel(index, delta)}
                        onRemove={() => toggleModel(ref)}
                      />
                    ))}
                  </ul>
                </SortableContext>
              </DndContext>
            )}
            <TargetPicker
              mode="multi"
              selected={chain}
              onSelect={toggleModel}
              models={models.data ?? []}
              combos={comboList}
              aliases={aliases.data ?? []}
              freeModels={freeMode.data?.models ?? []}
              excludeCombo={editing && existing ? existing.name : nameInput}
              triggerLabel="Add target"
              defaultOpen={chain.length === 0}
              disabled={save.isPending}
            />
          </section>

          {editing && existing ? (
            <section className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--color-neg-line)] bg-bgw-surface p-5">
              <div className="min-w-0">
                <h2 className="text-body font-semibold text-bgw-ink">Delete this combo</h2>
                <p className="mt-0.5 max-w-lg text-caption text-bgw-muted">
                  The name stops resolving. Requests still sending it fail until clients switch
                  to another model.
                </p>
              </div>
              <Button
                variant="danger"
                onClick={() => setPendingDelete(true)}
                disabled={save.isPending || remove.isPending}
              >
                Delete combo
              </Button>
            </section>
          ) : null}
        </form>

        <div className="flex min-w-0 flex-col gap-4 xl:sticky xl:top-4 xl:col-span-5">
          <section className="flex min-w-0 flex-col gap-3 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <div>
              <h2 className="text-body font-semibold text-bgw-ink">Call this combo</h2>
              <p className="mt-0.5 text-caption text-bgw-muted">
                Send this as the model name. The bare name works too when no model uses it.
              </p>
            </div>
            <div className="flex min-w-0 items-center justify-between gap-2 rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2">
              <code className="min-w-0 truncate font-mono text-caption text-bgw-ink" title={callValue}>
                {callValue}
              </code>
              <CopyButton
                value={callValue}
                label="Copy"
                disabled={savedAs === ""}
                className="h-6 px-2 text-caption"
              />
            </div>
            <dl className="grid grid-cols-2 gap-x-3 gap-y-2 text-caption">
              <div className="min-w-0">
                <dt className="text-bgw-muted">Strategy</dt>
                <dd className="mt-0.5 truncate text-bgw-ink">{strategyMeta.label}</dd>
              </div>
              <div className="min-w-0">
                <dt className="text-bgw-muted">Tier</dt>
                <dd className="mt-0.5 truncate text-bgw-ink">{tierMeta?.label ?? "not set"}</dd>
              </div>
              <div className="min-w-0">
                <dt className="text-bgw-muted">Candidates</dt>
                <dd className="mt-0.5 font-mono tabular-nums text-bgw-ink">{chain.length}</dd>
              </div>
              <div className="min-w-0">
                <dt className="text-bgw-muted">Saved as</dt>
                <dd className="mt-0.5 truncate font-mono text-bgw-ink" title={savedAs}>
                  {savedAs || "—"}
                </dd>
              </div>
            </dl>
          </section>

          <RoutePreview
            targets={chain}
            emptyMessage="Add targets to the chain to preview the resolved multi-hop route."
            className="rounded-2xl border border-bgw-border"
          />
        </div>
      </div>

      <ConfirmDialog
        open={pendingDelete}
        title="Delete combo"
        message={
          <>
            The {strategyMeta.noun} <span className="font-mono">{existing?.name}</span> stops
            existing. Requests naming it fail until they use another model.
          </>
        }
        confirmLabel="Delete combo"
        busy={remove.isPending}
        error={remove.error}
        onConfirm={() => {
          if (existing) remove.mutate(existing.name);
        }}
        onClose={() => {
          if (!remove.isPending) {
            remove.reset();
            setPendingDelete(false);
          }
        }}
      />
    </>
  );
}
