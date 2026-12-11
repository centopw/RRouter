import { useEffect, useId, useState } from "react";
import { CheckCircle } from "@phosphor-icons/react";
import { Badge, Button, CopyButton, Dot, ErrorNote, Field, Modal, cx } from "./ui";
import { ProviderIcon } from "./provider-icon";
import { type OAuthProvider } from "../lib/api";
import { callbackErrorText, callbackProblem, useOAuthFlow } from "../lib/oauth";

const PROVIDER_NOTES: Record<string, string> = {
  "gemini-cli":
    "Sign in with the Google account that has Gemini Code Assist access. This gateway ships no built-in client: set RROUTER_GEMINI_CLI_CLIENT_ID and RROUTER_GEMINI_CLI_CLIENT_SECRET to the installed-app client from the Gemini CLI project. After approval the gateway discovers your Code Assist project and stores it on the connection. Tokens stay on the server.",
  "qwen-code":
    "Qwen Code signs in with a device code: approve the code shown here in your browser, then this dialog finishes on its own. The flow is the one QwenLM's open-source qwen-code CLI publishes (Apache-2.0), and the tokens stay on the server.",
  "google-antigravity":
    "Sign in with the Google account that has Antigravity access. The gateway discovers your Cloud Code Assist project after approval and stores it on the connection; there is no project id to type, and the tokens stay on the server.",
  antigravity:
    "Sign in with the Google account that has Antigravity access. The gateway discovers your Cloud Code Assist project after approval and stores it on the connection; there is no project id to type, and the tokens stay on the server.",
  openrouter:
    "Sign in to OpenRouter to create an API key tied to that account. The key is stored as an API-key connection, so you can also add one manually under API key.",
};

function plainErrorText(error: unknown): string {
  const message = error instanceof Error ? error.message : String(error);
  return message.replace(/^(bad request|unauthorized|not found): /i, "");
}

