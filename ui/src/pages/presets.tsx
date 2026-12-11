import { QueryContent } from "../components/query-content";
import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { ArrowSquareOut, Copy, Plus, Star, Trash } from "@phosphor-icons/react";
import { Badge, Button, EmptyState, ErrorNote, Modal, PageHeader } from "../components/ui";
import { IconButton } from "../components/atoms";
import { when } from "../lib/format";
import { useModelProviders, usePresetIndex, usePresetLayout } from "../lib/queries";
import { groupsOf } from "../lib/layout-draft";
import type { LayoutItem, ModelProvider } from "../lib/api";
import {
  PresetDefaultDialog,
  PresetDeleteDialog,
  PresetFormModal,
  sortPresets,
  usePresetCrud,
} from "./models/preset-header";

const quietLink =
  "inline-flex h-7 shrink-0 items-center justify-center gap-1 whitespace-nowrap rounded-lg border border-bgw-border bg-bgw-elevated px-2.5 text-xs font-medium text-bgw-ink transition-colors hover:bg-bgw-subtle focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text";

const primaryLink =
  "inline-flex h-8 shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-lg border border-transparent bg-accent px-3.5 text-xs font-semibold text-[var(--color-accent-ink)] transition-colors hover:bg-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text";

type GroupRow = {
  id: string;
  name: string;
  kind: "provider" | "custom";
  provider?: string;
  visible: boolean;
  shown: number;
  total: number;
  access?: string;
  implicit: boolean;
};

function groupCounts(
  items: LayoutItem[],
  explicitIds: Set<string>,
  providerGroup: Map<string, string>,
): Map<string, { shown: number; total: number }> {
  const counts = new Map<string, { shown: number; total: number }>();
  for (const item of items) {
    const key =
      item.group && explicitIds.has(item.group)
        ? item.group
        : (providerGroup.get(item.provider) ?? `provider:${item.provider}`);
    const entry = counts.get(key) ?? { shown: 0, total: 0 };
    entry.total += 1;
    if (item.visible) entry.shown += 1;
    counts.set(key, entry);
  }
  return counts;
}

function accessText(access: { teams?: string[]; keys?: string[]; users?: string[] }): string {
  const parts: string[] = [];
  if (access.teams?.length) parts.push(`${access.teams.length} team${access.teams.length === 1 ? "" : "s"}`);
  if (access.keys?.length) parts.push(`${access.keys.length} key${access.keys.length === 1 ? "" : "s"}`);
  if (access.users?.length) parts.push(`${access.users.length} user${access.users.length === 1 ? "" : "s"}`);
  return parts.length > 0 ? parts.join(" · ") : "restricted";
}

