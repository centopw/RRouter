import { useMemo, type ReactNode } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { ProviderLogo } from "../../components/provider-icon";
import { QueryContent } from "../../components/query-content";
import type { TileTone } from "../../components/provider-brands";
import { HeroTile, Tile, TileGrid } from "../../components/molecules/Tile";
import { Badge, Button, CopyIconButton, Modal, PageHeader } from "../../components/ui";
import { useCapabilities, useConnections, useModels, type CapabilityName, type CapabilityProvider } from "../../lib/queries";
import { DefaultEditor } from "./default-editor";
import { Tryout } from "./tryout";

type CapabilityPageProps = {
  capability: CapabilityName;
  title: string;
  endpoint: string;
  summary: string;
  tone: TileTone;
  art: ReactNode;
  eligibilityNote?: string;
};

function endpointUrl(endpoint: string): string {
  return `${window.location.origin}${endpoint.replace(/^\S+\s+/, "")}`;
}

export function CapabilityPage({ capability, title, endpoint, summary, tone, art, eligibilityNote }: CapabilityPageProps) {
  const [params, setParams] = useSearchParams();
  const catalog = useCapabilities();
  const models = useModels(capability !== "search");
  const providers = catalog.data?.providers[capability];
  const connected = providers?.filter((row) => row.connected) ?? [];
  const others = providers?.filter((row) => !row.connected) ?? [];
  const stored = catalog.data?.defaults[capability] ?? null;
  const selected = providers?.find((row) => row.provider === params.get("provider"));
  const connections = useConnections(Boolean(selected));
  const accounts = connections.data?.filter((row) => row.provider === selected?.provider);

  const suggestions = useMemo(() => {
    if (!providers) return [];
    const refs = new Set<string>();
    if (capability === "search") {
      for (const row of providers) {
        refs.add(row.provider);
        if (row.default_model) refs.add(`${row.provider}/${row.default_model}`);
      }
    } else {
      const connected = new Set(providers.filter((row) => row.connected).map((row) => row.provider));
      for (const model of models.data ?? []) {
        if (connected.has(model.provider)) refs.add(`${model.provider}/${model.id}`);
      }
    }
    return [...refs].sort();
  }, [capability, providers, models.data]);

  function inspect(provider?: string) {
    const next = new URLSearchParams(params);
    if (provider) next.set("provider", provider);
    else next.delete("provider");
    setParams(next, { replace: !provider });
  }

  return (
    <>
      <PageHeader title={title} />
      <QueryContent query={catalog} label={`${title.toLowerCase()} providers`}>
        <TileGrid>
          <HeroTile
            tone={tone}
            title={connected.length === 0 ? "No provider yet" : connected.length === 1 ? "1 provider ready" : `${connected.length} providers ready`}
            detail={summary}
            art={art}
          >
            <span className="inline-flex h-11 items-center gap-1 rounded-xl bg-tile-ink/12 pl-4 pr-2 font-mono text-small font-medium">
              {endpoint}
              <CopyIconButton value={endpointUrl(endpoint)} label={`Copy the ${title.toLowerCase()} URL`} />
            </span>
          </HeroTile>
          <DefaultEditor capability={capability} stored={stored} suggestions={suggestions} />
          {connected.length > 0 ? <ProviderTile title="Ready" rows={connected} onOpen={inspect} /> : null}
          {others.length > 0 ? <ProviderTile title="Connect another" note={eligibilityNote} rows={others} onOpen={inspect} /> : null}
          {providers?.length === 0 ? (
            <Tile><p className="text-body text-muted">No provider in this gateway supports {title.toLowerCase()}.</p></Tile>
          ) : null}
        </TileGrid>
        <p className="mt-2.5 px-2 text-small text-muted text-pretty">
          The default is used when a request names no model. Leave it empty to require one.
        </p>
      </QueryContent>
      {selected && (
        <Modal key={selected.provider} open width="lg" title={selected.display} description={endpoint} onClose={() => inspect()}>
          <div className="grid grid-cols-1 gap-4">
            <section>
              <div className="mb-2 flex items-center justify-between">
                <h2 className="text-body font-semibold">Accounts</h2>
                <Link className="inline-flex max-sm:min-h-11 items-center text-small text-accent-text hover:underline" to={`/providers?add=${encodeURIComponent(selected.provider)}`}>Add account</Link>
              </div>
              <QueryContent query={connections} label="provider accounts">
                {accounts?.length ? <ul className="rounded-xl bg-surface-2 p-1">
                  {accounts.map((account) => (
                    <li key={account.id}>
                      <Link className="flex items-center justify-between gap-3 rounded-lg px-3 py-2.5 hover:bg-surface-3" to={`/providers?inspect=${encodeURIComponent(account.id)}`}>
                        <span className="min-w-0 truncate text-body">{account.name ?? account.email ?? account.id}</span>
                        <Badge tone={account.is_active ? "pos" : "neutral"}>{account.is_active ? "On" : "Off"}</Badge>
                      </Link>
                    </li>
                  ))}
                </ul> : <p className="text-small text-muted">Connect an account to send requests through this provider.</p>}
              </QueryContent>
            </section>
            <Tryout capability={capability} endpoint={endpoint} row={selected} stored={stored} />
          </div>
        </Modal>
      )}
    </>
  );
}

function ProviderTile({ title, note, rows, onOpen }: {
  title: string;
  note?: string;
  rows: CapabilityProvider[];
  onOpen: (provider: string) => void;
}) {
  return (
    <Tile title={title} aside={note}>
      <ul className="grid grid-cols-1 gap-x-8 gap-y-4 md:grid-cols-2 xl:grid-cols-3">
        {rows.map((row) => (
          <li key={row.provider} className="flex min-w-0 items-center gap-3">
            <ProviderLogo provider={row.provider} />
            <div className="min-w-0 flex-1">
              <p className="truncate text-body font-medium">{row.display}</p>
              <p className="text-small text-muted">
                {!row.connected ? "Not connected" : row.accounts === 1 ? "1 account" : `${row.accounts} accounts`}
              </p>
            </div>
            {row.connected ? (
              <Button variant="secondary" ariaLabel={`Test ${row.display}`} onClick={() => onOpen(row.provider)}>Test</Button>
            ) : (
              <Link to={`/providers?add=${encodeURIComponent(row.provider)}`} aria-label={`Connect ${row.display}`} className="inline-flex max-sm:min-h-11 items-center px-2 py-2 text-small font-semibold text-accent-text">
                Connect
              </Link>
            )}
          </li>
        ))}
      </ul>
    </Tile>
  );
}
