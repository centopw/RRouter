import { useEffect, useRef } from "react";
import { Link } from "react-router-dom";
import {
  ArrowsClockwise,
  CaretLeft,
  CaretRight,
  Copy,
  Terminal,
  Trash,
} from "@phosphor-icons/react";
import { Modal } from "./molecules/Modal";
import { TileGrid } from "./molecules/Tile";
import { IconButton } from "./ui";
import { useModels, useUsageDetail } from "../lib/queries";
import type { UsageEvent } from "../lib/api";
import { when } from "../lib/format";
import {
  canonicalEventRef,
  findModelRef,
  requestedRefOf,
  routedTargetOf,
  sameAsRef,
} from "../lib/model-ref";
import { CopyAction } from "./request-inspector/copy-action";
import { WhatHappened } from "./request-inspector/hero";
import { HowItGotThere } from "./request-inspector/path";
import {
  attemptLabel,
  buildRequestPath,
  didFail,
  heroSummary,
  positionText,
  requestFigures,
} from "./request-inspector/panel-model";
import { Payloads, type DetailFacts } from "./request-inspector/payloads";
import { WhereTheTimeWent } from "./request-inspector/timing";

export { tokensPerSecondLabel } from "./request-inspector/panel-model";

export type RequestInspectorDrawerProps = {
  row: UsageEvent | null;
  open?: boolean;
  onClose: () => void;
  baseUrl: string;
  keyNames?: Map<string, string>;
  providerName?: string;
  onPrev?: (() => void) | null;
  onNext?: (() => void) | null;
  positionLabel?: string;
  onDelete?: (() => void) | null;
};

export function RequestInspectorDrawer({
  row,
  open,
  onClose,
  baseUrl,
  keyNames,
  providerName,
  onPrev,
  onNext,
  positionLabel,
  onDelete,
}: RequestInspectorDrawerProps) {
  const isOpen = (open ?? true) && row !== null;
  if (!isOpen || !row) return null;

  return (
    <RequestInspectorBody
      row={row}
      onClose={onClose}
      baseUrl={baseUrl}
      keyNames={keyNames}
      providerName={providerName}
      onPrev={onPrev}
      onNext={onNext}
      positionLabel={positionLabel}
      onDelete={onDelete}
    />
  );
}

