import { useMemo } from "react";
import { Link } from "react-router-dom";
import { Badge, CopyIconButton, cx } from "../../components/ui";
import { CapabilityChips } from "../../components/capability-chips";
import { ProbeSummary } from "../../components/model-probe";
import type { Column } from "../../components/table";
import type { Model, ProbeRun } from "../../lib/api";
import type { DraftGroup } from "../../lib/layout-draft";
import type { ModelTestOutcome } from "./actions";
import { useProviderLabels } from "./provider-context";
import {
  providerCodeOf,
  providerDisplayOf,
  refWithCode,
  spellingsWithCode,
} from "./provider-labels";
import {
  AvailabilityBadge,
  FreeBadge,
  ModelMetaLine,
  ModelPreviewBody,
  PROVIDER_LINK,
  RowMenu,
  RowPreview,
  TestButton,
  TestOutcomeInline,
  useBoardSection,
} from "./rows";
import { isFree } from "./price";
import type { RowStatus } from "./unified-rows";

export type ModelColumnsOptions = {
  isAdmin: boolean;
  testTarget: string | null;
  testResults?: ReadonlyMap<string, ModelTestOutcome>;
  toggleTarget: string | null;
  removeTarget: string | null;
  onTest: (model: Model) => void;
  onToggle: (model: Model) => void;
  onEdit: (model: Model) => void;
  onDelete: (model: Model) => void;
  onProbe?: (model: Model) => void;
  probes?: ReadonlyMap<string, ProbeRun>;
  selection?: ReadonlySet<string>;
  onSelect?: (ref: string, next: boolean) => void;
  hide?: (ref: string) => void;
  hideFor?: (ref: string) => boolean;
  onMoveTop?: (ref: string) => void;
  onMoveBottom?: (ref: string) => void;
  canMoveTop?: (ref: string) => boolean;
  canMoveBottom?: (ref: string) => boolean;
  groups?: Array<DraftGroup & { implicit?: boolean }>;
  groupOf?: (ref: string) => string | undefined;
  onMoveGroup?: (ref: string, group: string | null) => void;
};

export function ModelIdentityCell({
  model: m,
  isAdmin,
  groups,
  groupId,
  outcome,
  probe,
  rowStatus,
  customGroupLabel,
}: {
  model: Model;
  isAdmin: boolean;
  groups?: Array<DraftGroup & { implicit?: boolean }>;
  groupId?: string;
  outcome?: ModelTestOutcome;
  probe?: ProbeRun | null;
  rowStatus?: RowStatus;
  customGroupLabel?: string;
}) {
  const { inProviderSection, inBoardSection } = useBoardSection();
  const providerLabels = useProviderLabels();
  const reference = refWithCode(m, groups, groupId, providerLabels);
  const otherSpellings = spellingsWithCode(m, groups, groupId, providerLabels);
  const providerCode = (m.code ?? "").trim() || providerCodeOf(providerLabels, m.provider);
  const providerDisplay = providerDisplayOf(providerLabels, m.provider);
  const showInlineUnavailable =
    m.enabled && !m.available && rowStatus !== "routed" && rowStatus !== "catalog";

  return (
    <div className="flex min-w-0 flex-col">
      <div className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-0.5">
        <span className="sr-only">Model </span>
        {!inProviderSection ? (
          <Link
            to="/providers"
            aria-label={`View ${providerDisplay} on Providers`}
            title={`${providerDisplay} · ${providerCode}`}
            className={PROVIDER_LINK}
          >
            {providerCode}
          </Link>
        ) : null}
        <RowPreview
          label={`Details for ${reference}`}
          trigger={
            <span
              className={cx(
                "min-w-0 break-all font-mono text-small font-medium",
                m.enabled ? "text-fg" : "text-faint",
              )}
            >
              {m.id}
            </span>
          }
          content={
            <ModelPreviewBody
              model={m}
              reference={reference}
              otherSpellings={otherSpellings}
              testOutcome={outcome}
            />
          }
        />
        <CopyIconButton
          value={reference}
          label={`Copy model name ${reference}`}
        />
        {m.display && m.display !== m.id ? (
          <span className="min-w-0 truncate text-caption text-faint">{m.display}</span>
        ) : null}
        {m.source === "custom" ? (
          <span className="shrink-0">
            <Badge tone="accent" title="added by an operator, not synced from the provider">
              custom
            </Badge>
          </span>
        ) : null}
        {m.deprecated ? (
          <span className="shrink-0">
            <Badge tone="warn" title="this family is retired by its provider">
              deprecated
            </Badge>
          </span>
        ) : null}
        {showInlineUnavailable ? <AvailabilityBadge linked={isAdmin} /> : null}
        {isFree(m.cost) ? <FreeBadge linked={isAdmin} /> : null}
      </div>
      <ModelMetaLine model={m}>
        {reference !== m.ref ? (
          <span className="min-w-0 break-all font-mono text-caption text-faint">
            {reference}
          </span>
        ) : null}
        {!inBoardSection && customGroupLabel ? (
          <Badge tone="neutral">{customGroupLabel}</Badge>
        ) : null}
        <CapabilityChips capabilities={m.capabilities} max={2} subject={m.ref} />
        <TestOutcomeInline outcome={outcome} />
        {probe ? <ProbeSummary run={probe} /> : null}
      </ModelMetaLine>
    </div>
  );
}

