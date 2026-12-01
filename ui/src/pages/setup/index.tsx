import { useEffect, useRef, useState } from "react";
import { ArrowRight, Check, CheckCircle, Key } from "@phosphor-icons/react";
import { useNavigate } from "react-router-dom";
import { BrandMark } from "../../components/brand-mark";
import { OAuthDialog } from "../../components/oauth-dialog";
import { ProviderIcon } from "../../components/provider-icon";
import { Button, ErrorNote, Field, Select, cx } from "../../components/ui";
import type { NewKey, OAuthProvider } from "../../lib/api";
import { useConnections, useModelProviders, useOAuthProviders } from "../../lib/queries";
import { ms } from "../../lib/format";
import { KeyCreatedStep, KeyStep } from "./key";
import { RequestStep, type Receipt } from "./request";
import { ApiKeyStep } from "./signin";

type Account = { provider: string; label: string };
type Step = "choose" | "apikey" | "key" | "save-key" | "request" | "done";

const steps = ["Provider account", "Client key", "First request"];
const titles: Record<Step, string> = {
  choose: "Connect a provider",
  apikey: "Add a provider API key",
  key: "Create a client key",
  "save-key": "Save your client key",
  request: "Send your first request",
  done: "Your first request succeeded",
};
const leads: Record<Step, string> = {
  choose: "Choose the account that will serve your model requests.",
  apikey: "Use a key issued by the provider you want to connect.",
  key: "Give your app its own key to call this gateway.",
  "save-key": "The gateway shows the full key once.",
  request: "Test the client key here or run the same request in your own environment.",
  done: "Your client key and model are ready to use together.",
};