function RequestInspectorBody({
  row,
  onClose,
  baseUrl,
  keyNames,
  providerName,
  onPrev,
  onNext,
  positionLabel,
  onDelete,
}: Omit<RequestInspectorDrawerProps, "open" | "row"> & { row: UsageEvent }) {
  const endpoint = row.endpoint ?? "/v1/chat/completions";
  const detail = useUsageDetail(row.request_id || null);
  const registry = useModels();
  const { refetch } = detail;
  const seen = useRef({ id: row.request_id, status: row.status });

  useEffect(() => {
    const prev = seen.current;
    seen.current = { id: row.request_id, status: row.status };
    if (prev.id === row.request_id && prev.status !== row.status) void refetch();
  }, [row.request_id, row.status, refetch]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      const target = event.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable ||
          Boolean(target.closest("[role='listbox'], [role='combobox']")))
      ) {
        return;
      }
      if (event.key === "ArrowLeft" && onPrev) {
        event.preventDefault();
        onPrev();
      } else if (event.key === "ArrowRight" && onNext) {
        event.preventDefault();
        onNext();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onPrev, onNext]);

  const attempts = detail.data?.attempts ?? [];
  const failed = didFail(row);
  const requestedRef = requestedRefOf(row);
  const routedTo = routedTargetOf(row, registry.data);
  const resolvedRef = row.resolved_ref?.trim() || "";
  const sameAs = sameAsRef(row, registry.data);
  const keyName = (row.key_id ? keyNames?.get(row.key_id) : undefined) ?? null;
  const provider = providerName ?? row.provider;
  const connectionId =
    row.connection_id ?? attempts.find((attempt) => attempt.connection_id)?.connection_id ?? null;
  const route = (row.route ?? row.route_trail?.split("\n") ?? [])
    .map((step) => step.trim())
    .filter(Boolean);
  const contextWindow =
    findModelRef(registry.data, routedTo || requestedRef || row.model)?.context ?? null;
  const modelRef = canonicalEventRef(row, registry.data) || requestedRef;
  const replayTo = modelRef ? `/playground/chat?model=${encodeURIComponent(modelRef)}` : null;

  const path = buildRequestPath(route, attempts, resolvedRef || routedTo);
  const answeredModel = path.answered ? attemptLabel(path.answered) : "";

  const facts: DetailFacts = {
    endpoint,
    providerName: provider,
    keyName,
    requestedRef,
    routedTo,
    resolvedRef,
    sameAs,
    contextWindow,
  };

  return (
    <Modal
      open
      onClose={onClose}
      variant="drawer"
      width="2xl"
      title={requestedRef || row.model}
      bodyClassName="bg-bg"
      titleClassName="[overflow-wrap:anywhere]"
      description={
        <span className="flex flex-wrap items-center gap-x-3">
          <span className="tabular-nums">{when(row.ts)}</span>
          {row.request_id ? (
            <CopyAction value={row.request_id} title="Copy request id" compact>
              <span className="font-mono">{row.request_id.slice(0, 8)}</span>
              <Copy size={13} />
            </CopyAction>
          ) : null}
        </span>
      }
      headerNav={
        <>
          {positionLabel ? (
            <span className="text-small tabular-nums text-muted">
              {positionText(positionLabel)}
            </span>
          ) : null}
          <IconButton
            label="Previous request"
            disabled={!onPrev}
            onClick={() => onPrev?.()}
            className="max-sm:size-11"
          >
            <CaretLeft size={16} />
          </IconButton>
          <IconButton
            label="Next request"
            disabled={!onNext}
            onClick={() => onNext?.()}
            className="max-sm:size-11"
          >
            <CaretRight size={16} />
          </IconButton>
        </>
      }
      headerActions={
        <>
          {replayTo ? (
            <Link
              to={replayTo}
              className="inline-flex h-10 items-center gap-1.5 rounded-xl bg-accent px-4 text-body font-semibold text-accent-ink transition-colors hover:bg-accent-hover max-sm:h-11"
            >
              <ArrowsClockwise size={15} />
              <span>Replay in Playground</span>
            </Link>
          ) : (
            <span
              aria-disabled="true"
              className="inline-flex h-10 cursor-not-allowed items-center gap-1.5 rounded-xl bg-surface-3 px-4 text-body font-semibold text-muted max-sm:h-11"
            >
              <ArrowsClockwise size={15} />
              <span>Replay in Playground</span>
            </span>
          )}
          <CopyAction value={curlFor(baseUrl, endpoint, modelRef || row.model)} title="Copy as cURL">
            <Terminal size={15} />
            <span>Copy as cURL</span>
          </CopyAction>
          {onDelete ? (
            <IconButton label="Delete request" onClick={onDelete} className="max-sm:size-11">
              <Trash size={15} />
            </IconButton>
          ) : null}
        </>
      }
    >
      <TileGrid>
        <WhatHappened
          summary={heroSummary(row, {
            provider,
            attempts: attempts.length,
            model: answeredModel || routedTo || requestedRef || row.model,
          })}
          figures={requestFigures(row)}
        />
        <HowItGotThere
          requested={requestedRef || row.model}
          note={keyName ? `Key ${keyName}` : null}
          path={path}
          provider={provider}
          connectionId={connectionId}
          failed={failed}
          isPending={detail.isPending}
          isError={detail.isError}
          error={detail.error}
          onRetry={() => void detail.refetch()}
        />
        <WhereTheTimeWent row={row} />
        <Payloads row={row} facts={facts} attempts={attempts} />
      </TileGrid>
    </Modal>
  );
}

export function curlFor(baseUrl: string, endpoint: string, model: string): string {
  const base = baseUrl.replace(/\/$/, "");
  if (endpoint === "/v1/messages") {
    return `curl -s ${base}/v1/messages -H "x-api-key: sk-rr-..." -H "content-type: application/json" -d '{"model":"${model}","max_tokens":64,"messages":[{"role":"user","content":"ping"}]}'`;
  }
  if (endpoint === "/v1/responses") {
    return `curl -s ${base}/v1/responses -H "Authorization: Bearer sk-rr-..." -H "content-type: application/json" -d '{"model":"${model}","input":"ping","store":false}'`;
  }
  if (endpoint === "/v1/embeddings") {
    return `curl -s ${base}/v1/embeddings -H "Authorization: Bearer sk-rr-..." -H "content-type: application/json" -d '{"model":"${model}","input":"ping"}'`;
  }
  return `curl -s ${base}/v1/chat/completions -H "Authorization: Bearer sk-rr-..." -H "content-type: application/json" -d '{"model":"${model}","messages":[{"role":"user","content":"ping"}]}'`;
}