export function useModelColumns({
  isAdmin,
  testTarget,
  testResults,
  toggleTarget,
  removeTarget,
  onTest,
  onToggle,
  onEdit,
  onDelete,
  onProbe,
  probes,
  hide,
  hideFor,
  onMoveTop,
  onMoveBottom,
  canMoveTop,
  canMoveBottom,
  groups,
  groupOf,
  onMoveGroup,
}: ModelColumnsOptions): Array<Column<Model>> {
  return useMemo<Array<Column<Model>>>(() => {
    const movable = isAdmin && groups ? groups : undefined;
    const list: Array<Column<Model>> = [
      {
        key: "model",
        title: "Model",
        wrap: true,
        render: (m) => (
          <ModelIdentityCell
            model={m}
            isAdmin={isAdmin}
            groups={groups}
            groupId={groupOf?.(m.ref)}
            outcome={testResults?.get(m.ref)}
            probe={probes?.get(m.ref) ?? null}
          />
        ),
      },
      {
        key: "actions",
        title: "Actions",
        srOnlyTitle: true,
        align: "right",
        width: "5.25rem",
        render: (m) => (
          <div className="flex items-center justify-end gap-0.5">
            <TestButton
              model={m}
              pending={testTarget === m.ref}
              onTest={() => onTest(m)}
            />
            <RowMenu
              model={m}
              pendingDelete={removeTarget === m.ref}
              pendingToggle={toggleTarget === m.id}
              onEdit={() => onEdit(m)}
              onDelete={() => onDelete(m)}
              onProbe={onProbe ? () => onProbe(m) : undefined}
              onToggle={() => onToggle(m)}
              onHide={hide && (!hideFor || hideFor(m.ref)) ? () => hide(m.ref) : undefined}
              onMoveTop={onMoveTop ? () => onMoveTop(m.ref) : undefined}
              onMoveBottom={onMoveBottom ? () => onMoveBottom(m.ref) : undefined}
              canMoveTop={canMoveTop ? canMoveTop(m.ref) : undefined}
              canMoveBottom={canMoveBottom ? canMoveBottom(m.ref) : undefined}
              groups={movable}
              currentGroup={groupOf?.(m.ref)}
              onMoveGroup={
                onMoveGroup && movable ? (next: string | null) => onMoveGroup(m.ref, next) : undefined
              }
            />
          </div>
        ),
      },
    ];
    return isAdmin ? list : list.filter((column) => column.key !== "actions");
  }, [
    isAdmin,
    testTarget,
    testResults,
    toggleTarget,
    removeTarget,
    onTest,
    onToggle,
    onEdit,
    onDelete,
    onProbe,
    probes,
    hide,
    hideFor,
    onMoveTop,
    onMoveBottom,
    canMoveTop,
    canMoveBottom,
    groups,
    groupOf,
    onMoveGroup,
  ]);
}
