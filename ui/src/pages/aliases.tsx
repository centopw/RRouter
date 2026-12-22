import { QueryContent } from "../components/query-content";
import { useEffect, useMemo, useRef, useState } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { PencilSimple, Plus, Trash } from "@phosphor-icons/react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  Button,
  ConfirmDialog,
  ErrorNote,
  Field,
  Input,
  Modal,
  PageHeader,
  cx,
} from "../components/ui";
import { IconButton } from "../components/atoms";
import { DataTable, type Column } from "../components/table";
import { RoutePreview } from "../components/route-preview";
import { TargetPicker, classifyTarget } from "../components/target-picker";
import { qk, useAliases, useCombos, useFreeMode, useModels } from "../lib/queries";
import { api, type Alias } from "../lib/api";
import { canonicalSlug, normalisedPreview } from "../lib/model-name";

export default function Aliases() {
  const aliases = useAliases();
  const combos = useCombos();
  const models = useModels();
  const freeMode = useFreeMode();
  const client = useQueryClient();
  const [params, setParams] = useSearchParams();
  const formRef = useRef<HTMLFormElement>(null);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [name, setName] = useState("");
  const [target, setTarget] = useState("");
  const [pending, setPending] = useState<{ alias: string } | null>(null);
  const [editing, setEditing] = useState(false);
  const [opened, setOpened] = useState<{ name: string; target: string }>({
    name: "",
    target: "",
  });

  const invalidate = () => {
    void client.invalidateQueries({ queryKey: qk.aliases });
    void client.invalidateQueries({ queryKey: qk.models });
    void client.invalidateQueries({ queryKey: qk.system });
  };

  const reset = () => {
    setName("");
    setTarget("");
    setEditing(false);
    setOpened({ name: "", target: "" });
    setDrawerOpen(false);
  };

  const openCreate = () => {
    setName("");
    setTarget("");
    setEditing(false);
    setOpened({ name: "", target: "" });
    save.reset();
    setDrawerOpen(true);
  };

  const openEdit = (row: Alias) => {
    setName(row.alias);
    setTarget(row.target);
    setEditing(true);
    setOpened({ name: row.alias, target: row.target });
    save.reset();
    setDrawerOpen(true);
  };

  const editParam = params.get("edit");
  useEffect(() => {
    if (!editParam || !aliases.data) return;
    const match = aliases.data.find((item) => item.alias === editParam);
    if (match) openEdit(match);
    const next = new URLSearchParams(params);
    next.delete("edit");
    setParams(next, { replace: true });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editParam, aliases.data]);

  const save = useMutation({
    mutationFn: () =>
      api.post<Alias>("/api/aliases", {
        alias: editing ? opened.name : name.trim(),
        target,
      }),
    onSuccess: () => {
      reset();
      invalidate();
    },
  });

  const remove = useMutation({
    mutationFn: (alias: string) => api.del<{ deleted: boolean }>(`/api/aliases?alias=${encodeURIComponent(alias)}`),
    onSuccess: invalidate,
  });

  const aliasList = aliases.data ?? [];
  const comboList = combos.data ?? [];
  const comboSlugs = useMemo(
    () => new Set(comboList.map((combo) => canonicalSlug(combo.name))),
    [comboList],
  );
  const aliasSlugs = useMemo(
    () => new Set(aliasList.map((row) => canonicalSlug(row.alias))),
    [aliasList],
  );
  const targetInfo = target.trim() ? classifyTarget(target, comboSlugs, aliasSlugs) : null;
  const dirty = name !== opened.name || target !== opened.target;
  const canonical = canonicalSlug(name.trim());
  const clash =
    editing || canonical === ""
      ? undefined
      : aliasList.find((item) => canonicalSlug(item.alias) === canonical);
  const aliasStats = (() => {
    const providers = new Set(aliasList.map((row) => row.target.split("/")[0] ?? row.target));
    const targets = new Map<string, number>();
    for (const row of aliasList) targets.set(row.target, (targets.get(row.target) ?? 0) + 1);
    const shared = [...targets.values()].filter((count) => count > 1).length;
    return { providers: providers.size, shared };
  })();

  const nameError = clash
    ? `An alias named “${clash.alias}” already exists. Edit it to change its target.`
    : undefined;
  const namesPending = aliases.data === undefined;
  const namesFailed = namesPending && aliases.isError;
  const namesChecking = namesPending && !namesFailed;
  const blocked =
    nameError !== undefined || namesPending || !name.trim() || !target || save.isPending;

  const columns: Array<Column<Alias>> = [
    { key: "alias", title: "Alias", render: (r) => <span className="font-mono text-small">{r.alias}</span> },
    {
      key: "target",
      title: "Target",
      render: (r) => <span className="font-mono text-small text-bgw-muted">{r.target}</span>,
    },
    {
      key: "actions",
      title: "Actions",
      srOnlyTitle: true,
      align: "right",
      width: "14rem",
      render: (r) => (
        <span className="flex items-center justify-end gap-1">
          <Link
            to={`/playground/chat?model=${encodeURIComponent(r.alias)}`}
            className="inline-flex h-8 shrink-0 items-center whitespace-nowrap rounded-full border border-line bg-surface px-2.5 text-caption font-medium text-fg transition-colors hover:border-line-strong hover:bg-surface-3 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text"
          >
            Test in Playground →
          </Link>
          <IconButton label={`Edit alias ${r.alias}`} onClick={() => openEdit(r)}>
            <PencilSimple size={15} aria-hidden />
          </IconButton>
          <IconButton
            label={`Delete alias ${r.alias}`}
            onClick={() => setPending({ alias: r.alias })}
            className="hover:bg-[var(--color-neg-tint)] hover:text-[var(--color-neg-ink)]"
          >
            <Trash size={15} aria-hidden />
          </IconButton>
        </span>
      ),
    },
  ];

  return (
    <>
      <PageHeader
        title="Aliases"
        subtitle="A stable name clients can call. Point it at any model this gateway serves."
        actions={
          <Button variant="primary" onClick={openCreate}>
            <Plus size={15} aria-hidden />
            Create alias
          </Button>
        }
      />

      <div className="mb-6 grid grid-cols-1 gap-4 sm:grid-cols-3">
        <section className="flex flex-col justify-between gap-1 rounded-2xl border border-bgw-border bg-bgw-surface p-4">
          <span className="text-caption text-bgw-muted">Aliases</span>
          <span className="font-mono text-2xl font-bold tabular-nums text-bgw-ink">{aliasList.length}</span>
          <span className="text-caption text-bgw-muted">Stable client-facing ids</span>
        </section>
        <section className="flex flex-col justify-between gap-1 rounded-2xl border border-bgw-border bg-bgw-surface p-4">
          <span className="text-caption text-bgw-muted">Providers</span>
          <span className="font-mono text-2xl font-bold tabular-nums text-bgw-sage">
            {aliasStats.providers}
          </span>
          <span className="text-caption text-bgw-muted">Reached through aliases</span>
        </section>
        <section className="flex flex-col justify-between gap-1 rounded-2xl border border-bgw-border bg-bgw-surface p-4">
          <span className="text-caption text-bgw-muted">Shared targets</span>
          <span className="font-mono text-2xl font-bold tabular-nums text-bgw-ink">
            {aliasStats.shared}
          </span>
          <span className="text-caption text-bgw-muted">
            {aliasStats.shared > 0 ? "Several aliases point here" : "Every alias is distinct"}
          </span>
        </section>
      </div>

      <Modal
        open={drawerOpen}
        onClose={() => {
          if (!save.isPending) reset();
        }}
        dirty={dirty}
        title={editing ? `Edit alias: ${name}` : "Create alias"}
        variant="dialog"
        width="xl"
        bodyClassName="p-0"
        footer={({ requestClose }) => (
          <>
            <Button variant="quiet" onClick={requestClose} disabled={save.isPending}>
              Cancel
            </Button>
            <Button
              variant="primary"
              onClick={() => formRef.current?.requestSubmit()}
              disabled={blocked}
            >
              {save.isPending ? "Saving…" : editing ? "Save alias" : "Save alias"}
            </Button>
          </>
        )}
      >
        <div className="grid min-h-0 grid-cols-1 lg:grid-cols-12">
          <form
            ref={formRef}
            className="flex min-w-0 flex-col gap-4 p-5 min-[560px]:p-6 lg:col-span-7"
            onSubmit={(e) => {
              e.preventDefault();
              if (!blocked) save.mutate();
            }}
          >
            {namesFailed ? (
              <ErrorNote
                title="Could not load existing aliases to check names"
                error={aliases.error}
                onRetry={() => void aliases.refetch()}
              />
            ) : null}
            <Field
              label="Alias"
              hint={
                editing
                  ? "The name is the alias's key. To rename it, delete this alias and create the new one."
                  : namesChecking
                    ? "Checking the saved aliases for this name…"
                    : "The name clients send"
              }
              error={nameError}
            >
              <Input
                value={name}
                onChange={setName}
                placeholder="fast"
                ariaLabel="alias name"
                autoFocus
                disabled={save.isPending}
                readOnly={editing}
                className={editing ? "bg-surface-2 text-muted" : undefined}
              />
              <NamePreviewHint name={editing ? "" : name} />
            </Field>

            <Field
              label="Target"
              hint="Point at a provider model, combo, another alias, or free pool reference."
            >
              <div className="flex items-center gap-2">
                <div className="min-w-0 flex-1">
                  <Input
                    value={target}
                    onChange={setTarget}
                    placeholder="anthropic/claude-sonnet-4, combo:prod-chat, or free"
                    ariaLabel="alias target model"
                    disabled={save.isPending}
                  />
                </div>
                {targetInfo ? (
                  <span
                    className={cx(
                      "shrink-0 rounded-md px-2 py-1 font-mono text-caption font-medium",
                      targetInfo.kind === "free"
                        ? "bg-bgw-sage-soft text-bgw-sage"
                        : "border border-bgw-border bg-bgw-elevated text-bgw-muted",
                    )}
                  >
                    {targetInfo.label}
                  </span>
                ) : null}
              </div>
            </Field>

            <TargetPicker
              mode="single"
              selected={target.trim() ? [target.trim()] : []}
              onSelect={setTarget}
              models={models.data ?? []}
              combos={comboList}
              aliases={aliasList}
              freeModels={freeMode.data?.models ?? []}
              excludeAlias={editing ? opened.name : name}
              triggerLabel="Browse targets"
              defaultOpen={true}
              disabled={save.isPending}
            />

            {save.isError ? <ErrorNote error={save.error} /> : null}
          </form>

          <RoutePreview
            targets={target.trim() ? [target.trim()] : []}
            emptyMessage="Choose a target on the left to preview the resolved multi-hop route."
            className="border-t border-bgw-border lg:col-span-5 lg:border-t-0 lg:border-l"
          />
        </div>
      </Modal>

      <QueryContent query={aliases} label="aliases">
        <div className="overflow-hidden rounded-2xl border border-bgw-border bg-bgw-surface">
          <div className="flex flex-wrap items-center justify-between gap-3 border-b border-bgw-border px-5 py-4">
            <h2 className="text-body font-bold text-bgw-ink">Saved aliases</h2>
            <span className="font-mono text-caption tabular-nums text-bgw-muted">
              {aliasList.length} total
            </span>
          </div>
          <ConfirmDialog
            open={pending !== null}
            title="Delete alias"
            message={
              <>
                Clients calling <span className="font-mono">{pending?.alias}</span> will get a
                model-not-found error until they use another name.
              </>
            }
            confirmLabel="Delete alias"
            busy={remove.isPending}
            error={remove.error}
            onConfirm={() => {
              if (pending) {
                remove.mutate(pending.alias, { onSuccess: () => setPending(null) });
              }
            }}
            onClose={() => {
              if (!remove.isPending) {
                remove.reset();
                setPending(null);
              }
            }}
          />

          <DataTable
            columns={columns}
            rows={aliases.data}
            rowKey={(r) => r.alias}
            tableLayout="fixed"
            stickyRight="actions"
            empty={
              <div className="flex flex-col items-center gap-2">
                <span>No aliases. Clients can still call provider/model directly.</span>
                <Button variant="primary" onClick={openCreate}>
                  <Plus size={15} aria-hidden />
                  Create alias
                </Button>
              </div>
            }
          />
        </div>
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