export default function Presets() {
  const presets = usePresetIndex();
  const providers = useModelProviders();

  const [selectedId, setSelectedId] = useState<string | null>(null);
  const crud = usePresetCrud({
    onDeleted: (deletedId) => {
      if (selectedId === deletedId) setSelectedId(null);
    },
  });

  const layout = usePresetLayout(selectedId);

  const rows = useMemo(() => sortPresets(presets.data?.data ?? []), [presets.data]);
  const presetStats = useMemo(() => {
    const entries = rows.reduce((sum, preset) => sum + preset.entry_count, 0);
    const visible = rows.reduce((sum, preset) => sum + preset.visible_count, 0);
    const defaultId = presets.data?.default_id ?? null;
    const defaultName = rows.find((preset) => preset.id === defaultId)?.name ?? null;
    return { entries, visible, defaultName };
  }, [rows, presets.data]);
  const selected = rows.find((preset) => preset.id === selectedId) ?? null;
  const providerName = useMemo(
    () => new Map((providers.data ?? []).map((p: ModelProvider) => [p.id, p.display] as const)),
    [providers.data],
  );

  const groups: GroupRow[] = useMemo(() => {
    const document = layout.data?.layout;
    if (!document) return [];
    const explicit = groupsOf(document);
    const explicitIds = new Set(explicit.map((group) => group.id));
    const providerGroup = new Map(
      explicit.flatMap((group) => (group.provider ? [[group.provider, group.id] as const] : [])),
    );
    const counts = groupCounts(document.items, explicitIds, providerGroup);
    const out: GroupRow[] = explicit.map((group) => {
      const count = counts.get(group.id) ?? { shown: 0, total: 0 };
      return {
        id: group.id,
        name: group.name,
        kind: group.provider ? "provider" : "custom",
        ...(group.provider ? { provider: group.provider } : {}),
        visible: group.visible,
        shown: count.shown,
        total: count.total,
        access: group.access ? accessText(group.access) : "",
        implicit: false,
      };
    });
    const seen = new Set(out.map((group) => group.id));
    for (const item of document.items) {
      if (item.group && explicitIds.has(item.group)) continue;
      const id = providerGroup.get(item.provider) ?? `provider:${item.provider}`;
      if (seen.has(id)) continue;
      seen.add(id);
      const count = counts.get(id) ?? { shown: 0, total: 0 };
      out.push({
        id,
        name: providerName.get(item.provider) ?? item.provider,
        kind: "provider",
        provider: item.provider,
        visible: true,
        shown: count.shown,
        total: count.total,
        implicit: true,
      });
    }
    return out;
  }, [layout.data, providerName]);

  const document = layout.data?.layout;
  const visibleItems = document?.items.filter((item) => item.visible).length ?? 0;
  const totalItems = document?.items.length ?? 0;

  return (
    <>
      <PageHeader
        title="Presets"
        subtitle="A preset is a routing plan: which models appear, in what order, and in which groups. Models is the editor; this page owns the lifecycle."
        actions={
          <Button variant="primary" arrow={false} onClick={() => crud.openForm({ kind: "create" })}>
            <Plus size={15} aria-hidden />
            New preset
          </Button>
        }
      />

      <div className="mb-6 grid grid-cols-1 gap-4 sm:grid-cols-3">
        <section className="flex flex-col justify-between gap-1 rounded-2xl border border-bgw-border bg-bgw-surface p-4">
          <span className="text-xs text-bgw-muted">Model presets</span>
          <span className="font-mono text-2xl font-bold tabular-nums text-bgw-ink">{rows.length}</span>
          <span className="text-[11px] text-bgw-muted">
            {presetStats.entries.toLocaleString()} stored entries
          </span>
        </section>
        <section className="flex flex-col justify-between gap-1 rounded-2xl border border-bgw-border bg-bgw-surface p-4">
          <span className="text-xs text-bgw-muted">Visible models</span>
          <span className="font-mono text-2xl font-bold tabular-nums text-bgw-sage">
            {presetStats.visible.toLocaleString()}
          </span>
          <span className="text-[11px] text-bgw-muted">Listed by /v1/models</span>
        </section>
        <section className="flex flex-col justify-between gap-1 rounded-2xl border border-bgw-border bg-bgw-surface p-4">
          <span className="text-xs text-bgw-muted">Default preset</span>
          <span className="truncate text-lg font-bold text-bgw-ink" title={presetStats.defaultName ?? undefined}>
            {presetStats.defaultName ?? "None"}
          </span>
          <span className="text-[11px] text-bgw-muted">Applied to new requests</span>
        </section>
      </div>

      {crud.defaultError ? (
        <div className="mb-4">
          <ErrorNote error={crud.defaultError} />
        </div>
      ) : null}

      <QueryContent query={presets} label="presets">
        {rows.length === 0 ? (
          <div className="flex flex-col items-center gap-3 rounded-2xl border border-bgw-border bg-bgw-surface p-10 text-center">
            <p className="text-sm text-bgw-muted">No presets yet. Create one to start a routing plan.</p>
            <Button variant="primary" arrow={false} onClick={() => crud.openForm({ kind: "create" })}>
              <Plus size={15} aria-hidden />
              New preset
            </Button>
          </div>
        ) : (
          <div className="grid grid-cols-1 items-stretch gap-4 lg:grid-cols-2">
            {rows.map((preset) => {
              const active = presets.data?.active_id === preset.id;
              const hidden = Math.max(0, preset.entry_count - preset.visible_count);
              return (
                <article
                  key={preset.id}
                  className="flex flex-col justify-between gap-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5"
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <h2 className="min-w-0 truncate text-sm font-bold text-bgw-ink">
                          <button
                            type="button"
                            onClick={() => setSelectedId(preset.id)}
                            title="Show this preset's read-only layout"
                            className="max-w-full truncate text-left hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text"
                          >
                            {preset.name}
                          </button>
                        </h2>
                        {preset.is_default ? (
                          <span className="rounded bg-bgw-sage-soft px-2 py-0.5 font-mono text-[10px] font-semibold text-bgw-sage">
                            DEFAULT
                          </span>
                        ) : null}
                        {active ? (
                          <span className="rounded bg-bgw-primary-soft px-2 py-0.5 font-mono text-[10px] font-semibold text-bgw-primary">
                            ACTIVE
                          </span>
                        ) : null}
                      </div>
                      <p
                        className="mt-0.5 max-w-full truncate font-mono text-[11px] text-bgw-muted"
                        title={preset.description ?? undefined}
                      >
                        {preset.description ?? `scope ${preset.scope} · revision ${preset.revision}`}
                      </p>
                    </div>
                    <span className="shrink-0 font-mono text-xs tabular-nums text-bgw-muted">
                      {preset.visible_count}/{preset.entry_count} models
                    </span>
                  </div>

                  <div className="flex flex-col gap-1.5 rounded-xl border border-bgw-border bg-bgw-elevated p-3 font-mono text-xs">
                    <div className="flex items-center justify-between gap-2">
                      <span className="truncate font-semibold text-bgw-ink">
                        1. {preset.visible_count} visible model{preset.visible_count === 1 ? "" : "s"}
                      </span>
                      <span className="shrink-0 text-[11px] text-bgw-sage">/v1/models</span>
                    </div>
                    <div className="flex items-center justify-between gap-2 text-bgw-muted">
                      <span className="truncate">
                        2. {preset.entry_count} stored entr{preset.entry_count === 1 ? "y" : "ies"}
                      </span>
                      <span className="shrink-0 text-[11px]">{hidden} hidden</span>
                    </div>
                    <div className="flex items-center justify-between gap-2 text-bgw-muted">
                      <span className="truncate">3. revision {preset.revision}</span>
                      <span className="shrink-0 text-[11px]">{preset.scope}</span>
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center justify-between gap-2 border-t border-bgw-border pt-2">
                    <span className="font-mono text-[11px] tabular-nums text-bgw-muted">
                      updated {when(preset.updated_at)}
                    </span>
                    <div className="flex items-center gap-1.5">
                      <Link
                        to={`/models?preset=${encodeURIComponent(preset.id)}`}
                        title="Open this preset in the Models editor"
                        className={quietLink}
                      >
                        Open
                        <ArrowSquareOut size={12} aria-hidden />
                      </Link>
                      <button
                        type="button"
                        onClick={() => crud.openForm({ kind: "edit", preset })}
                        className={quietLink}
                      >
                        Edit
                      </button>
                      <IconButton
                        label={`Duplicate ${preset.name}`}
                        onClick={() => crud.openForm({ kind: "duplicate", preset })}
                      >
                        <Copy size={15} aria-hidden />
                      </IconButton>
                      <IconButton
                        label={`Make ${preset.name} the default`}
                        disabled={preset.is_default}
                        title={
                          preset.is_default
                            ? "This preset is already the default"
                            : "New keys and callers without a preference fall back to the default"
                        }
                        onClick={() => crud.openDefault(preset)}
                      >
                        <Star size={15} aria-hidden />
                      </IconButton>
                      <IconButton
                        label={`Delete ${preset.name}`}
                        onClick={() => crud.openDelete(preset)}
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

      <PresetFormModal
        form={crud.form}
        title={crud.formTitle}
        descriptionText={crud.formDescriptionText}
        name={crud.formName}
        onNameChange={crud.setFormName}
        description={crud.formDescription}
        onDescriptionChange={crud.setFormDescription}
        nameValue={crud.formNameValue}
        pending={crud.formPending}
        error={crud.formError}
        onClose={crud.closeForm}
        onSubmit={crud.submitForm}
      />

      <Modal
        open={selected !== null}
        onClose={() => setSelectedId(null)}
        title={selected?.name ?? "Preset"}
        description="Read-only plan. Ordering, groups and visibility are edited on Models."
        width="lg"
        footer={
          selected ? (
            <>
              <Button onClick={() => setSelectedId(null)}>Close</Button>
              <Link to={`/models?preset=${encodeURIComponent(selected.id)}`} className={primaryLink}>
                Open in Models <span aria-hidden>→</span>
              </Link>
            </>
          ) : null
        }
      >
        {selected ? (
          <div className="flex flex-col gap-5">
            {selected.description ? (
              <p className="text-body leading-relaxed text-ink-soft">{selected.description}</p>
            ) : (
              <p className="text-small text-faint">No description.</p>
            )}

            {layout.isError ? (
              <ErrorNote error={layout.error} onRetry={() => void layout.refetch()} />
            ) : layout.isLoading || !document ? (
              <p className="text-small text-faint">loading layout…</p>
            ) : (
              <>
                <dl className="grid grid-cols-2 gap-x-4 gap-y-3 text-small sm:grid-cols-3">
                  <div className="flex min-w-0 flex-col gap-0.5">
                    <dt className="text-caption uppercase tracking-[0.08em] text-faint">revision</dt>
                    <dd className="tnum text-fg">{selected.revision}</dd>
                  </div>
                  <div className="flex min-w-0 flex-col gap-0.5">
                    <dt className="text-caption uppercase tracking-[0.08em] text-faint">updated</dt>
                    <dd className="tnum text-fg">{when(selected.updated_at)}</dd>
                  </div>
                  <div className="flex min-w-0 flex-col gap-0.5">
                    <dt className="text-caption uppercase tracking-[0.08em] text-faint">models</dt>
                    <dd className="tnum text-fg">
                      {visibleItems}
                      <span className="text-faint"> / {totalItems}</span>
                    </dd>
                  </div>
                  <div className="flex min-w-0 flex-col gap-0.5">
                    <dt className="text-caption uppercase tracking-[0.08em] text-faint">new models</dt>
                    <dd>
                      {document.auto_include_new ? (
                        <Badge tone="pos" title="Registry models the plan does not name are merged in">
                          included automatically
                        </Badge>
                      ) : (
                        <Badge tone="neutral" title="Only the models stored in the plan are listed">
                          only listed models
                        </Badge>
                      )}
                    </dd>
                  </div>
                  <div className="flex min-w-0 flex-col gap-0.5">
                    <dt className="text-caption uppercase tracking-[0.08em] text-faint">layout</dt>
                    <dd className="tnum text-fg">v{document.schema_version}</dd>
                  </div>
                  <div className="flex min-w-0 flex-col gap-0.5">
                    <dt className="text-caption uppercase tracking-[0.08em] text-faint">scope</dt>
                    <dd className="text-fg">{selected.scope}</dd>
                  </div>
                </dl>

                <section className="min-w-0">
                  <div className="mb-2 flex items-baseline justify-between gap-3">
                    <h3 className="text-small font-semibold text-ink-soft">Groups</h3>
                    <span className="text-caption text-faint tnum">
                      {groups.length} group{groups.length === 1 ? "" : "s"}
                    </span>
                  </div>
                  {groups.length === 0 ? (
                    <p className="rounded-[var(--radius-input)] border border-line bg-surface-2 px-3 py-2 text-small text-faint">
                      {totalItems === 0
                        ? "This plan stores no items; a document with no stored rows merges the live catalog."
                        : "No groups in this plan."}
                    </p>
                  ) : (
                    <ul className="overflow-hidden rounded-[var(--radius-input)] border border-line">
                      {groups.map((group) => (
                        <li
                          key={group.id}
                          className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-line bg-surface px-3 py-2 text-small first:border-t-0"
                        >
                          <span className="min-w-0 flex-1 truncate font-medium text-fg" title={group.id}>
                            {group.name}
                          </span>
                          <span className="text-caption text-faint">
                            {group.kind === "provider" ? `provider · ${group.provider}` : "custom"}
                            {group.implicit ? " (implicit)" : ""}
                          </span>
                          {group.access ? (
                            <Badge tone="warn" title={`restricted to ${group.access}`}>
                              {group.access}
                            </Badge>
                          ) : (
                            <Badge tone="neutral" title="Every caller may use this group">
                              open
                            </Badge>
                          )}
                          {group.visible ? (
                            <Badge tone="neutral" title="Listed by /v1/models">
                              listed
                            </Badge>
                          ) : (
                            <Badge tone="warn" title="Not advertised by /v1/models">
                              hidden
                            </Badge>
                          )}
                          <span className="tnum text-caption text-muted" title="visible / total models">
                            {group.shown} / {group.total}
                          </span>
                        </li>
                      ))}
                    </ul>
                  )}
                </section>

                <p className="text-caption text-faint">
                  Saving order, group membership or visibility happens on Models and bumps the
                  revision; renaming or describing the plan does not.
                </p>
              </>
            )}
          </div>
        ) : (
          <EmptyState>This preset no longer exists.</EmptyState>
        )}
      </Modal>

      <PresetDefaultDialog
        target={crud.defaultTarget}
        busy={crud.defaultPending}
        error={crud.defaultError}
        onClose={crud.closeDefault}
        onConfirm={crud.confirmDefault}
      />

      <PresetDeleteDialog
        target={crud.deleting}
        busy={crud.deletePending}
        error={crud.deleteError}
        onClose={crud.closeDelete}
        onConfirm={crud.confirmDelete}
      />
    </>
  );
}
