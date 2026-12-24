import { useMemo, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { CaretLeftIcon, CheckIcon } from "@phosphor-icons/react";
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
import { Tile, TileGrid } from "../../components/molecules/Tile";
import {
  Button,
  ConfirmDialog,
  CopyIconButton,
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
import { ComboName } from "./combo-name";
import { ChainRow } from "./chain-row";
import { listingsByRef } from "./listing";
import {
  NamePreviewHint,
  QUIET_LINK,
  STRATEGIES,
  TIERS,
  formProblem,
  strategyOf,
  tierEntry,
} from "./shared";

const BACK_LINK =
  "mb-3 inline-flex items-center gap-1 rounded-lg px-1 text-small font-medium text-muted transition-colors hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)] max-sm:min-h-11";

const ORDER_NOTE: Record<ComboStrategy, string> = {
  fallback: "The first target is tried first. Drag a row, or use the arrows, to change the order.",
  round_robin:
    "Each request starts at a different target; drag a row, or use the arrows, to set the rotation order.",
  smart:
    "The router model picks one target; the rest stay in this order as the fallback. Drag a row to reorder them.",
};

const STRATEGY_CHOICE =
  "flex min-w-0 items-start gap-2.5 rounded-xl bg-surface-2 p-3 text-left transition-colors hover:bg-surface-3 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)] disabled:cursor-not-allowed disabled:opacity-60";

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
        <Link to="/combos" className={BACK_LINK}>
          <CaretLeftIcon size={12} aria-hidden />
          All combos
        </Link>
        <PageHeader title="Combo not found" subtitle={`No combo is named “${paramName ?? ""}”.`} />
        <TileGrid>
          <Tile>
            <p className="text-body text-muted">
              It may have been deleted. Pick an existing combo from the list or create a new one.
            </p>
            <Link to="/combos" className={cx(QUIET_LINK, "mt-3 self-start")}>
              Back to combos
            </Link>
          </Tile>
        </TileGrid>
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
  const listings = useMemo(() => listingsByRef(existing), [existing]);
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
    problem !== null && nameError === undefined && (nameInput.trim() !== "" || chain.length > 0);

  const tierMeta = tierEntry(tier === "" ? null : tier);
  const reference = editing && existing ? existing.reference ?? existing.name : canonical;
  const groupsPrefix = reference.includes("/");

  const saveOffReason = save.isPending
    ? null
    : nameError !== undefined
      ? "the name is already taken by another combo"
      : problem !== null
        ? problem.replace(/\.$/, "").replace(/^./, (first) => first.toLowerCase())
        : null;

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
      <Link to="/combos" className={BACK_LINK}>
        <CaretLeftIcon size={12} aria-hidden />
        All combos
      </Link>
      <PageHeader
        title={existing ? `Edit combo: ${existing.name}` : "New combo"}
        subtitle={
          existing
            ? "Clients already send this name. Change its targets, their order, or its cost label."
            : "A named list of models your clients call like a model name. Add targets, then choose which one goes first."
        }
        actions={
          <div className="flex flex-wrap items-center gap-2">
            {dirty ? <span className="text-small text-muted">Unsaved changes</span> : null}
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
          </div>
        }
      />

      {saveOffReason !== null && !showProblem ? (
        <p className="mb-3 text-small text-muted">Save is off — {saveOffReason}.</p>
      ) : null}
      {showProblem ? (
        <p
          role="alert"
          className="mb-4 rounded-xl bg-[var(--color-warn-tint)] px-3 py-2 text-small text-[var(--color-warn-ink)]"
        >
          {problem}
        </p>
      ) : null}
      {save.isError ? <ErrorNote error={save.error} className="mb-4" /> : null}

      <form
        id="combo-form"
        onSubmit={(event) => {
          event.preventDefault();
          if (!blocked) save.mutate();
        }}
      >
        <TileGrid>
          <Tile title="Name and cost" span="col-span-12 min-[1180px]:col-span-8">
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-[minmax(0,1fr)_11rem]">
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
                  size="lg"
                  mono
                  autoFocus={!editing}
                  disabled={save.isPending}
                  readOnly={editing}
                  className={editing ? "bg-surface-2 text-muted" : undefined}
                />
                <NamePreviewHint name={editing ? "" : nameInput} />
              </Field>
              <Field
                label="Cost"
                hint={tierMeta?.body ?? "No cost label: clients see none."}
              >
                <Select
                  ariaLabel="combo tier"
                  value={tier}
                  onChange={(next) => setTier(next as ComboTier | "")}
                  disabled={save.isPending}
                  className="min-h-11"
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
          </Tile>

          <Tile
            title="Clients send"
            aside={editing && groupsPrefix ? "group prefix included" : undefined}
            span="col-span-12 min-[1180px]:col-span-4"
          >
            <div className="flex min-w-0 items-center gap-2 rounded-xl bg-surface-2 px-3 py-2">
              <ComboName
                reference={editing ? reference : undefined}
                name={reference === "" ? "your-combo-name" : reference}
                className={cx(
                  "min-w-0 flex-1 font-mono text-body",
                  reference === "" && "text-muted",
                )}
              />
              <CopyIconButton
                value={reference}
                label={`Copy ${reference}`}
                className="max-sm:size-11"
              />
            </div>
            {editing ? (
              <p className="mt-2 text-small text-muted">
                {groupsPrefix
                  ? "The group prefix is set on the Presets page and stays with the name."
                  : "No group prefix: this combo sits in no group, so the bare name is enough."}
              </p>
            ) : (
              <p className="mt-2 text-small text-muted">
                Put it in a group on the{" "}
                <Link
                  to="/routing/presets"
                  className="font-medium text-accent-text underline-offset-2 hover:underline"
                >
                  Presets page
                </Link>{" "}
                and clients send the group prefix too, like main/
                {reference === "" ? "your-combo-name" : reference}.
              </p>
            )}
          </Tile>

          <Tile
            title="Models, in order"
            aside={
              <span className="tabular-nums">
                {chain.length} {chain.length === 1 ? "target" : "targets"}
              </span>
            }
            span="col-span-12 min-[1180px]:col-span-8"
          >
            <p className="mb-3 text-small text-muted">{ORDER_NOTE[strategy]}</p>
            {chain.length === 0 ? (
              <p className="rounded-xl bg-surface-2 px-3 py-6 text-center text-small text-muted">
                No targets yet. Add a model, a nested combo, an alias, or the free pool below.
              </p>
            ) : (
              <DndContext
                sensors={sensors}
                collisionDetection={closestCenter}
                modifiers={[restrictToVerticalAxis]}
                onDragEnd={onDragEnd}
              >
                <SortableContext items={chain} strategy={verticalListSortingStrategy}>
                  <ul className="flex flex-col gap-1.5">
                    {chain.map((ref, index) => (
                      <ChainRow
                        key={ref}
                        modelRef={ref}
                        index={index}
                        total={chain.length}
                        classification={classifyTarget(ref, comboSlugs, aliasSlugs)}
                        listing={listings.get(ref)}
                        disabled={save.isPending}
                        onMove={(delta) => moveModel(index, delta)}
                        onRemove={() => toggleModel(ref)}
                      />
                    ))}
                  </ul>
                </SortableContext>
              </DndContext>
            )}
            <div className="mt-3">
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
            </div>
          </Tile>

          <Tile title="Who goes first" span="col-span-12 min-[1180px]:col-span-4">
            <fieldset className="min-w-0">
              <legend className="sr-only">How the first model is chosen</legend>
              <div className="flex flex-col gap-1.5">
                {STRATEGIES.map((entry) => {
                  const active = strategy === entry.id;
                  return (
                    <button
                      key={entry.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => setStrategy(entry.id)}
                      disabled={save.isPending}
                      className={cx(STRATEGY_CHOICE, active && "bg-surface-3")}
                    >
                      <span className="mt-0.5 grid size-5 shrink-0 place-items-center rounded-full bg-surface">
                        {active ? <CheckIcon size={12} weight="bold" aria-hidden /> : null}
                      </span>
                      <span className="min-w-0">
                        <span className="block text-body font-semibold text-fg">{entry.label}</span>
                        <span className="block text-small leading-relaxed text-muted">
                          {entry.body}
                        </span>
                      </span>
                    </button>
                  );
                })}
              </div>
            </fieldset>
            {strategy === "smart" ? (
              <div className="mt-3 flex flex-col gap-2">
                <Field label="Router model" hint="The model that picks the first target.">
                  <Select
                    ariaLabel="router model"
                    value={routerModel}
                    onChange={setRouterModel}
                    disabled={save.isPending}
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
                <p className="text-small leading-relaxed text-[var(--color-warn-ink)]">
                  Costs one extra model call per request (latency plus tokens). If the router
                  fails or returns nothing usable, the first target answers instead.
                </p>
              </div>
            ) : null}
          </Tile>

          <RoutePreview
            targets={chain}
            listings={listings}
            emptyMessage="Add targets to see how a request is answered."
            className="min-[1180px]:col-span-8"
          />

          {editing && existing ? (
            <Tile title="Delete this combo" span="col-span-12 min-[1180px]:col-span-4">
              <p className="text-small text-muted">
                The name stops resolving. Requests still sending it fail until clients switch to
                another model.
              </p>
              <Button
                variant="danger"
                onClick={() => setPendingDelete(true)}
                disabled={save.isPending || remove.isPending}
                className="mt-3 self-start"
              >
                Delete combo
              </Button>
            </Tile>
          ) : null}
        </TileGrid>
      </form>

      <ConfirmDialog
        open={pendingDelete}
        title="Delete combo"
        message={
          <>
            Requests sending <span className="font-mono">{reference || existing?.name}</span> fail
            until they use another model.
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
