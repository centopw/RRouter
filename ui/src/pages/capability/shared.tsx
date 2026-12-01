import { useMemo } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { ArrowRight } from "@phosphor-icons/react";
import { ProviderIcon } from "../../components/provider-icon";
import { QueryContent } from "../../components/query-content";
import { Badge, Card, EmptyState, Modal, PageHeader } from "../../components/ui";
import { useCapabilities, useConnections, useModels, type CapabilityName } from "../../lib/queries";
import { DefaultEditor } from "./default-editor";
import { Tryout } from "./tryout";

type CapabilityPageProps = {
  capability: CapabilityName;
  title: string;
  endpoint: string;
  eligibilityNote?: string;
};

export function CapabilityPage({ capability, title, endpoint, eligibilityNote }: CapabilityPageProps) {
  const [params, setParams] = useSearchParams();
  const catalog = useCapabilities();
  const models = useModels(capability !== "search");
  const providers = catalog.data?.providers[capability];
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
      <PageHeader title={title} subtitle={endpoint} />
      <QueryContent query={catalog} label={`${title.toLowerCase()} providers`}>
        <div className="grid gap-5">
          <DefaultEditor capability={capability} stored={stored} suggestions={suggestions} />
          <Card>
            <div className="px-4 py-4 sm:px-5">
              <h2 className="text-lead font-semibold">{eligibilityNote ? "Eligible providers" : "Providers"}</h2>
              {eligibilityNote && <p className="mt-1 text-small text-muted">{eligibilityNote}</p>}
            </div>
            {providers?.length ? (
              <ul className="divide-y divide-rule border-t border-rule">
                {[...providers].sort((a, b) => Number(b.connected) - Number(a.connected)).map((row) => (
                  <li key={row.provider} className="flex flex-wrap items-center gap-x-3 gap-y-2 px-4 py-3 sm:px-5">
                    <ProviderIcon provider={row.provider} size={24} />
                    <div className="min-w-0 flex-1">
                      <button type="button" onClick={() => inspect(row.provider)} className="block max-w-full break-words text-left text-body font-semibold hover:underline">
                        {row.display}
                      </button>
                      <span className="text-small text-muted">{row.connected ? `${row.accounts} active account${row.accounts === 1 ? "" : "s"}` : "No active accounts"}</span>
                    </div>
                    {row.connected ? (
                      <button type="button" onClick={() => inspect(row.provider)} className="inline-flex items-center gap-1 rounded px-2 py-2 text-small font-medium text-accent-text hover:underline">
                        Test request <ArrowRight aria-hidden />
                      </button>
                    ) : (
                      <Link to={`/providers?add=${encodeURIComponent(row.provider)}`} className="rounded px-2 py-2 text-small font-medium text-accent-text hover:underline">Connect</Link>
                    )}
                  </li>
                ))}
              </ul>
            ) : <EmptyState>No providers in this gateway support {title.toLowerCase()}.</EmptyState>}
          </Card>
        </div>
      </QueryContent>
      {selected && (
        <Modal key={selected.provider} open width="lg" title={selected.display} description={endpoint} onClose={() => inspect()}>
          <div className="grid gap-4">
            <section>
              <div className="mb-2 flex items-center justify-between">
                <h2 className="text-body font-semibold">Provider accounts</h2>
                <Link className="text-small text-accent-text hover:underline" to={`/providers?add=${encodeURIComponent(selected.provider)}`}>Add connection</Link>
              </div>
              <QueryContent query={connections} label="provider accounts">
                {accounts?.length ? <ul className="divide-y divide-rule rounded-lg border border-line">
                  {accounts.map((account) => (
                    <li key={account.id}>
                      <Link className="flex items-center justify-between gap-3 px-3 py-2 hover:bg-surface-2" to={`/providers?inspect=${encodeURIComponent(account.id)}`}>
                        <span className="min-w-0 truncate text-body">{account.name ?? account.email ?? account.id}</span>
                        <Badge tone={account.is_active ? "pos" : "neutral"}>{account.is_active ? "Active" : "Disabled"}</Badge>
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