export default function Setup() {
  const navigate = useNavigate();
  const [step, setStep] = useState<Step>("choose");
  const [account, setAccount] = useState<Account | null>(null);
  const [key, setKey] = useState<NewKey | null>(null);
  const [receipt, setReceipt] = useState<Receipt | null>(null);
  const [signingIn, setSigningIn] = useState<OAuthProvider | null>(null);
  const [warning, setWarning] = useState<string | null>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const oauth = useOAuthProviders();
  const providers = useModelProviders();
  const connections = useConnections();
  const active = (connections.data ?? []).filter((row) => row.is_active);
  const [existingId, setExistingId] = useState("");
  const existing = active.find((row) => row.id === existingId) ?? active[0];
  const keyProviders = (providers.data ?? []).filter((row) => row.kind === "api_key");
  const stage =
    step === "choose" || step === "apikey" ? 0 : step === "key" || step === "save-key" ? 1 : 2;
  const baseUrl = window.location.origin + "/v1";

  useEffect(() => {
    heading.current?.focus();
  }, [step]);

  function exit(to: string) {
    try {
      window.localStorage.setItem("rrouter:setup-dismissed", "1");
    } catch {
      /* Storage is optional. */
    }
    navigate(to);
  }

  function useAccount(provider: string, label: string, notice: string | null = null) {
    setAccount({ provider, label });
    setWarning(notice);
    setStep(key ? "save-key" : "key");
  }

  return (
    <div className="min-h-dvh bg-bg text-fg">
      <header className="border-b border-line bg-surface">
        <div className="mx-auto flex min-h-16 max-w-[1120px] items-center gap-3 px-4 sm:px-8">
          <BrandMark decorative className="h-7 w-11" />
          <span className="text-lead font-semibold">RRouter</span>
          <span className="border-l border-line pl-3 text-small text-muted">Gateway setup</span>
          <Button variant="quiet" onClick={() => exit("/activity")} className="ml-auto">
            {step === "done" ? "Open dashboard" : "Finish later"}
          </Button>
        </div>
      </header>
      <main className="mx-auto w-full max-w-[1040px] px-4 py-7 sm:px-8 lg:py-12">
        <ol aria-label="Setup progress" className="mb-7 grid grid-cols-3 gap-2 sm:gap-5 lg:mb-10">
          {steps.map((label, index) => {
            const done = index < stage || step === "done";
            return (
              <li
                key={label}
                aria-current={index === stage && !done ? "step" : undefined}
                className={cx(
                  "border-t-2 pt-2 text-small",
                  index <= stage ? "border-accent-text text-fg" : "border-line text-faint",
                )}
              >
                <span className="flex items-center gap-1.5">
                  {done ? (
                    <Check weight="bold" aria-label="Complete" />
                  ) : (
                    <span className="tnum">{index + 1}.</span>
                  )}
                  {label}
                </span>
              </li>
            );
          })}
        </ol>
        <section className="rounded-[var(--radius-card)] border border-line bg-surface p-5 sm:p-8 lg:p-10">
          <h1
            tabIndex={-1}
            ref={heading}
            className="text-title font-semibold tracking-tight outline-none sm:text-display"
          >
            {titles[step]}
          </h1>
          <p className="mb-6 mt-2 max-w-[64ch] text-body text-muted">{leads[step]}</p>
          {step === "choose" && (
            <div className="space-y-5">
              {connections.isError && (
                <ErrorNote error={connections.error} onRetry={() => void connections.refetch()} />
              )}
              {existing && (
                <div className="flex flex-wrap items-end gap-3 rounded-lg border border-line bg-surface-2 p-4">
                  <div className="min-w-0 flex-1">
                    <Field label="Use a connected account">
                      <Select
                        ariaLabel="Connected account"
                        value={existing.id}
                        onChange={setExistingId}
                      >
                        {active.map((row) => (
                          <option key={row.id} value={row.id}>
                            {row.name ?? row.email ?? row.provider}
                          </option>
                        ))}
                      </Select>
                    </Field>
                  </div>
                  <Button
                    variant="primary"
                    onClick={() =>
                      useAccount(
                        existing.provider,
                        existing.name ?? existing.email ?? existing.provider,
                      )
                    }
                  >
                    Use this account
                  </Button>
                </div>
              )}
              <button
                type="button"
                onClick={() => setStep("apikey")}
                className="group flex w-full items-center gap-4 rounded-lg border border-line-strong px-4 py-4 text-left hover:bg-surface-2"
              >
                <Key className="shrink-0 text-accent-text" size={25} />
                <span className="flex-1">
                  <b className="block text-body">Provider API key</b>
                  <span className="text-small text-muted">
                    Connect a service using a key from its dashboard.
                  </span>
                </span>
                <ArrowRight aria-hidden />
              </button>
              {oauth.isLoading && (
                <p role="status" className="text-small text-muted">
                  Loading provider sign-ins…
                </p>
              )}
              {oauth.isError && <ErrorNote error={oauth.error} onRetry={() => void oauth.refetch()} />}
              {!!oauth.data?.length && (
                <div>
                  <h2 className="mb-2 text-body font-semibold">Sign in with a provider</h2>
                  <div className="grid gap-2 sm:grid-cols-2">
                    {oauth.data.map((row) => (
                      <button
                        key={row.id}
                        type="button"
                        onClick={() => setSigningIn(row)}
                        className="flex min-w-0 items-center gap-3 rounded-lg border border-line px-4 py-3 text-left hover:border-line-strong hover:bg-surface-2"
                      >
                        <ProviderIcon provider={row.id} size={22} />
                        <span className="min-w-0 flex-1">
                          <span className="block font-medium">{row.display}</span>
                          <span className="text-caption text-muted">
                            {row.flow === "pkce" ? "Browser sign-in" : "Device code"}
                          </span>
                        </span>
                        <ArrowRight aria-hidden size={16} />
                      </button>
                    ))}
                  </div>
                </div>
              )}
              <Button variant="quiet" onClick={() => exit("/providers")}>
                View all provider options
              </Button>
              <Button
                variant="quiet"
                onClick={() => {
                  setAccount(null);
                  setWarning(null);
                  setStep(key ? "save-key" : "key");
                }}
              >
                Create a client key first
              </Button>
            </div>
          )}
          {signingIn && (
            <OAuthDialog
              provider={signingIn}
              onClose={() => setSigningIn(null)}
              onConnected={(label, notice) => useAccount(signingIn.id, label, notice)}
            />
          )}
          {step === "apikey" && (
            <>
              <ApiKeyStep
                providers={keyProviders}
                pending={providers.isLoading}
                error={providers.error}
                onRetryProviders={() => void providers.refetch()}
                onConnected={(row) => useAccount(row.provider, row.name ?? row.provider)}
              />
              <Button variant="quiet" className="mt-4" onClick={() => setStep("choose")}>
                Choose another method
              </Button>
            </>
          )}
          {step === "key" && (
            <>
              {account && (
                <p role="status" className="mb-4 flex items-center gap-2 text-small">
                  <CheckCircle className="text-pos" /> {account.label} connected
                </p>
              )}
              {warning && (
                <p role="status" className="mb-4 text-small text-warn">
                  {warning}
                </p>
              )}
              <KeyStep
                onBack={() => setStep("choose")}
                onCreated={(created) => {
                  setKey(created);
                  setStep("save-key");
                }}
              />
            </>
          )}
          {step === "save-key" && key && (
            <KeyCreatedStep created={key} baseUrl={baseUrl} onContinue={() => setStep("request")} />
          )}
          {step === "request" && key && (
            <RequestStep
              clientKey={key}
              baseUrl={baseUrl}
              provider={account?.provider}
              onAccounts={() => setStep("choose")}
              onModels={() => exit("/models")}
              onBack={() => setStep("save-key")}
              onFirst={(result) => {
                setReceipt(result);
                setStep("done");
              }}
            />
          )}
          {step === "done" && receipt && (
            <>
              <dl className="mb-5 grid gap-3 rounded-lg border border-line bg-surface-2 p-4 sm:grid-cols-3">
                {[
                  ["Model", receipt.model],
                  ["HTTP status", receipt.status],
                  ["Latency", ms(receipt.latency)],
                ].map(([label, value]) => (
                  <div key={label} className="min-w-0">
                    <dt className="text-caption text-muted">{label}</dt>
                    <dd className="mt-1 break-all font-mono text-body">{value}</dd>
                  </div>
                ))}
              </dl>
              <div className="flex flex-wrap gap-2">
                <Button
                  variant="primary"
                  onClick={() =>
                    exit("/quickstart?model=" + encodeURIComponent(receipt.requestedModel))
                  }
                >
                  Configure a client
                </Button>
                <Button onClick={() => exit("/activity")}>View activity</Button>
              </div>
            </>
          )}
        </section>
      </main>
    </div>
  );
}
