import { useCallback, useEffect, useMemo, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { SlidersHorizontal } from "@phosphor-icons/react";
import { OAuthDialog } from "../components/oauth-dialog";
import {
  AlertBanner,
  Button,
  ConfirmDialog,
  ErrorNote,
  PageHeader,
  Segmented,
  Select,
} from "../components/ui";
import { type Connection, type OAuthProvider } from "../lib/api";
import { apiCode } from "../lib/auth";
import { refusalView, reenableConsequence } from "../lib/refusal";
import {
  useAccountQuotas,
  useAccountSubscriptions,
  useConnections,
  useIsAdmin,
  useModelProviders,
  useModels,
  useOAuthProviders,
  useTeams,
  useUsageByModel,
  useUsageSummaryByConnection,
} from "../lib/queries";
import { TileGrid } from "../components/molecules/Tile";
import { bucketLabel, rangeOf, windowStarts } from "../lib/activity";
import { swapView } from "../lib/view-transition";
import type { AccountListContext } from "./providers/account-row";
import { BusiestProviders, ProvidersHero, ProviderStats } from "./providers/overview";
import { filterEntries, providerEntries, type ProviderFilter } from "./providers/overview-model";
import { ProviderList } from "./providers/provider-list";
import { useCapacity } from "./usage/use-capacity";
import {
  AddProviderFlow,
  EmptyProviders,
  EmptyTeamProviders,
  ProviderCodesModal,
} from "./providers/add-provider-flow";
import { ConnectionDrawer } from "./providers/connection-drawer";
import {
  buildProviderGroups,
  buildTrafficByConnection,
  providerOptions,
  useConnectionMutations,
  type ProviderNotice,
} from "./providers/types";

const WEEK = rangeOf("7d");
const FILTERS = [
  { id: "all", label: "All" },
  { id: "attention", label: "Needs attention" },
  { id: "off", label: "Off" },
] as const;

export default function Providers() {
  const isAdmin = useIsAdmin();
  const [params, setParams] = useSearchParams();

  const teamFilter = params.get("team") ?? params.get("team_id") ?? undefined;
  const inspectId = params.get("inspect");
  const searchQuery = params.get("q") ?? "";

  const connections = useConnections(true, teamFilter);
  const providers = useModelProviders();
  const oauth = useOAuthProviders(isAdmin);
  const teams = useTeams();
  const quotas = useAccountQuotas(isAdmin);
  const subscriptions = useAccountSubscriptions(isAdmin);
  const usage24h = useUsageSummaryByConnection(24, true, teamFilter);
  const quotaLoaded = isAdmin && quotas.isSuccess && subscriptions.isSuccess;
  const quotaFailed = isAdmin && (quotas.isError || subscriptions.isError);
  const quotaError = quotas.error ?? subscriptions.error;
  const trafficLoaded = usage24h.status === "success";
  const week = useUsageByModel(WEEK.hours, WEEK.bucket, teamFilter);
  const capacity = useCapacity();
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());

  const [filter, setFilter] = useState<ProviderFilter>("all");
  const [adding, setAdding] = useState(false);
  const [initialCustomProtocol, setInitialCustomProtocol] = useState<
    "openai" | "anthropic" | null
  >(null);
  const [initialProvider, setInitialProvider] = useState<string | null>(null);
  const [signIn, setSignIn] = useState<OAuthProvider | null>(null);
  const [notice, setNotice] = useState<ProviderNotice | null>(null);
  const [codesOpen, setCodesOpen] = useState(false);
  const [removing, setRemoving] = useState<Connection | null>(null);
  const [reenabling, setReenabling] = useState<Connection | null>(null);

  const { invalidate, refreshRegistrySoon, remove, toggle, test, testsById, recordTest } =
    useConnectionMutations(setNotice);
  const testingId = test.isPending ? (test.variables ?? null) : null;

  const accounts = useMemo(() => connections.data ?? [], [connections.data]);
  const teamList = teams.data ?? [];

  const requestToggle = (connection: Connection) => {
    if (!connection.is_active && refusalView(connection.refusal)) {
      toggle.reset();
      setReenabling(connection);
      return;
    }
    toggle.mutate({ id: connection.id, active: !connection.is_active });
  };

  const displayOf = useCallback(
    (id: string) => providers.data?.find((p) => p.id === id)?.display ?? id,
    [providers.data],
  );

  const teamName = useCallback(
    (id: string | null): string | null =>
      id === null
        ? null
        : (teams.data?.find((team) => team.id === id)?.name ?? id.slice(0, 8)),
    [teams.data],
  );

  const groups = useMemo(
    () => buildProviderGroups(accounts, providers.data, quotas.data, subscriptions.data),
    [accounts, providers.data, quotas.data, subscriptions.data],
  );

  const days = useMemo(
    () => windowStarts(WEEK, Math.floor((week.dataUpdatedAt || Date.now()) / 1000)),
    [week.dataUpdatedAt],
  );
  const entries = useMemo(
    () => providerEntries(groups, capacity.providers, week.data ?? [], days),
    [groups, capacity.providers, week.data, days],
  );

  const setSearchQuery = (query: string) => {
    const next = new URLSearchParams(params);
    if (query) next.set("q", query);
    else next.delete("q");
    setParams(next, { replace: true });
  };

  const toggleOpen = (key: string) =>
    setOpen((current) => {
      const next = new Set(current);
      if (!next.delete(key)) next.add(key);
      return next;
    });

  const showProvider = (key: string) => {
    setFilter("all");
    setOpen((current) => new Set(current).add(key));
    requestAnimationFrame(() => document.getElementById(`provider-${key}`)?.scrollIntoView({ block: "start" }));
  };

  const trafficById = useMemo(
    () => buildTrafficByConnection(usage24h.data),
    [usage24h.data],
  );

  const quotaById = useMemo(
    () => new Map((quotas.data ?? []).map((row) => [row.connection_id, row])),
    [quotas.data],
  );
  const subscriptionById = useMemo(
    () => new Map((subscriptions.data ?? []).map((row) => [row.connection_id, row])),
    [subscriptions.data],
  );

  const setTeamFilter = useCallback(
    (team: string) => {
      const next = new URLSearchParams(params);
      next.delete("team_id");
      if (team) next.set("team", team);
      else next.delete("team");
      setParams(next, { replace: true });
    },
    [params, setParams],
  );

  const openConfigure = useCallback(
    (connection: Connection) => {
      if (!isAdmin) return;
      const next = new URLSearchParams(params);
      next.delete("add");
      next.delete("protocol");
      next.set("inspect", connection.id);
      setParams(next, { replace: false });
    },
    [isAdmin, params, setParams],
  );

  const inspectHrefFor = useCallback(
    (connectionId: string) => {
      const next = new URLSearchParams(params);
      next.set("inspect", connectionId);
      return `?${next.toString()}`;
    },
    [params],
  );

  const closeConfigure = useCallback(() => {
    if (!params.has("inspect") && !params.has("add")) return;
    const next = new URLSearchParams(params);
    next.delete("inspect");
    next.delete("add");
    next.delete("protocol");
    setParams(next, { replace: true });
  }, [params, setParams]);

  const inspected = useMemo(
    () => (inspectId ? (accounts.find((account) => account.id === inspectId) ?? null) : null),
    [inspectId, accounts],
  );

  useEffect(() => {
    const group = inspected && groups.find((row) => row.connections.some(({ id }) => id === inspected.id));
    if (group) setOpen((current) => (current.has(group.key) ? current : new Set(current).add(group.key)));
  }, [inspected, groups]);

  const models = useModels(inspected !== null);
  const reenablingView = reenabling ? refusalView(reenabling.refusal) : null;
  const inspectGroup = useMemo(
    () =>
      inspected
        ? (groups.find((group) => group.connections.some((row) => row.id === inspected.id)) ??
          null)
        : null,
    [groups, inspected],
  );
  const inspectSpec = providers.data?.find((provider) => provider.id === inspected?.provider);

  useEffect(() => {
    if (!inspectId || !connections.isSuccess) return;
    if (accounts.some((account) => account.id === inspectId)) return;
    setNotice({ tone: "neg", text: `Connection ${inspectId} was not found in this view.` });
    const next = new URLSearchParams(params);
    next.delete("inspect");
    setParams(next, { replace: true });
  }, [inspectId, connections.isSuccess, accounts, params, setParams]);

  const openAdd = () => {
    setInitialCustomProtocol(null);
    setInitialProvider(null);
    setAdding(true);
    setNotice(null);
  };

  useEffect(() => {
    const legacy = params.get("custom");
    const custom = params.get("add") === "custom" ? params.get("protocol") : legacy;
    if (custom !== "openai" && custom !== "anthropic") return;
    if (isAdmin) {
      setInitialCustomProtocol(custom);
      setInitialProvider(null);
      setAdding(true);
      setNotice(null);
    }
    const next = new URLSearchParams(params);
    next.delete("custom");
    next.delete("add");
    next.delete("protocol");
    setParams(next, { replace: true });
  }, [params, setParams, isAdmin]);

  useEffect(() => {
    const requested = params.get("add");
    if (!requested || requested === "custom") return;
    if (requested === "new") {
      if (isAdmin) setAdding(true);
      const next = new URLSearchParams(params);
      next.delete("add");
      setParams(next, { replace: true });
      return;
    }
    if (!providers.data || !oauth.isSuccess) return;
    const found = providers.data.find((provider) => provider.id === requested);
    const signedIn =
      isAdmin && found?.kind === "oauth"
        ? oauth.data.find((row) => row.id === requested)
        : undefined;
    if (signedIn) {
      setSignIn(signedIn);
      setAdding(false);
      setNotice(null);
    } else if (isAdmin && found && found.kind !== "oauth") {
      setInitialCustomProtocol(null);
      setInitialProvider(requested);
      setAdding(true);
      setNotice(null);
    } else if (isAdmin) {
      setNotice({
        tone: "neg",
        text: found
          ? `Provider ${requested} signs in with OAuth — connect it from the provider list.`
          : `Provider ${requested} is not available in this build.`,
      });
    }
    const next = new URLSearchParams(params);
    next.delete("add");
    setParams(next, { replace: true });
  }, [params, setParams, isAdmin, providers.data, oauth.isSuccess, oauth.data]);

  const handleOAuthConnected = useCallback(
    (label: string, warning: string | null) => {
      setAdding(false);
      setSignIn(null);
      invalidate();
      refreshRegistrySoon();
      setNotice({
        tone: warning ? "neg" : "pos",
        text: warning ? `${label} connected, with a warning: ${warning}` : `${label} connected`,
      });
    },
    [invalidate, refreshRegistrySoon],
  );

  const handleAccountCreated = useCallback(() => {
    invalidate();
    refreshRegistrySoon();
  }, [invalidate, refreshRegistrySoon]);

  const keyProviders = (providers.data ?? []).filter((p) => p.kind !== "oauth");
  const subscriptionProviders = (oauth.data ?? []).map((p) => ({
    ...p,
    display: providers.data?.find((x) => x.id === p.id)?.display ?? p.display,
  }));

  const accountContext: AccountListContext = {
    providers: providers.data,
    quotaById,
    subscriptionById,
    quotaLoaded,
    quotaFailed,
    quotaError,
    trafficById,
    trafficLoaded,
    isAdmin,
    selectedId: inspected?.id,
    testingId,
    testsById,
    inspectHrefFor,
    teamName,
    displayOf,
    onConfigure: openConfigure,
    onTest: (id) => test.mutate(id),
    onToggle: requestToggle,
    onRemove: (connection) => {
      remove.reset();
      setRemoving(connection);
    },
    onRetryLimits: () => {
      void quotas.refetch();
      void subscriptions.refetch();
    },
  };

  return (
    <>
      <PageHeader
        title="Providers"
        actions={
          <>
            <Segmented options={FILTERS} value={filter} onChange={(next) => swapView(() => setFilter(next))} ariaLabel="Show providers" />
            {teamList.length > 0 ? (
              <div className="w-[180px]">
                <Select
                  ariaLabel="filter accounts by owner team"
                  value={teamFilter ?? ""}
                  onChange={setTeamFilter}
                >
                  <option value="">{isAdmin ? "All accounts" : "My teams"}</option>
                  {teamList.map((team) => (
                    <option key={team.id} value={team.id}>
                      {team.name}
                    </option>
                  ))}
                </Select>
              </div>
            ) : null}
            {isAdmin ? (
              <Button variant="secondary" onClick={() => setCodesOpen(true)}>
                <SlidersHorizontal size={16} aria-hidden />
                Provider codes
              </Button>
            ) : null}
          </>
        }
      />

      {!isAdmin ? (
        <AlertBanner tone="info" title="Read-only view" className="mb-4">
          These are the accounts your team can route through. An administrator manages credentials
          and limits.
        </AlertBanner>
      ) : null}

      <ProviderCodesModal
        open={isAdmin && codesOpen}
        providers={providers.data ?? []}
        onClose={() => setCodesOpen(false)}
      />

      <ConfirmDialog
        open={removing !== null}
        title="Remove provider account"
        message={
          <>
            Remove <span className="font-medium">{removing?.name ?? removing?.provider}</span>?
            Requests routed only here fall back or fail, and its stored credential is deleted.
          </>
        }
        confirmLabel="Remove account"
        busy={remove.isPending}
        error={remove.error}
        onConfirm={() => {
          if (removing) remove.mutate(removing.id, { onSuccess: () => setRemoving(null) });
        }}
        onClose={() => {
          if (!remove.isPending) {
            remove.reset();
            setRemoving(null);
          }
        }}
      />

      <ConfirmDialog
        open={reenabling !== null}
        title={reenablingView?.title ?? "Re-enable account"}
        message={
          reenablingView ? (
            <>
              <p className="font-medium text-fg">
                {reenabling?.name ?? reenabling?.provider}
              </p>
              <p className="mt-1">{reenablingView.description}</p>
              <p className="mt-2">{reenablingView.fix}</p>
              <p className="mt-2 font-medium">{reenableConsequence(reenablingView)}</p>
            </>
          ) : null
        }
        confirmLabel="Re-enable anyway"
        busy={toggle.isPending}
        error={toggle.error}
        onConfirm={() => {
          if (!reenabling) return;
          toggle.mutate(
            { id: reenabling.id, active: true },
            { onSuccess: () => setReenabling(null) },
          );
        }}
        onClose={() => {
          if (!toggle.isPending) {
            toggle.reset();
            setReenabling(null);
          }
        }}
      />

      {notice ? (
        <AlertBanner
          tone={notice.tone}
          title={notice.tone === "pos" ? "Account updated" : "Action failed"}
          onDismiss={() => setNotice(null)}
          className="mb-4"
        >
          <span className="break-words tnum">{notice.text}</span>
        </AlertBanner>
      ) : null}

      {connections.isError ? (
        <div className="mb-4">
          {apiCode(connections.error) === "team_forbidden" ? (
            <AlertBanner
              tone="warn"
              title="Team accounts unavailable"
              className="mb-0"
              actions={
                <Button variant="quiet" size="sm" onClick={() => setTeamFilter("")}>
                  Clear filter
                </Button>
              }
            >
              That team's provider accounts are not visible to this account — assignments are only
              readable by members of the owning team.
            </AlertBanner>
          ) : (
            <ErrorNote error={connections.error} onRetry={() => void connections.refetch()} />
          )}
        </div>
      ) : connections.isSuccess && accounts.length === 0 ? (
        teamFilter ? (
          <EmptyTeamProviders
            teamLabel={teamName(teamFilter) ?? "this team"}
            onShowAll={() => setTeamFilter("")}
            onAdd={isAdmin ? openAdd : null}
          />
        ) : (
          <EmptyProviders onAdd={isAdmin ? openAdd : null} />
        )
      ) : (
        <TileGrid>
          {connections.isLoading ? null : (
            <>
              <ProvidersHero entries={entries} onAdd={isAdmin ? openAdd : null} onReview={() => swapView(() => setFilter("attention"))} />
              <ProviderStats entries={entries} limitsKnown={capacity.knowledge === "ready"} />
              {filter === "all" && !searchQuery ? (
                <BusiestProviders
                  entries={entries}
                  dayLabels={days.map((day) => bucketLabel(day, WEEK.seconds, Math.floor(Date.now() / 1000)))}
                  onOpen={showProvider}
                />
              ) : null}
            </>
          )}
          <ProviderList
            entries={filterEntries(entries, filter, searchQuery)}
            loading={connections.isLoading}
            filter={filter}
            query={searchQuery}
            onQuery={setSearchQuery}
            open={open}
            onToggle={toggleOpen}
            context={accountContext}
            providers={providers.data}
            oauth={oauth.data}
            onAdd={(provider) => {
              const next = new URLSearchParams(params);
              next.delete("inspect");
              next.set("add", provider);
              setParams(next, { replace: false });
            }}
          />
        </TileGrid>
      )}

      <AddProviderFlow
        open={adding}
        initialCustomProtocol={initialCustomProtocol}
        initialProvider={initialProvider}
        onClose={() => {
          setAdding(false);
          closeConfigure();
        }}
        onChooseOAuth={(provider) => {
          setSignIn(provider);
          setAdding(false);
        }}
        subscriptionProviders={subscriptionProviders}
        keyProviders={keyProviders}
        providers={providers.data ?? []}
        onAccountCreated={handleAccountCreated}
        onTestRecorded={recordTest}
      />

      {inspected ? (
        <ConnectionDrawer
          key={inspected.id}
          connection={inspected}
          spec={inspectSpec}
          providers={providers.data ?? []}
          display={displayOf(inspected.provider)}
          quota={quotaById.get(inspected.id)}
          subscription={subscriptionById.get(inspected.id)}
          quotaLoaded={quotaLoaded}
          teams={teamList}
          isAdmin={isAdmin}
          testing={testingId === inspected.id}
          toggling={toggle.isPending && toggle.variables?.id === inspected.id}
          toggleError={toggle.variables?.id === inspected.id ? toggle.error : null}
          lastTest={testsById[inspected.id] ?? null}
          onTest={() => test.mutate(inspected.id)}
          onToggle={() => requestToggle(inspected)}
          onRemove={() => {
            remove.reset();
            setRemoving(inspected);
          }}
          onClose={closeConfigure}
          accounts={inspectGroup?.connections ?? [inspected]}
          addable={providerOptions(
            inspectSpec,
            oauth.data?.find((row) => row.id === inspected.provider),
          )}
          models={models.data}
          modelsLoaded={models.isSuccess}
          probing={quotas.isFetching || subscriptions.isFetching}
          onProbeQuota={() => {
            void quotas.refetch();
            void subscriptions.refetch();
          }}
          onAddAccount={(providerId) => {
            const next = new URLSearchParams(params);
            next.delete("inspect");
            next.set("add", providerId);
            setParams(next, { replace: false });
          }}
          onRemoveAccount={(account) => {
            remove.reset();
            setRemoving(account);
          }}
          onSelectAccount={openConfigure}
        />
      ) : null}

      {signIn ? (
        <OAuthDialog
          provider={signIn}
          onClose={() => setSignIn(null)}
          onConnected={handleOAuthConnected}
          onViewProviders={() => {
            setSignIn(null);
            window.requestAnimationFrame(() =>
              document.getElementById("providers-connected")?.scrollIntoView({ block: "start" }),
            );
          }}
        />
      ) : null}
    </>
  );
}
