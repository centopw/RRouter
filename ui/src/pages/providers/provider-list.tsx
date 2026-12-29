import { CaretDownIcon } from "@phosphor-icons/react";
import { useState } from "react";
import { Link } from "react-router-dom";
import { Tile } from "../../components/molecules/Tile";
import { ProviderLogo } from "../../components/provider-icon";
import { Button, SearchField, cx } from "../../components/ui";
import type { ModelProvider, OAuthProvider } from "../../lib/api";
import { compact } from "../../lib/format";
import type { CapacityState } from "../usage/capacity";
import { AccountRow, type AccountListContext } from "./account-row";
import type { ProviderEntry, ProviderFilter } from "./overview-model";
import { protocolLabel, providerOptions, providerSentence } from "./types";

const STATE: Record<CapacityState, { label: string; dot: string }> = {
  ok: { label: "Ready", dot: "bg-pos-fill" },
  low: { label: "Running low", dot: "bg-tile-amber" },
  out: { label: "Not serving", dot: "bg-tile-coral" },
  off: { label: "Off", dot: "bg-surface-3" },
};

const EMPTY: Record<ProviderFilter, string> = {
  all: "No provider matches.",
  attention: "Nothing needs attention.",
  off: "No provider is turned off.",
};

const PAGE = 25;

const FOCUS = "focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]";

export function ProviderList({
  entries, loading, filter, query, onQuery, open, onToggle, context, providers, oauth, onAdd,
}: {
  entries: ProviderEntry[];
  loading: boolean;
  filter: ProviderFilter;
  query: string;
  onQuery: (query: string) => void;
  open: ReadonlySet<string>;
  onToggle: (key: string) => void;
  context: AccountListContext;
  providers?: ModelProvider[];
  oauth?: OAuthProvider[];
  onAdd: (provider: string) => void;
}) {
  const [limit, setLimit] = useState(PAGE);
  const visible = entries.slice(0, limit);
  return (
    <Tile
      id="providers-connected"
      title={filter === "all" ? "All providers" : filter === "off" ? "Turned off" : "Need attention"}
      aside={<SearchField value={query} onChange={onQuery} label="Find a provider or account" placeholder="Find a provider" className="w-[220px]" />}
    >
      {loading ? (
        <div aria-busy="true" className="flex flex-col gap-2.5">
          <span className="sr-only">Loading providers…</span>
          {Array.from({ length: 5 }, (_, index) => (
            <span key={index} aria-hidden className="h-[50px] animate-pulse rounded-xl bg-surface-2" />
          ))}
        </div>
      ) : entries.length === 0 ? (
        <p className="py-10 text-center text-body text-muted">{EMPTY[query ? "all" : filter]}</p>
      ) : (
        <ul>
          {visible.map((entry) => (
            <ProviderRow
              key={entry.key}
              entry={entry}
              open={open.has(entry.key)}
              onToggle={() => onToggle(entry.key)}
              context={context}
              provider={providers?.find((row) => row.id === entry.provider)}
              oauth={oauth?.find((row) => row.id === entry.provider)}
              onAdd={onAdd}
            />
          ))}
        </ul>
      )}
      {entries.length > visible.length ? (
        <Button variant="quiet" onClick={() => setLimit(limit + PAGE)} className="mt-2 self-start">
          Show {Math.min(PAGE, entries.length - visible.length)} more
        </Button>
      ) : null}
    </Tile>
  );
}

function ProviderRow({ entry, open, onToggle, context, provider, oauth, onAdd }: {
  entry: ProviderEntry;
  open: boolean;
  onToggle: () => void;
  context: AccountListContext;
  provider?: ModelProvider;
  oauth?: OAuthProvider;
  onAdd: (provider: string) => void;
}) {
  const { group } = entry;
  const state = STATE[entry.state];
  const addable = providerOptions(provider, oauth);
  const primary = group.connections.find((account) => account.is_active) ?? group.connections[0];
  const facts = [
    group.code ? `Code ${group.code}` : null,
    group.custom && provider?.dialect ? protocolLabel(provider.dialect) : null,
    group.legacyCustom ? "Custom endpoint" : null,
  ].filter(Boolean);
  return (
    <li id={`provider-${entry.key}`} className="scroll-mt-4">
      <button
        type="button"
        aria-expanded={open}
        aria-controls={`accounts-${entry.key}`}
        onClick={onToggle}
        className={cx(
          "-mx-2 grid min-h-[58px] w-[calc(100%+1rem)] grid-cols-[38px_minmax(0,1fr)_auto_16px] items-center gap-3 rounded-xl px-2 text-left transition-colors hover:bg-row-hover md:grid-cols-[38px_minmax(0,1.6fr)_minmax(0,1fr)_130px_16px]",
          FOCUS,
        )}
      >
        <ProviderLogo provider={group.legacyCustom ? "" : entry.provider} />
        <span className="min-w-0">
          <span className="block truncate text-body font-semibold">{group.label}</span>
          <span className="block truncate text-small text-muted">{providerSentence(group, context.isAdmin).text.replace(/^Ready · /, "")}</span>
        </span>
        <span className="num hidden text-right text-body md:block">
          {compact(entry.requests)} <span className="text-small text-muted">requests, 7 days</span>
        </span>
        <span className="flex items-center gap-2 text-small text-muted md:justify-end">
          <span aria-hidden className={cx("size-2 rounded-full", state.dot)} />
          {state.label}
        </span>
        <CaretDownIcon size={14} aria-hidden className={cx("text-muted transition-transform duration-[var(--duration-exit)]", open && "rotate-180")} />
      </button>
      {open ? (
        <div id={`accounts-${entry.key}`} className="flex flex-col gap-2 pb-4 pt-1.5 md:pl-[50px]">
          <div className="flex flex-wrap items-center gap-2">
            {context.isAdmin && primary ? (
              <Button variant="secondary" onClick={() => context.onConfigure(primary)}>Configure</Button>
            ) : null}
            {context.isAdmin ? (
              <Button
                variant="secondary"
                onClick={() => onAdd(entry.provider)}
                disabled={addable.length === 0}
                title={addable.length === 0 ? "This provider is not listed in this build's catalogue." : undefined}
              >
                {addable[0]?.kind === "oauth" ? "Add account" : "Add API key"}
              </Button>
            ) : null}
            <Link to={`/usage?provider=${encodeURIComponent(entry.provider)}`} className={cx("rounded-lg px-2 py-2 text-body text-accent-text", FOCUS)}>
              Usage
            </Link>
            <Link to={`/models?provider=${encodeURIComponent(entry.provider)}`} className={cx("rounded-lg px-2 py-2 text-body text-accent-text", FOCUS)}>
              Models
            </Link>
            {facts.length > 0 ? <span className="text-small text-muted">{facts.join(" · ")}</span> : null}
          </div>
          <ul className="flex flex-col gap-2">
            {group.connections.map((connection) => (
              <AccountRow key={connection.id} connection={connection} context={context} />
            ))}
          </ul>
        </div>
      ) : null}
    </li>
  );
}