export function OAuthDialog({
  provider,
  onClose,
  onConnected,
  onViewProviders,
}: {
  provider: OAuthProvider;
  onClose: () => void;
  onConnected: (label: string, warning: string | null) => void;
  onViewProviders?: () => void;
}) {
  const manual = provider.flow === "pkce" && provider.manual !== false;
  const [callback, setCallback] = useState("");
  const callbackProblemId = useId();

  useEffect(() => {
    setCallback("");
  }, [provider.id, manual]);

  const flow = useOAuthFlow({
    provider,
    manual,
    stopOnExpire: false,
  });

  const {
    start,
    startError,
    challenge,
    paste,
    manualRefused,
    pollSeconds,
    status,
    connected,
    isCompleting,
    isCompleteError,
    completeError,
  } = flow;

  const close = () => {
    flow.cancel();
    onClose();
  };

  const redirect = challenge?.kind === "pkce" ? challenge.redirect_uri : null;
  const problem = paste ? callbackProblem(callback, redirect ?? "") : null;
  const manualError = paste && isCompleteError ? callbackErrorText(completeError) : null;

  const finish = () => {
    if (connected) {
      onConnected(connected.name ?? provider.display, connected.warning);
      onClose();
    }
  };

  return (
    <Modal
      title={connected ? `${provider.display} connected` : `Sign in — ${provider.display}`}
      open
      onClose={connected ? finish : close}
      footer={
        connected ? (
          <>
            <Button variant={onViewProviders ? "quiet" : "primary"} onClick={finish}>
              {onViewProviders ? "Done" : "Continue"}
            </Button>
            {onViewProviders ? <Button
              variant="primary"
              onClick={() => {
                onConnected(connected.name ?? provider.display, connected.warning);
                onViewProviders();
              }}
            >
              View providers
            </Button> : null}
          </>
        ) : (
          <>
            <Button variant="quiet" onClick={close}>
              Cancel
            </Button>
            <Button
              variant="primary"
              disabled={
                paste
                  ? !start || callback.trim() === "" || problem !== null || isCompleting
                  : !start || isCompleting
              }
              onClick={() => {
                if (!start) return;
                if (paste) flow.completeManual(callback);
                else flow.complete();
              }}
            >
              {paste
                ? isCompleting
                  ? "Completing…"
                  : "Complete sign-in"
                : isCompleting
                  ? "Completing…"
                  : "Complete"}
            </Button>
          </>
        )
      }
    >
      <div className="flex min-w-0 flex-col gap-4">
        {connected ? (
          <>
            <div className="flex items-center gap-3 rounded-[8px] border border-[var(--color-pos)]/35 bg-[var(--color-pos-tint)] px-4 py-3">
              <ProviderIcon provider={provider.id} size={28} />
              <div className="min-w-0 flex-1">
                <p className="truncate text-body font-medium text-fg">
                  {provider.display} connected
                </p>
                <p className="truncate text-caption text-[var(--color-pos)]">
                  {connected.name ?? "account ready"}
                </p>
              </div>
              <CheckCircle size={22} aria-hidden className="shrink-0 text-[var(--color-pos)]" />
            </div>
            {connected.warning ? (
              <p role="status" className="text-caption leading-relaxed text-[var(--color-warn)]">
                {connected.warning}
              </p>
            ) : null}
            <p className="text-caption leading-relaxed text-faint">
              Requests can route through this account now. Credentials stay on the gateway —
              the dashboard never shows or returns them.
            </p>
          </>
        ) : (
          <>
            <div className="flex items-center gap-2 text-body text-muted">
              <Dot tone={startError ? "neg" : status.data?.pending === false ? "pos" : "warn"} />
              <span aria-live="polite">
                {startError
                  ? "could not start the sign-in"
                  : !start
                    ? "starting…"
                    : isCompleting
                      ? "exchanging the authorization code…"
                      : paste
                        ? "approve, then paste the callback"
                        : status.data?.pending === false
                          ? "approved — finishing"
                          : status.isError
                            ? "approved? the status check failed"
                            : "waiting for approval"}
              </span>
              <span className="ml-auto flex items-center gap-1.5">
                <Badge tone="neutral">{provider.flow}</Badge>
                {paste ? <Badge tone="accent">manual</Badge> : null}
              </span>
            </div>

            {PROVIDER_NOTES[provider.id] ? (
              <p className="text-caption leading-relaxed text-faint">
                {PROVIDER_NOTES[provider.id]}
              </p>
            ) : null}

            {startError ? (
              <ErrorNote
                error={new Error(plainErrorText(startError))}
                title="Sign-in unavailable"
              />
            ) : null}
            {!paste && isCompleteError ? <ErrorNote error={completeError} /> : null}

            {manualRefused ? (
              <p role="status" className="text-caption leading-relaxed text-faint">
                This gateway did not start a manual attempt, so it is using the loopback
                flow. Approve in the browser tab and wait for the callback.
              </p>
            ) : null}

            {!paste && !start ? (
              <div className="rounded-lg border border-line-strong bg-surface-2 px-3 py-6 text-center text-body text-faint">
                requesting an authorization challenge…
              </div>
            ) : null}

            {challenge?.kind === "pkce" ? (
              <>
                {paste ? (
                  <p className="text-body leading-relaxed text-muted">
                    Open the authorize URL yourself in the browser that holds your provider
                    session. After you approve, that browser lands on the redirect URI (it may
                    fail to load — that is expected). Copy its whole address bar and paste it
                    below.
                  </p>
                ) : (
                  <p className="text-body text-muted">
                    This gateway build uses the loopback flow. Open the authorize URL yourself,
                    approve access, and wait for the callback.
                  </p>
                )}
                <Field
                  label={paste ? "redirect uri (registered)" : "redirect uri"}
                  hint={paste ? "the callback must begin with this address" : "the loopback the browser must reach"}
                >
                  <div className="flex min-w-0 items-start gap-2">
                    <code
                      className={cx(
                        "min-w-0 flex-1 rounded-lg border border-line-strong bg-[var(--color-surface-2)] px-2.5 py-1.5 font-mono text-small text-muted",
                        paste ? "break-all" : "truncate",
                      )}
                    >
                      {challenge.redirect_uri}
                    </code>
                    <CopyButton value={challenge.redirect_uri} label="Copy redirect uri" />
                  </div>
                </Field>
                <Field
                  label="authorize url"
                  hint={paste ? "click open, or copy it into the browser that holds your session" : "open this yourself to approve the sign-in"}
                >
                  <div className="flex min-w-0 items-start gap-2">
                    <a
                      href={challenge.authorize_url}
                      target="_blank"
                      rel="noreferrer"
                      className="min-w-0 flex-1 break-all rounded-lg border border-line-strong bg-[var(--color-surface-2)] px-2.5 py-1.5 font-mono text-small text-accent underline underline-offset-2"
                    >
                      {challenge.authorize_url}
                    </a>
                    <Button
                      onClick={() =>
                        window.open(
                          challenge.authorize_url,
                          "_blank",
                          "noopener,width=520,height=720",
                        )
                      }
                    >
                      open
                    </Button>
                    <CopyButton value={challenge.authorize_url} label="Copy authorize url" />
                  </div>
                </Field>

                {paste ? (
                  <Field
                    label="callback URL"
                    hint="the address the browser was sent to, including ?code=… and state"
                  >
                    <textarea
                      value={callback}
                      onChange={(event) => setCallback(event.target.value)}
                      rows={3}
                      spellCheck={false}
                      autoComplete="off"
                      placeholder="http://localhost:<port>/callback?code=…&state=…"
                      aria-label="pasted callback URL"
                      aria-invalid={problem !== null || undefined}
                      aria-describedby={problem ? callbackProblemId : undefined}
                      className="w-full min-w-0 resize-y break-all rounded-[var(--radius-input)] border border-line-strong bg-surface px-2.5 py-2 font-mono text-small text-fg placeholder:text-faint focus:border-[var(--color-accent-text)] focus:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent-text)]/25"
                    />
                  </Field>
                ) : null}

                {paste && problem ? (
                  <p id={callbackProblemId} role="alert" className="text-caption leading-relaxed text-neg">
                    {problem}
                  </p>
                ) : null}
                {paste && manualError ? (
                  <p role="alert" className="rounded-[8px] border border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] px-3 py-2 text-caption leading-relaxed text-[var(--color-neg-ink)]">
                    {manualError}
                  </p>
                ) : null}

                {!paste ? (
                  <p className="text-caption text-faint">
                    {manualRefused
                      ? "Approve in the browser tab; this dialog finishes when the loopback receives the callback."
                      : "If the provider cannot reach the loopback, approve anyway and press complete — the server still holds the pending exchange."}
                  </p>
                ) : null}
              </>
            ) : challenge ? (
              <>
                <Field label="user code" hint={`expires in ${Math.round(challenge.expires_in / 60)} min`}>
                  <div className="flex min-w-0 items-center gap-2">
                    <code className="min-w-0 rounded-lg border border-line-strong bg-[var(--color-surface-2)] px-3 py-2 font-mono tnum text-title tracking-[0.18em] text-fg">
                      {challenge.user_code}
                    </code>
                    <CopyButton value={challenge.user_code} label="Copy user code" />
                  </div>
                </Field>
                <Field label="verification page" hint={`polling every ${pollSeconds}s`}>
                  <div className="flex min-w-0 items-start gap-2">
                    <a
                      href={challenge.verification_uri}
                      target="_blank"
                      rel="noreferrer"
                      className="min-w-0 flex-1 break-all rounded-lg border border-line-strong bg-[var(--color-surface-2)] px-2.5 py-1.5 font-mono text-small text-accent underline underline-offset-2"
                    >
                      {challenge.verification_uri}
                    </a>
                    <CopyButton value={challenge.verification_uri} label="Copy verification page" />
                  </div>
                </Field>
                <p className="text-caption text-faint">
                  Enter the code on that page. This dialog polls the gateway and completes the
                  sign-in by itself.
                </p>
              </>
            ) : null}
          </>
        )}
      </div>
    </Modal>
  );
}
