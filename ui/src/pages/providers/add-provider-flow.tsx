import { SearchField } from "../../components/atoms/SearchField";
import { BrandMark } from "../../components/brand-mark";
import { useCallback, useEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { useMutation } from "@tanstack/react-query";
import { ArrowLeft, ArrowRight, CheckCircle, WarningCircle } from "@phosphor-icons/react";
import { Heading } from "../../components/atoms";
import { ProbeDialog } from "../../components/model-probe";
import { ProviderIcon, ProviderLogo } from "../../components/provider-icon";
import {
  Badge,
  Button,
  Card,
  CardHeader,
  Dot,
  ErrorNote,
  Field,
  Input,
  Modal,
  Segmented,
  Select,
} from "../../components/ui";
import {
  api,
  ApiError,
  type Connection,
  type Model,
  type ModelProvider,
  type OAuthProvider,
} from "../../lib/api";
import { ms } from "../../lib/format";
import { useModels, useTeams } from "../../lib/queries";
import {
  baseUrlProblem,
  codeProblemFor,
  isAntigravity,
  matchesProvider,
  protocolLabel,
  providerMeta,
  publishedDefaultUrl,
  suggestProviderCode,
  takenProviderSegments,
  useInvalidateProviders,
  type ConnectionTestResult,
} from "./types";

export function EmptyProviders({ onAdd }: { onAdd: (() => void) | null }) {
  return (
    <Card className="px-6 py-14 text-center">
      <span className="mx-auto block size-14"><BrandMark decorative /></span>
      <Heading level={2} className="mt-4 text-heading font-medium">
        Connect your first provider
      </Heading>
      <p className="mx-auto mt-1.5 max-w-[440px] text-body text-muted">
        RRouter has nothing to route to yet. Sign in to a subscription account, paste an API key,
        or turn on zero-config free models.
      </p>
      {onAdd ? (
        <div className="mt-5 flex flex-wrap items-center justify-center gap-3">
          <Button variant="primary" onClick={onAdd}>
            Add your first provider
          </Button>
          <Link
            to="/free-mode"
            className="text-small font-medium text-[var(--color-accent-text)] underline-offset-2 hover:underline focus-visible:underline"
          >
            Try free models →
          </Link>
        </div>
      ) : (
        <p className="mt-4 text-caption text-faint">
          An administrator adds the first provider account.
        </p>
      )}
    </Card>
  );
}

export function EmptyTeamProviders({
  teamLabel,
  onShowAll,
  onAdd,
}: {
  teamLabel: string;
  onShowAll: () => void;
  onAdd: (() => void) | null;
}) {
  return (
    <Card className="px-6 py-12 text-center">
      <Heading level={2} className="text-heading font-medium">
        No provider accounts assigned to {teamLabel}
      </Heading>
      <p className="mx-auto mt-1.5 max-w-[460px] text-body text-muted">
        Team keys route only to their own team's accounts; shared accounts serve instance-wide keys.
        Requests from this team fail until an administrator assigns an account here.
      </p>
      <div className="mt-5 flex flex-wrap justify-center gap-2">
        <Button variant="quiet" onClick={onShowAll}>
          Show all accounts
        </Button>
        {onAdd ? (
          <Button variant="primary" onClick={onAdd}>
            Add provider
          </Button>
        ) : null}
      </div>
    </Card>
  );
}

export function ProviderCodesModal({
  open,
  providers,
  onClose,
}: {
  open: boolean;
  providers: ModelProvider[];
  onClose: () => void;
}) {
  if (!open) return null;
  return (
    <Modal
      title="Provider codes"
      open
      width="xl"
      description="The shorthand each provider's model refs use. Unique across every provider, so two providers serving one model id can never be confused."
      onClose={onClose}
    >
      <ProviderCodesCard providers={providers} embedded />
    </Modal>
  );
}

type AddStep = "pick" | "credential" | "result";

type PickerCategory = "all" | "signin" | "key" | "custom";

type DraftFields = {
  name: string;
  team: string;
  baseUrl: string;
  code: string;
  codeEdited: boolean;
  providerId: string;
  providerCode: string;
  providerDisplay: string;
  providerBaseUrl: string;
  providerStuck: boolean;
};

const EMPTY_DRAFT: DraftFields = {
  name: "",
  team: "",
  baseUrl: "",
  code: "",
  codeEdited: false,
  providerId: "",
  providerCode: "",
  providerDisplay: "",
  providerBaseUrl: "",
  providerStuck: false,
};

export type HeldProvider = {
  providerId: string;
  providerCode: string;
  providerDisplay: string;
  providerBaseUrl: string;
};

export function customProviderPlan(
  held: HeldProvider,
  next: { name: string; baseUrl: string },
): "create" | "reuse" | "blocked" {
  if (held.providerId === "") return "create";
  const sameName = held.providerDisplay === next.name.trim();
  const sameUrl = held.providerBaseUrl === next.baseUrl.trim();
  return sameName && sameUrl ? "reuse" : "blocked";
}

export function probeTargetsFor(
  models: Model[] | undefined,
  provider: string,
): Array<{ id: string; label: string }> {
  return (models ?? [])
    .filter((model) => model.provider === provider)
    .map((model) => ({ id: model.ref, label: model.display ?? model.id }));
}

export function AddProviderFlow({
  open,
  initialCustomProtocol,
  initialProvider = null,
  onClose,
  onChooseOAuth,
  subscriptionProviders,
  keyProviders,
  providers,
  onAccountCreated,
  onTestRecorded,
}: {
  open: boolean;
  initialCustomProtocol: "openai" | "anthropic" | null;
  initialProvider?: string | null;
  onClose: () => void;
  onChooseOAuth: (provider: OAuthProvider) => void;
  subscriptionProviders: Array<OAuthProvider & { display: string }>;
  keyProviders: ModelProvider[];
  providers: ModelProvider[];
  onAccountCreated: (connection: Connection) => void;
  onTestRecorded: (result: ConnectionTestResult) => void;
}) {
  const { invalidate } = useInvalidateProviders();
  const [step, setStep] = useState<AddStep>("pick");
  const [keyProvider, setKeyProvider] = useState<string | null>(null);
  const [customProtocol, setCustomProtocol] = useState<"openai" | "anthropic" | null>(null);
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<PickerCategory>("all");
  const [draft, setDraft] = useState<DraftFields>(EMPTY_DRAFT);
  const [created, setCreated] = useState<{ connection: Connection; display: string } | null>(null);
  const [probeResult, setProbeResult] = useState<ConnectionTestResult | null>(null);
  const [probeBusy, setProbeBusy] = useState(false);
  const [removeError, setRemoveError] = useState<unknown>(null);
  const probeRunId = useRef(0);
  const [modelProbe, setModelProbe] = useState(false);
  const registry = useModels(open && modelProbe);

  useEffect(() => {
    setQuery("");
    setCategory("all");
    setDraft(EMPTY_DRAFT);
    setCreated(null);
    setProbeResult(null);
    setProbeBusy(false);
    setRemoveError(null);
    setModelProbe(false);
    probeRunId.current += 1;
    if (!open) {
      setStep("pick");
      setKeyProvider(null);
      setCustomProtocol(null);
      return;
    }
    if (initialCustomProtocol) {
      setStep("credential");
      setKeyProvider(initialCustomProtocol);
      setCustomProtocol(initialCustomProtocol);
    } else if (initialProvider) {
      setStep("credential");
      setKeyProvider(initialProvider);
      setCustomProtocol(null);
    } else {
      setStep("pick");
      setKeyProvider(null);
      setCustomProtocol(null);
    }
  }, [open, initialCustomProtocol, initialProvider]);

  const runProbe = useCallback(
    async (connectionId: string) => {
      const run = ++probeRunId.current;
      setProbeBusy(true);
      setProbeResult(null);
      setRemoveError(null);
      try {
        const res = await api.post<{
          ok: boolean;
          status: number;
          latency_ms: number;
          error?: string;
        }>(`/api/connections/${connectionId}/test`);
        if (probeRunId.current !== run) return;
        const result: ConnectionTestResult = { id: connectionId, ...res };
        setProbeResult(result);
        onTestRecorded(result);
      } catch (error) {
        if (probeRunId.current !== run) return;
        const message = error instanceof Error ? error.message : String(error);
        const result: ConnectionTestResult = {
          id: connectionId,
          ok: false,
          status: 0,
          latency_ms: 0,
          error: message,
        };
        setProbeResult(result);
        onTestRecorded(result);
      } finally {
        if (probeRunId.current === run) setProbeBusy(false);
      }
    },
    [onTestRecorded],
  );

  const removeAndRetry = useMutation({
    mutationFn: async (id: string) => {
      try {
        await api.del(`/api/connections/${id}`);
      } catch (error) {
        if (!(error instanceof ApiError) || error.status !== 404) throw error;
      }
      if (draft.providerId === "") return;
      await api.del(`/api/models/providers/${encodeURIComponent(draft.providerId)}`);
    },
    onSuccess: () => {
      probeRunId.current += 1;
      setCreated(null);
      setProbeResult(null);
      setProbeBusy(false);
      setRemoveError(null);
      if (draft.providerId !== "") {
        setDraft((current) => ({
          ...current,
          providerId: "",
          providerCode: "",
          providerDisplay: "",
          providerBaseUrl: "",
          providerStuck: false,
        }));
      }
      invalidate();
      setStep("credential");
    },
    onError: setRemoveError,
  });

  const needle = query.trim().toLowerCase();
  const signIn = subscriptionProviders.filter((provider) => matchesProvider(needle, provider));
  const keyMatches = keyProviders.filter((provider) => matchesProvider(needle, provider));
  const noMatch = needle !== "" && signIn.length === 0 && keyMatches.length === 0;
  const chosenLabel = keyProviders.find((provider) => provider.id === keyProvider)?.display;

  const choose = (provider: string, protocol: "openai" | "anthropic" | null) => {
    setQuery("");
    setDraft(EMPTY_DRAFT);
    setKeyProvider(provider);
    setCustomProtocol(protocol);
    setStep("credential");
  };

  const resetToPick = () => {
    probeRunId.current += 1;
    setStep("pick");
    setKeyProvider(null);
    setCustomProtocol(null);
    setDraft(EMPTY_DRAFT);
    setCreated(null);
    setProbeResult(null);
    setProbeBusy(false);
    setRemoveError(null);
  };

  const providerModels = probeTargetsFor(
    registry.data,
    created?.connection.provider ?? "",
  );

  return (
    <>
    <Modal
      onEscapeKeyDown={(event) => {
        if (query !== "") {
          event.preventDefault();
          setQuery("");
        }
      }}
      title={
        step === "pick"
          ? "Add a provider"
          : step === "result"
            ? probeBusy
              ? `Testing ${created?.display ?? "connection"}…`
              : probeResult?.ok
                ? `${created?.display ?? "Provider"} connected`
                : `${created?.display ?? "Provider"} test failed`
            : customProtocol !== null
              ? "Add a custom endpoint"
              : keyProvider === "opencode"
                ? "Add OpenCode"
                : `Add an API key${chosenLabel ? ` · ${chosenLabel}` : ""}`
      }
      open={open}
      variant="dialog"
      width={step === "pick" ? "2xl" : "md"}
      description={
        step === "pick"
          ? "Sign in to a subscription, paste an API key, or point the gateway at your own endpoint."
          : undefined
      }
      onClose={onClose}
      footer={
        step === "result" && created ? (
          probeBusy ? (
            <Button variant="quiet" onClick={onClose}>
              Close
            </Button>
          ) : probeResult?.ok ? (
            <>
              <Button variant="quiet" onClick={resetToPick}>
                Add another
              </Button>
              <Button variant="secondary" onClick={() => setModelProbe(true)}>
                Test models
              </Button>
              <Button variant="primary" onClick={onClose}>
                Skip and finish
              </Button>
            </>
          ) : (
            <>
              <Button
                variant="danger"
                loading={removeAndRetry.isPending}
                disabled={removeAndRetry.isPending}
                onClick={() => removeAndRetry.mutate(created.connection.id)}
                className="mr-auto"
              >
                Remove and re-enter
              </Button>
              <Button
                variant="secondary"
                disabled={removeAndRetry.isPending}
                onClick={() => void runProbe(created.connection.id)}
              >
                Retry test
              </Button>
              <Button
                variant="quiet"
                disabled={removeAndRetry.isPending}
                onClick={onClose}
              >
                Keep and close
              </Button>
            </>
          )
        ) : null
      }
      subHeader={
        step === "pick" ? (
          <div className="flex flex-col gap-2.5">
            <SearchField
              value={query}
              onChange={setQuery}
              label="Search providers"
              placeholder="Search providers…"
            />
            <Segmented<PickerCategory>
              options={[
                { id: "all", label: "All" },
                { id: "signin", label: "Sign in" },
                { id: "key", label: "API key" },
                { id: "custom", label: "Your endpoint" },
              ]}
              value={category}
              onChange={setCategory}
              ariaLabel="Filter providers by way in"
            />
          </div>
        ) : null
      }
    >
      {step === "pick" ? (
        <div className="flex flex-col gap-6">
          <div className="flex flex-col gap-6">
            {noMatch ? (
              <div className="flex flex-col items-start gap-2 rounded-2xl bg-surface-2 px-4 py-6">
                <p className="text-body text-muted">
                  No provider matches <span className="text-fg">“{query.trim()}”</span>.
                </p>
                <Button variant="quiet" size="sm" onClick={() => setQuery("")}>
                  Clear search
                </Button>
              </div>
            ) : (
              <>
                {category === "all" || category === "custom" ? (
                  <section className="flex flex-col gap-2">
                    <SectionHeading
                      title="Your own endpoint"
                      caption="Any server you run — Ollama, vLLM, LiteLLM, a proxy"
                    />
                    <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                      {(
                        [
                          {
                            protocol: "openai",
                            title: "OpenAI-compatible",
                            line: "Chat completions: Ollama, vLLM, LiteLLM",
                          },
                          {
                            protocol: "anthropic",
                            title: "Anthropic Messages",
                            line: "Messages format: a proxy or a local server",
                          },
                        ] as const
                      ).map((item) => (
                        <ProviderCard
                          key={item.protocol}
                          provider=""
                          title={item.title}
                          line={item.line}
                          scope="none"
                          onClick={() => choose(item.protocol, item.protocol)}
                        />
                      ))}
                    </div>
                  </section>
                ) : null}

                {category === "all" || category === "signin" ? (
                  <section className="flex flex-col gap-2">
                    <SectionHeading title="Sign in" caption="Use a plan or account you already have" />
                    {signIn.length === 0 ? (
                      <p className="px-1 text-body text-muted">No sign-in provider matches.</p>
                    ) : (
                      <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 md:grid-cols-3">
                        {signIn.map((provider) => {
                          const spec = providers.find((row) => row.id === provider.id);
                          return (
                            <ProviderCard
                              key={provider.id}
                              provider={provider.id}
                              title={provider.display}
                              line={
                                provider.id === "openrouter"
                                  ? "Sign in, or paste an API key"
                                  : isAntigravity(provider.id)
                                    ? "Sign in with Google Code Assist"
                                    : provider.flow === "device_code"
                                      ? "Sign in with a device code"
                                      : "Sign in through your browser"
                              }
                              scope={spec?.scope ?? "none"}
                              onClick={() => onChooseOAuth(provider)}
                            />
                          );
                        })}
                      </div>
                    )}
                  </section>
                ) : null}

                {category === "all" || category === "key" ? (
                  <section className="flex flex-col gap-2">
                    <SectionHeading title="API key" caption="A key from the provider's own console" />
                    {keyMatches.length === 0 ? (
                      <p className="px-1 text-body text-muted">No API-key provider matches.</p>
                    ) : (
                      <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 md:grid-cols-3">
                        {keyMatches.map((provider) => (
                          <ProviderCard
                            key={provider.id}
                            provider={provider.id}
                            title={provider.display}
                            line={
                              provider.kind === "oauth"
                                ? "Paste a key, or sign in"
                                : providerMeta(provider)
                            }
                            scope={provider.scope}
                            onClick={() => choose(provider.id, null)}
                          />
                        ))}
                      </div>
                    )}
                  </section>
                ) : null}
              </>
            )}
          </div>

          <p className="text-caption leading-relaxed text-muted">
            Missing a provider?{" "}
            <a
              className="text-fg underline underline-offset-2 hover:text-muted"
              href="https://github.com/centopw/RRouter/issues/new?template=provider-api.yml"
              target="_blank"
              rel="noreferrer"
            >
              request an API provider
            </a>{" "}
            ·{" "}
            <a
              className="text-fg underline underline-offset-2 hover:text-muted"
              href="https://github.com/centopw/RRouter/issues/new?template=provider-oauth.yml"
              target="_blank"
              rel="noreferrer"
            >
              request an OAuth provider
            </a>
            . Keys are stored encrypted and never returned by the API.
          </p>
        </div>
      ) : null}

      {step === "credential" ? (
        <div className="flex flex-col gap-4">
          {keyProvider === "opencode" ? <OpenCodeGuide onCloseDialog={onClose} /> : null}
          <ApiKeyForm
            providers={keyProviders}
            allProviders={providers}
            fixedProvider={keyProvider}
            customProtocol={customProtocol}
            draft={draft}
            onDraftChange={setDraft}
            onBack={resetToPick}
            onSaved={(connection, display) => {
              setCreated({ connection, display });
              setStep("result");
              onAccountCreated(connection);
              void runProbe(connection.id);
            }}
          />
        </div>
      ) : null}

      {step === "result" && created ? (
        <AddTestResultPanel
          connection={created.connection}
          display={created.display}
          busy={probeBusy}
          result={probeResult}
          removeError={removeError}
          onTestModels={() => setModelProbe(true)}
        />
      ) : null}
    </Modal>
    {modelProbe && created ? (
      <ProbeDialog models={providerModels} onClose={() => setModelProbe(false)} />
    ) : null}
    </>
  );
}

function AddTestResultPanel({
  connection,
  display,
  busy,
  result,
  removeError,
  onTestModels,
}: {
  connection: Connection;
  display: string;
  busy: boolean;
  result: ConnectionTestResult | null;
  removeError: unknown;
  onTestModels?: () => void;
}) {
  const accountName = connection.name ?? display;

  if (busy || !result) {
    return (
      <div className="flex flex-col gap-3" role="status" aria-live="polite">
        <div className="flex items-center gap-3.5 rounded-2xl bg-surface-2 px-4 py-4">
          <ProviderLogo provider={connection.provider} size={44} />
          <div className="min-w-0 flex-1">
            <p className="truncate text-body font-semibold text-fg">{accountName}</p>
            <p className="mt-0.5 flex items-center gap-1.5 text-caption text-muted">
              <Dot tone="muted" />
              <span>Saved. Sending one live test request…</span>
            </p>
          </div>
          <span
            aria-hidden
            className="size-5 shrink-0 animate-spin rounded-full border-2 border-surface-3 border-t-fg"
          />
        </div>
      </div>
    );
  }

  if (result.ok) {
    return (
      <div className="flex flex-col gap-3" role="status" aria-live="polite">
        <div className="flex items-center gap-3.5 rounded-2xl bg-[var(--color-pos-tint)] px-4 py-4">
          <ProviderLogo provider={connection.provider} size={44} />
          <div className="min-w-0 flex-1">
            <p className="truncate text-body font-semibold text-fg">{accountName}</p>
            <p className="mt-0.5 flex flex-wrap items-center gap-x-1.5 text-caption text-[var(--color-pos-ink)] tnum">
              <span className="font-semibold">Connected</span>
              <span aria-hidden>·</span>
              <span>answers in {ms(result.latency_ms)}</span>
              <span aria-hidden>·</span>
              <span>HTTP {result.status}</span>
            </p>
          </div>
          <CheckCircle size={26} aria-hidden className="shrink-0 text-[var(--color-pos)]" />
        </div>
        <p className="text-caption leading-relaxed text-muted">
          Requests can route through this account now. The key stays encrypted on the gateway and
          is never returned by the API.
          {onTestModels ? (
            <>
              {" "}
              Optional next step:{" "}
              <button
                type="button"
                onClick={onTestModels}
                className="text-fg underline underline-offset-2 hover:text-muted"
              >
                test its models
              </button>{" "}
              to measure context, output and tool support — or skip it and finish.
            </>
          ) : null}
        </p>
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-3" role="alert">
      <div className="flex items-start gap-3.5 rounded-2xl bg-[var(--color-neg-tint)] px-4 py-4">
        <ProviderLogo provider={connection.provider} size={44} />
        <div className="min-w-0 flex-1">
          <p className="text-body font-semibold text-[var(--color-neg-ink)]">
            Test failed{result.status ? ` · HTTP ${result.status}` : ""}
          </p>
          <p className="mt-0.5 text-caption text-[var(--color-neg-ink)]">
            The account is saved, but a live request did not answer.
          </p>
          {result.error ? (
            <p className="mt-1 break-words font-mono text-caption text-[var(--color-neg-ink)]">
              {result.error}
            </p>
          ) : null}
        </div>
        <WarningCircle
          size={24}
          aria-hidden
          className="shrink-0 text-[var(--color-neg)]"
        />
      </div>
      <p className="text-caption leading-relaxed text-muted">
        Remove and re-enter the key if it has a typo, retry the test, or keep the account and fix
        its address later.
      </p>
      {removeError ? <ErrorNote error={removeError} /> : null}
    </div>
  );
}

function SectionHeading({ title, caption }: { title: string; caption: string }) {
  return (
    <div className="flex flex-col gap-0.5 px-0.5">
      <h3 className="text-body font-semibold text-fg">{title}</h3>
      <span className="text-caption text-muted">{caption}</span>
    </div>
  );
}

function ProviderCard({
  provider,
  title,
  line,
  scope,
  onClick,
}: {
  provider: string;
  title: string;
  line: string;
  scope: ModelProvider["scope"];
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="group flex h-full w-full items-center gap-3 rounded-2xl bg-surface-2 p-3 text-left transition-colors hover:bg-surface-3 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
    >
      <ProviderLogo provider={provider} size={38} />
      <span className="min-w-0 flex-1">
        <span className="flex min-w-0 items-center gap-1.5">
          <span className="truncate text-body font-semibold text-fg">{title}</span>
          {scope === "none" ? null : (
            <Badge tone="pos" shape="pill" size="sm" className="shrink-0">
              {scope === "team" ? "Connected · team" : "Connected"}
            </Badge>
          )}
        </span>
        <span className="mt-0.5 block truncate text-caption text-muted">{line}</span>
      </span>
      <ArrowRight
        size={15}
        aria-hidden
        className="shrink-0 text-muted transition-colors group-hover:text-fg"
      />
    </button>
  );
}

function OpenCodeGuide({ onCloseDialog }: { onCloseDialog: () => void }) {
  return (
    <details className="rounded-[var(--radius-card)] border border-line bg-surface-2/60">
      <summary className="cursor-pointer list-none px-3 py-2 text-small font-medium text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]">
        OpenCode plans — free models, pay-as-you-go, Go
      </summary>
      <div className="flex flex-col gap-2 border-t border-line px-3 py-3">
        <p className="text-caption leading-relaxed text-muted">
          OpenCode serves its models over an OpenAI-compatible API. For zero-price free models,
          use{" "}
          <Link
            to="/free-mode"
            onClick={onCloseDialog}
            className="font-medium text-[var(--color-accent-text)] underline-offset-2 hover:underline"
          >
            Free mode
          </Link>{" "}
          — it discovers and routes them automatically. Add an OpenCode Console API key here for
          pay-as-you-go credits or a Go plan.
        </p>
        {[
          {
            title: "Pay as you go",
            meta: "Console credits",
            body: "Buy credits in the OpenCode Console and create an API key. Billing is per request, with no monthly subscription.",
          },
          {
            title: "Go / Go Plus / Go Teams",
            meta: "$10 / $40 / $20 per member monthly",
            body: "Subscription access to the Go model list with 5-hour, weekly and monthly allowances.",
          },
        ].map((plan) => (
          <div key={plan.title} className="text-caption leading-relaxed">
            <span className="font-medium text-fg">{plan.title}</span>
            <span className="text-faint"> · {plan.meta}</span>
            <span className="block text-muted">{plan.body}</span>
          </div>
        ))}
        <div className="flex flex-wrap items-center gap-3 text-caption">
          <a
            className="text-muted underline underline-offset-2 hover:text-fg"
            href="https://opencode.ai/console"
            target="_blank"
            rel="noreferrer"
          >
            Create an OpenCode API key →
          </a>
          <a
            className="text-muted underline underline-offset-2 hover:text-fg"
            href="https://opencode.ai/docs/go"
            target="_blank"
            rel="noreferrer"
          >
            Go plans and limits
          </a>
        </div>
      </div>
    </details>
  );
}

export function customProviderBody(input: {
  name: string;
  code: string;
  baseUrl: string;
  dialect: "openai" | "anthropic";
}) {
  return {
    name: input.name.trim(),
    code: input.code.trim(),
    base_url: input.baseUrl.trim(),
    dialect: input.dialect,
  };
}

export function customProviderConnectionBody(input: {
  providerId: string;
  name: string;
  apiKey: string;
  teamId: string;
}) {
  return {
    provider: input.providerId,
    auth_type: "api_key",
    name: input.name.trim() || null,
    team_id: input.teamId === "" ? null : input.teamId,
    credentials: { api_key: input.apiKey },
  };
}

function ApiKeyForm({
  providers,
  allProviders,
  fixedProvider,
  customProtocol,
  draft,
  onDraftChange,
  onBack,
  onSaved,
}: {
  providers: ModelProvider[];
  allProviders: ModelProvider[];
  fixedProvider: string | null;
  customProtocol: "openai" | "anthropic" | null;
  draft: DraftFields;
  onDraftChange: (next: DraftFields) => void;
  onBack: () => void;
  onSaved: (connection: Connection, display: string) => void;
}) {
  const { invalidate } = useInvalidateProviders();
  const teams = useTeams();
  const teamList = teams.data ?? [];
  const [provider, setProvider] = useState(fixedProvider ?? providers[0]?.id ?? "");
  const [key, setKey] = useState("");
  const [overrideOpen, setOverrideOpen] = useState(false);
  const [error, setError] = useState<unknown>(null);

  useEffect(() => {
    if (fixedProvider) setProvider(fixedProvider);
  }, [fixedProvider]);

  const isCustom = customProtocol !== null;
  const selected = providers.find((p) => p.id === (fixedProvider ?? provider));
  const selectedId = selected?.id ?? "";

  const fixedDisplay = selected?.display;
  const requiresBaseUrl = selected?.requires_base_url_override === true;
  const example = selected?.base_url_example ?? "https://<resource>.openai.azure.com";
  const baseProblem = baseUrlProblem(draft.baseUrl, requiresBaseUrl);
  const protocol = customProtocol === null ? null : protocolLabel(customProtocol);
  const publishedDefault = publishedDefaultUrl(selected);
  const effectiveUrl = draft.baseUrl.trim() !== "" ? draft.baseUrl.trim() : publishedDefault;
  const providerName = draft.name.trim();
  const selfId = isCustom ? (draft.providerId || null) : (selected?.id ?? null);
  const takenCodes = takenProviderSegments(allProviders, selfId);
  const code = draft.codeEdited
    ? draft.code
    : isCustom
      ? suggestProviderCode(draft.name, takenCodes)
      : (selected?.code ?? "");
  const codeIssue = codeProblemFor(code, allProviders, selfId);
  const codeChanged = !isCustom && selected !== undefined && code.trim() !== (selected.code ?? "");
  const needsName = isCustom && providerName === "";
  const needsBaseUrl = isCustom && draft.baseUrl.trim() === "";
  const plan = customProviderPlan(draft, { name: providerName, baseUrl: draft.baseUrl });

  const save = useMutation({
    mutationFn: async (): Promise<Connection> => {
      if (customProtocol !== null) {
        let held: HeldProvider = {
          providerId: draft.providerId,
          providerCode: draft.providerCode,
          providerDisplay: draft.providerDisplay,
          providerBaseUrl: draft.providerBaseUrl,
        };
        if (plan === "create") {
          const created = await api.post<ModelProvider>(
            "/api/models/providers",
            customProviderBody({
              name: providerName,
              code,
              baseUrl: draft.baseUrl,
              dialect: customProtocol,
            }),
          );
          held = {
            providerId: created.id,
            providerCode: code.trim(),
            providerDisplay: created.display ?? providerName,
            providerBaseUrl: draft.baseUrl.trim(),
          };
          onDraftChange({ ...draft, ...held, providerStuck: false });
        } else if (code.trim() !== held.providerCode) {
          await api.patch<ModelProvider>(
            `/api/models/providers/${encodeURIComponent(held.providerId)}`,
            { code: code.trim() },
          );
          held = { ...held, providerCode: code.trim() };
          onDraftChange({ ...draft, ...held });
        }
        try {
          return await api.post<Connection>(
            "/api/connections",
            customProviderConnectionBody({
              providerId: held.providerId,
              name: providerName,
              apiKey: key,
              teamId: draft.team,
            }),
          );
        } catch (failure) {
          try {
            await api.del(`/api/models/providers/${encodeURIComponent(held.providerId)}`);
            onDraftChange({
              ...draft,
              providerId: "",
              providerCode: "",
              providerDisplay: "",
              providerBaseUrl: "",
              providerStuck: false,
            });
          } catch {
            onDraftChange({ ...draft, ...held, providerStuck: true });
          }
          throw failure;
        }
      }
      if (selected && codeChanged) {
        await api.patch<ModelProvider>(
          `/api/models/providers/${encodeURIComponent(selected.id)}`,
          { code: code.trim() },
        );
      }
      return api.post<Connection>("/api/connections", {
        provider,
        auth_type: "api_key",
        name: providerName || null,
        team_id: draft.team === "" ? null : draft.team,
        credentials: {
          api_key: key,
          ...(draft.baseUrl.trim() ? { base_url_override: draft.baseUrl.trim() } : {}),
        },
      });
    },
    onSuccess: (conn) => {
      setKey("");
      if (draft.providerStuck) onDraftChange({ ...draft, providerStuck: false });
      invalidate();
      onSaved(conn, isCustom ? providerName : (fixedDisplay ?? conn.provider));
    },
    onError: setError,
  });

  const ready =
    provider !== "" &&
    key !== "" &&
    !needsName &&
    !needsBaseUrl &&
    baseProblem === null &&
    codeIssue === null &&
    plan !== "blocked" &&
    !save.isPending;

  const missing: string[] = [];
  if (provider === "") missing.push("a provider");
  if (needsName) missing.push("a name");
  if (needsBaseUrl) missing.push("an address");
  if (key === "") missing.push("an API key");
  if (isCustom) {
    if (codeIssue !== null && providerName !== "") {
      missing.push(code.trim() === "" ? "a provider code" : "a valid provider code");
    }
  } else if (codeIssue !== null) {
    missing.push("a valid provider code");
  }
  if (baseProblem !== null && !needsBaseUrl) missing.push("a valid address");

  return (
    <form
      className="flex flex-col gap-3"
      onSubmit={(e) => {
        e.preventDefault();
        if (!ready) return;
        save.mutate();
      }}
    >
      <div className="flex items-center gap-2.5">
        <button
          type="button"
          onClick={onBack}
          disabled={save.isPending}
          aria-label="Back to providers"
          className="flex size-11 shrink-0 items-center justify-center rounded-xl bg-surface-2 text-muted transition-colors hover:bg-surface-3 hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)] disabled:opacity-50"
        >
          <ArrowLeft size={16} aria-hidden />
        </button>
        <ProviderLogo provider={isCustom ? "" : selectedId} size={38} />
        <p className="min-w-0 text-caption leading-relaxed text-muted">
          {isCustom
            ? "Any server that speaks this protocol; the gateway adds the rest."
            : selected?.kind === "oauth"
              ? "Paste a key, or sign in from the provider list instead."
              : "Paste the key this account will use."}
        </p>
      </div>

      {fixedProvider === null ? (
        <Field label={isCustom ? "Protocol" : "Provider"}>
          <Select
            value={provider}
            onChange={setProvider}
            ariaLabel="api key provider"
            className="h-10 rounded-xl"
          >
            {providers.map((p) => (
              <option key={p.id} value={p.id}>
                {p.display} · {p.code}
              </option>
            ))}
          </Select>
        </Field>
      ) : fixedProvider === "opencode" ? (
        <p className="rounded-xl bg-surface-2 px-3 py-2 text-caption leading-relaxed text-muted">
          OpenCode Console key for pay-as-you-go or Go. Free models live under Free mode.
        </p>
      ) : null}

      {isCustom ? (
        <Field
          label="Provider name"
          hint={`Shown in Providers and Models; the protocol stays ${protocol}.`}
        >
          <Input
            value={draft.name}
            onChange={(name) => {
              onDraftChange({ ...draft, name });
              setError(null);
            }}
            placeholder="Acme Gateway"
            ariaLabel="provider name"
            className="h-11 rounded-xl"
            autoFocus
          />
        </Field>
      ) : null}

      {isCustom || requiresBaseUrl ? (
        <Field
          label={isCustom ? "Address" : "Resource base URL"}
          hint={
            requiresBaseUrl
              ? `Your deployment's endpoint, for example ${example}. The gateway keeps the provider's API path.`
              : "Root of the API this endpoint serves."
          }
          error={baseProblem ?? undefined}
        >
          <Input
            value={draft.baseUrl}
            onChange={(baseUrl) => {
              onDraftChange({ ...draft, baseUrl });
              setError(null);
            }}
            placeholder={requiresBaseUrl ? example : "https://api.example.com/v1"}
            ariaLabel="base url"
            mono
            className="h-11 rounded-xl"
          />
        </Field>
      ) : null}

      <Field label="API key" hint="Stored encrypted; tested straight after saving.">
        <Input
          value={key}
          onChange={(next) => {
            setKey(next);
            setError(null);
          }}
          type="password"
          placeholder="sk-…"
          ariaLabel="api key"
          className="h-11 rounded-xl"
          autoFocus={!isCustom}
        />
      </Field>

      {isCustom ? (
        <Field
          label="Provider code"
          hint={
            <>
              The short name this endpoint answers to in model refs, such as{" "}
              <span className="font-mono text-fg">main/{code.trim() || "acme"}/model-name</span>.
              Filled in from the name; change it if you prefer.
            </>
          }
          error={code.trim() === "" ? undefined : (codeIssue ?? undefined)}
        >
          <Input
            value={code}
            onChange={(next) => {
              onDraftChange({ ...draft, code: next, codeEdited: true });
              setError(null);
            }}
            placeholder="acme"
            ariaLabel="provider code"
            mono
            className="h-11 rounded-xl"
          />
        </Field>
      ) : null}

      {!isCustom ? (
        <Field label="Label" optional hint="How this account appears in the list.">
          <Input
            value={draft.name}
            onChange={(name) => onDraftChange({ ...draft, name })}
            placeholder="production-key"
            ariaLabel="account label"
            className="h-10 rounded-xl"
          />
        </Field>
      ) : null}

      {teamList.length > 0 ? (
        <Field
          label="Owner"
          hint="Team accounts serve that team's keys; shared serves instance-wide keys."
        >
          <Select
            value={draft.team}
            onChange={(team) => onDraftChange({ ...draft, team })}
            ariaLabel="connection owner team"
            className="h-10 rounded-xl"
          >
            <option value="">Shared / instance-wide</option>
            {teamList.map((row) => (
              <option key={row.id} value={row.id}>
                {row.name}
              </option>
            ))}
          </Select>
        </Field>
      ) : null}

      {isCustom ? null : (
        <details className="group rounded-2xl bg-surface-2">
          <summary className="flex cursor-pointer list-none items-center justify-between gap-3 px-3 py-2.5 text-small font-medium text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]">
            <span>Advanced</span>
            <span className="text-caption font-normal text-muted">endpoint · provider code</span>
          </summary>
          <div className="flex flex-col gap-3 px-3 pb-3">
            {!requiresBaseUrl ? (
              <div className="flex min-w-0 flex-col gap-1">
                <span className="text-caption font-semibold text-ink-soft">
                  Endpoint this account calls
                </span>
                <span className="break-all font-mono text-small text-fg">
                  {effectiveUrl ?? <span className="text-faint">endpoint not published</span>}
                </span>
                <span className="text-caption text-faint">
                  {draft.baseUrl.trim() !== ""
                    ? "This account's override"
                    : publishedDefault
                      ? "The provider's published endpoint"
                      : "The gateway uses its compiled route for this provider."}
                </span>
                {overrideOpen || draft.baseUrl.trim() !== "" ? (
                  <div className="mt-2">
                    <Field
                      label="Base URL override"
                      optional
                      hint="For a self-hosted or proxy endpoint."
                      error={baseProblem ?? undefined}
                    >
                      <Input
                        value={draft.baseUrl}
                        onChange={(baseUrl) => {
                          onDraftChange({ ...draft, baseUrl });
                          setError(null);
                        }}
                        placeholder="https://api.example.com/v1"
                        ariaLabel="base url override"
                        mono
                        className="h-10 rounded-xl"
                      />
                    </Field>
                  </div>
                ) : (
                  <button
                    type="button"
                    onClick={() => setOverrideOpen(true)}
                    className="mt-0.5 self-start text-caption text-muted underline underline-offset-2 hover:text-fg"
                  >
                    Customise for this account
                  </button>
                )}
              </div>
            ) : null}

            <div
              className={
                requiresBaseUrl
                  ? "flex flex-col gap-2"
                  : "flex flex-col gap-2 border-t border-line pt-3"
              }
            >
              <Field
                label="Provider code"
                hint={`The ${selected?.display ?? "provider"} segment in model refs like main/${code.trim() || "code"}/model-name`}
              >
                <Input
                  value={code}
                  invalid={Boolean(codeIssue) && code.trim() !== ""}
                  onChange={(next) => {
                    onDraftChange({ ...draft, code: next, codeEdited: true });
                    setError(null);
                  }}
                  placeholder={selected?.code ?? "code"}
                  ariaLabel="provider code"
                  disabled={!selected}
                  mono
                  className="h-10 max-w-[180px] rounded-xl"
                />
              </Field>
              <p className="text-caption text-faint">
                lowercase a–z, 0–9, “-”, “_” or “.” · 1–16 characters · unique across providers.
                Changing it changes every ref built from this provider.
              </p>
              {codeIssue && code.trim() !== "" ? (
                <span role="alert" className="text-caption text-neg">
                  {codeIssue}
                </span>
              ) : null}
            </div>
          </div>
        </details>
      )}

      {error ? <ErrorNote error={error} /> : null}
      {isCustom && draft.providerStuck ? (
        <p className="text-caption leading-relaxed text-[var(--color-neg-ink)]" role="status">
          “{draft.providerDisplay}” was created but its account could not be saved, and it could
          not be removed.{" "}
          {plan === "blocked"
            ? "Its name or address changed since, so delete it under Provider codes before adding this endpoint again."
            : "Saving again with the same name and address reuses that provider."}
        </p>
      ) : null}

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-4">
        <p className="min-w-0 text-caption text-muted" role="status">
          {!save.isPending && missing.length > 0
            ? `Still needed: ${missing.join(", ")}.`
            : null}
        </p>
        <Button type="submit" variant="primary" loading={save.isPending} disabled={!ready}>
          {isCustom ? "Add endpoint and test" : "Save and test"}
        </Button>
      </div>
    </form>
  );
}

export function ProviderCodesCard({
  providers,
  embedded = false,
}: {
  providers: ModelProvider[];
  embedded?: boolean;
}) {
  const { invalidate } = useInvalidateProviders();
  const [editing, setEditing] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [confirming, setConfirming] = useState<string | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [codeEdited, setCodeEdited] = useState(false);
  const [creating, setCreating] = useState(false);
  const [form, setForm] = useState({
    name: "",
    code: "",
    base_url: "",
    dialect: "openai" as "openai" | "anthropic",
  });

  const save = useMutation({
    mutationFn: (row: { id: string; code: string }) =>
      api.patch(`/api/models/providers/${encodeURIComponent(row.id)}`, { code: row.code }),
    onSuccess: () => {
      setEditing(null);
      setError(null);
      invalidate();
    },
    onError: setError,
  });

  const create = useMutation({
    mutationFn: () =>
      api.post("/api/models/providers", {
        name: form.name.trim(),
        ...(form.code.trim() ? { code: form.code.trim() } : {}),
        base_url: form.base_url.trim(),
        dialect: form.dialect,
      }),
    onSuccess: () => {
      setCreating(false);
      setCodeEdited(false);
      setForm({ name: "", code: "", base_url: "", dialect: "openai" });
      setError(null);
      invalidate();
    },
    onError: setError,
  });

  const remove = useMutation({
    mutationFn: (id: string) => api.del(`/api/models/providers/${encodeURIComponent(id)}`),
    onSuccess: () => {
      setError(null);
      invalidate();
    },
    onError: setError,
  });

  const createReady = form.name.trim() !== "" && form.base_url.trim() !== "" && !create.isPending;
  const takenCodes = takenProviderSegments(providers, null);
  const newProviderButton = (
    <Button variant="quiet" onClick={() => setCreating((open) => !open)}>
      {creating ? "Cancel" : "New provider"}
    </Button>
  );

  return (
    <div className={embedded ? "" : "mb-4"}>
      <Card className={embedded ? "border-0" : undefined}>
        {embedded ? (
          <div className="flex justify-end pb-3">{newProviderButton}</div>
        ) : (
          <CardHeader title="Provider codes" action={newProviderButton} />
        )}
        <div className={embedded ? "" : "px-5 pb-4"}>
          {embedded ? null : (
            <p className="mb-3 text-small text-muted">
              A model reference is <span className="font-mono">group/code/model</span>; the code is
              unique across every provider, so two providers serving the same model id can never be
              confused.
            </p>
          )}
          {error ? (
            <div className="mb-3">
              <ErrorNote error={error} />
            </div>
          ) : null}
          {creating ? (
            <form
              className="mb-4 grid gap-3 rounded-[var(--radius-card)] border border-line bg-surface-2/60 p-3 sm:grid-cols-2"
              onSubmit={(event) => {
                event.preventDefault();
                if (createReady) create.mutate();
              }}
            >
              <Field label="Name" hint="Shown in every provider list">
                <Input
                  value={form.name}
                  onChange={(name) =>
                    setForm((f) => ({
                      ...f,
                      name,
                      ...(codeEdited ? {} : { code: suggestProviderCode(name, takenCodes) }),
                    }))
                  }
                  placeholder="Acme Gateway"
                  ariaLabel="provider name"
                />
              </Field>
              <Field label="Code" hint="Optional; filled in from the name">
                <Input
                  value={form.code}
                  onChange={(code) => {
                    setCodeEdited(true);
                    setForm((f) => ({ ...f, code }));
                  }}
                  placeholder="acme"
                  ariaLabel="provider code"
                  mono
                />
              </Field>
              <Field label="Base URL" hint="Origin or /v1 root of the chat API">
                <Input
                  value={form.base_url}
                  onChange={(base_url) => setForm((f) => ({ ...f, base_url }))}
                  placeholder="https://api.acme.example/v1"
                  ariaLabel="provider base url"
                  mono
                />
              </Field>
              <Field label="Protocol" hint="What the endpoint speaks">
                <Select
                  value={form.dialect}
                  onChange={(dialect) =>
                    setForm((f) => ({ ...f, dialect: dialect as "openai" | "anthropic" }))
                  }
                  ariaLabel="provider protocol"
                >
                  <option value="openai">OpenAI-compatible</option>
                  <option value="anthropic">Anthropic Messages</option>
                </Select>
              </Field>
              <div className="flex justify-end sm:col-span-2">
                <Button type="submit" variant="primary" loading={create.isPending} disabled={!createReady}>
                  Add provider
                </Button>
              </div>
            </form>
          ) : null}
          <ul className="divide-y divide-line">
            {providers.map((provider) => (
              <li
                key={provider.id}
                className="flex flex-wrap items-center gap-2 py-2 first:pt-0 last:pb-0"
              >
                <ProviderIcon provider={provider.id} size={17} />
                <span className="min-w-0 break-words font-medium">{provider.display}</span>
                <span className="font-mono text-caption text-faint">{provider.id}</span>
                {provider.custom ? <Badge tone="accent">custom</Badge> : null}
                <span className="ml-auto flex items-center gap-3">
                  {editing === provider.id ? (
                    <>
                      <Input
                        value={draft}
                        onChange={setDraft}
                        ariaLabel={`Code for ${provider.display}`}
                        mono
                        className="w-28"
                        onKeyDown={(event) => {
                          if (event.key === "Enter" && !save.isPending && draft.trim() !== "") {
                            save.mutate({ id: provider.id, code: draft.trim() });
                          } else if (event.key === "Escape") {
                            setEditing(null);
                          }
                        }}
                      />
                      <button
                        type="button"
                        className="inline-flex h-6 max-sm:h-11 items-center rounded-[var(--radius-input)] px-1.5 text-caption underline underline-offset-2 disabled:opacity-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                        disabled={save.isPending || draft.trim() === ""}
                        onClick={() => save.mutate({ id: provider.id, code: draft.trim() })}
                      >
                        save
                      </button>
                      <button
                        type="button"
                        className="inline-flex h-6 max-sm:h-11 items-center rounded-[var(--radius-input)] px-1.5 text-caption text-muted underline underline-offset-2 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                        onClick={() => setEditing(null)}
                      >
                        cancel
                      </button>
                    </>
                  ) : (
                    <>
                      <code className="rounded bg-surface-3 px-1.5 py-0.5 font-mono text-caption">
                        {provider.code}
                      </code>
                      <button
                        type="button"
                        className="inline-flex h-6 max-sm:h-11 items-center rounded-[var(--radius-input)] px-1.5 text-caption underline underline-offset-2 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                        onClick={() => {
                          setEditing(provider.id);
                          setDraft(provider.code);
                          setError(null);
                        }}
                      >
                        edit
                      </button>
                      {provider.custom ? (
                        <button
                          type="button"
                          className="inline-flex h-6 max-sm:h-11 items-center rounded-[var(--radius-input)] px-1.5 text-caption text-neg underline underline-offset-2 disabled:opacity-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                          disabled={remove.isPending}
                          onClick={() => {
                            if (confirming === provider.id) {
                              setConfirming(null);
                              remove.mutate(provider.id);
                            } else {
                              setConfirming(provider.id);
                            }
                          }}
                        >
                          {confirming === provider.id ? "confirm remove" : "remove"}
                        </button>
                      ) : null}
                    </>
                  )}
                </span>
              </li>
            ))}
          </ul>
        </div>
      </Card>
    </div>
  );
}
