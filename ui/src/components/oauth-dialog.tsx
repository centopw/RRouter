import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import {
  ArrowSquareOutIcon,
  CaretDownIcon,
  CheckCircleIcon,
  CheckIcon,
  ClipboardTextIcon,
  CopyIcon,
} from "@phosphor-icons/react";
import { Badge, Button, Dot, ErrorNote, Modal, cx, useCopy } from "./ui";
import { ProviderIcon } from "./provider-icon";
import { type OAuthProvider } from "../lib/api";
import { callbackErrorText, callbackProblem, formatOAuthClock, useOAuthFlow } from "../lib/oauth";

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

const FOCUS_RING =
  "focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]";

const PRIMARY_ACTION = cx(
  "inline-flex h-10 shrink-0 items-center justify-center gap-1.5 rounded-xl bg-bgw-primary px-4 text-label-lg font-semibold text-bgw-on-primary transition-colors hover:bg-bgw-primary-hover",
  FOCUS_RING,
);

const SECONDARY_ACTION = cx(
  "inline-flex h-10 shrink-0 items-center justify-center gap-1.5 rounded-xl border border-bgw-border bg-bgw-surface px-4 text-label-lg font-semibold text-bgw-ink transition-colors hover:bg-bgw-elevated",
  FOCUS_RING,
);

function CopyAction({
  value,
  label,
  text,
  compact = false,
}: {
  value: string;
  label: string;
  text?: string;
  compact?: boolean;
}) {
  const [copied, copy] = useCopy();
  const done = copied === value;
  return (
    <>
      <button
        type="button"
        onClick={() => copy(value)}
        aria-label={label}
        title={compact ? label : undefined}
        className={cx(
          compact
            ? "grid h-7 w-7 shrink-0 cursor-pointer place-items-center rounded-lg border border-bgw-border bg-bgw-surface text-bgw-muted transition-colors hover:bg-bgw-elevated hover:text-bgw-ink"
            : cx(SECONDARY_ACTION, "cursor-pointer"),
          FOCUS_RING,
        )}
      >
        {done ? (
          <CheckIcon size={compact ? 14 : 16} aria-hidden className="shrink-0 text-bgw-sage" />
        ) : (
          <CopyIcon size={compact ? 14 : 16} aria-hidden className="shrink-0" />
        )}
        {compact ? null : <span>{done ? "Copied!" : (text ?? "Copy")}</span>}
      </button>
      <span role="status" aria-live="polite" className="sr-only">
        {done ? "Copied to clipboard" : ""}
      </span>
    </>
  );
}

function StepCard({
  step,
  title,
  action,
  children,
}: {
  step: number;
  title: string;
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="flex flex-col gap-3 rounded-2xl border border-bgw-border bg-bgw-elevated p-4">
      <header className="flex items-center gap-2.5">
        <span
          aria-hidden
          className="grid h-6 w-6 shrink-0 place-items-center rounded-full bg-bgw-primary text-caption font-semibold leading-none text-bgw-on-primary"
        >
          {step}
        </span>
        <h3 className="min-w-0 flex-1 text-body font-semibold text-bgw-ink">{title}</h3>
        {action}
      </header>
      {children}
    </section>
  );
}

function UrlRow({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex min-w-0 items-start gap-2">
      <div className="min-w-0 flex-1">
        <p className="text-caption font-medium text-bgw-muted">{label}</p>
        <p className="mt-0.5 font-mono text-caption leading-relaxed break-all text-bgw-ink">{value}</p>
      </div>
      <CopyAction value={value} label={`Copy ${label}`} compact />
    </div>
  );
}

function PollingLine({ label, tone = "warn" }: { label: string; tone?: "warn" | "info" }) {
  return (
    <p className="flex items-center gap-2 text-small text-bgw-muted" aria-live="polite">
      <Dot
        tone={tone}
        className="animate-pulse motion-reduce:animate-none"
      />
      <span>{label}</span>
    </p>
  );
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
  const [pasteBlocked, setPasteBlocked] = useState(false);
  const callbackRef = useRef<HTMLTextAreaElement | null>(null);
  const callbackProblemId = useId();

  useEffect(() => {
    setCallback("");
    setPasteBlocked(false);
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
    remaining,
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
  const callbackReady = paste && callback.trim() !== "" && problem === null;

  const finish = () => {
    if (connected) {
      onConnected(connected.name ?? provider.display, connected.warning);
      onClose();
    }
  };

  const pill: { tone: "pos" | "neg" | "info" | "warn"; label: string } = connected
    ? { tone: "pos", label: "Connected" }
    : startError
      ? { tone: "neg", label: "Sign-in failed" }
      : isCompleting
        ? { tone: "info", label: "Finishing sign-in" }
        : !start
          ? { tone: "warn", label: "Starting…" }
          : paste
            ? { tone: "warn", label: "Waiting for your callback URL" }
            : challenge?.kind === "device_code"
              ? { tone: "warn", label: "Waiting for approval" }
              : { tone: "warn", label: "Waiting for browser sign-in" };

  const guidance = paste
    ? "Two quick steps."
    : challenge?.kind === "device_code"
      ? "Approve the code below in your browser."
      : "One step — approve in your browser.";

  const readClipboard = async () => {
    try {
      const text = await navigator.clipboard.readText();
      if (text.trim() !== "") {
        setCallback(text.trim());
        setPasteBlocked(false);
        return;
      }
      setPasteBlocked(true);
    } catch {
      setPasteBlocked(true);
    }
    callbackRef.current?.focus();
  };

  return (
    <Modal
      title={connected ? `${provider.display} connected` : `Sign in to ${provider.display}`}
      open
      onClose={connected ? finish : close}
      footer={
        connected ? (
          <>
            <Button variant={onViewProviders ? "quiet" : "primary"} onClick={finish}>
              {onViewProviders ? "Done" : "Continue"}
            </Button>
            {onViewProviders ? (
              <Button
                variant="primary"
                onClick={() => {
                  onConnected(connected.name ?? provider.display, connected.warning);
                  onViewProviders();
                }}
              >
                View providers
              </Button>
            ) : null}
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
              {isCompleting ? "Completing…" : "Complete sign-in"}
            </Button>
          </>
        )
      }
    >
      <div className="flex min-w-0 flex-col gap-4">
        {connected ? (
          <>
            <div className="flex flex-col items-center gap-3 rounded-2xl border border-bgw-sage/35 bg-bgw-sage-soft px-5 py-6 text-center">
              <span className="grid h-14 w-14 place-items-center rounded-2xl border border-bgw-sage/25 bg-bgw-surface">
                <ProviderIcon provider={provider.id} size={30} />
              </span>
              <div className="min-w-0">
                <p className="flex items-center justify-center gap-1.5 text-subtitle font-semibold text-bgw-ink">
                  <CheckCircleIcon size={20} aria-hidden className="text-bgw-sage" />
                  {provider.display} connected
                </p>
                <p className="truncate text-small text-bgw-sage">
                  {connected.name ?? "account ready"}
                </p>
              </div>
            </div>
            {connected.warning ? (
              <p role="status" className="text-caption leading-relaxed text-[var(--color-warn)]">
                {connected.warning}
              </p>
            ) : null}
            <p className="text-caption leading-relaxed text-bgw-muted">
              Requests can route through this account now. Credentials stay on the gateway — the
              dashboard never shows or returns them.
            </p>
          </>
        ) : (
          <>
            <div className="flex items-center gap-3">
              <span className="grid h-11 w-11 shrink-0 place-items-center rounded-xl border border-bgw-border bg-bgw-elevated">
                <ProviderIcon provider={provider.id} size={24} />
              </span>
              <p className="min-w-0 flex-1 truncate text-small text-bgw-muted">{guidance}</p>
              <Badge tone={pill.tone} size="md" shape="pill" className="gap-1.5">
                {pill.tone === "warn" ? (
                  <Dot tone="warn" className="animate-pulse motion-reduce:animate-none" />
                ) : null}
                {pill.label}
              </Badge>
            </div>

            {startError ? (
              <ErrorNote error={new Error(plainErrorText(startError))} title="Sign-in unavailable" />
            ) : null}
            {!paste && isCompleteError ? <ErrorNote error={completeError} /> : null}

            {manualRefused ? (
              <p
                role="status"
                className="rounded-xl border border-bgw-border bg-bgw-surface px-3 py-2 text-caption leading-relaxed text-bgw-muted"
              >
                This gateway started a loopback attempt instead of a manual one. Approve in the
                browser tab and this dialog finishes on its own.
              </p>
            ) : null}

            {!start && !startError ? (
              <div className="flex items-center justify-center gap-2 rounded-2xl border border-bgw-border bg-bgw-elevated px-4 py-8 text-small text-bgw-muted">
                <span
                  aria-hidden
                  className="h-3.5 w-3.5 animate-spin rounded-full border-2 border-current border-t-transparent motion-reduce:animate-none"
                />
                Preparing a secure sign-in…
              </div>
            ) : null}

            {challenge?.kind === "pkce" ? (
              paste ? (
                <>
                  <StepCard step={1} title="Authorize in your browser">
                    <p className="text-body leading-relaxed text-bgw-muted">
                      Approve access in the browser signed in to your account. Landing on a blank
                      or failed localhost page afterward is expected.
                    </p>
                    <div className="flex flex-wrap items-center gap-2">
                      <a
                        href={challenge.authorize_url}
                        target="_blank"
                        rel="noreferrer"
                        className={PRIMARY_ACTION}
                      >
                        <ArrowSquareOutIcon size={17} aria-hidden className="shrink-0" />
                        Open sign-in page
                      </a>
                      <CopyAction
                        value={challenge.authorize_url}
                        label="Copy authorize link"
                        text="Copy link"
                      />
                    </div>
                    <details className="group rounded-xl border border-bgw-border bg-bgw-surface">
                      <summary
                        className={cx(
                          "flex cursor-pointer list-none items-center justify-between gap-2 rounded-xl px-3 py-2 text-caption font-medium text-bgw-muted transition-colors hover:text-bgw-ink [&::-webkit-details-marker]:hidden",
                          FOCUS_RING,
                        )}
                      >
                        Technical details: authorize &amp; redirect URLs
                        <CaretDownIcon
                          size={13}
                          aria-hidden
                          className="shrink-0 text-bgw-muted transition-transform duration-[var(--duration-caret)] group-open:rotate-180"
                        />
                      </summary>
                      <div className="flex flex-col gap-2.5 border-t border-bgw-border px-3 py-3">
                        <UrlRow label="Authorize URL" value={challenge.authorize_url} />
                        <UrlRow label="Redirect URL" value={challenge.redirect_uri} />
                      </div>
                    </details>
                  </StepCard>

                  <StepCard
                    step={2}
                    title="Paste the redirect URL"
                    action={
                      <button
                        type="button"
                        onClick={() => void readClipboard()}
                        className={cx(
                          "inline-flex h-7 shrink-0 cursor-pointer items-center gap-1.5 rounded-lg border border-bgw-border bg-bgw-surface px-2.5 text-caption font-medium text-bgw-ink transition-colors hover:bg-bgw-elevated",
                          FOCUS_RING,
                        )}
                      >
                        <ClipboardTextIcon size={13} aria-hidden className="shrink-0" />
                        Paste
                      </button>
                    }
                  >
                    <textarea
                      ref={callbackRef}
                      value={callback}
                      onChange={(event) => {
                        setCallback(event.target.value);
                        setPasteBlocked(false);
                      }}
                      rows={3}
                      spellCheck={false}
                      autoComplete="off"
                      placeholder="Paste the full URL from your browser address bar…"
                      aria-label="Callback URL"
                      aria-invalid={problem !== null || undefined}
                      aria-describedby={problem ? callbackProblemId : undefined}
                      className="w-full min-w-0 resize-y break-all rounded-xl border border-bgw-border bg-bgw-surface px-3 py-2.5 font-mono text-small leading-relaxed text-bgw-ink placeholder:text-bgw-muted/70 focus:border-bgw-primary focus:outline-none focus-visible:ring-2 focus-visible:ring-bgw-primary/25"
                    />
                    {pasteBlocked ? (
                      <p className="text-caption leading-relaxed text-bgw-muted">
                        Clipboard access is blocked here — paste with Ctrl/⌘ V in the box.
                      </p>
                    ) : null}
                    {callbackReady ? (
                      <p className="flex items-center gap-1.5 text-caption font-medium text-bgw-sage">
                        <CheckCircleIcon size={14} aria-hidden className="shrink-0" />
                        Callback code detected — ready to complete
                      </p>
                    ) : null}
                    {problem ? (
                      <p
                        id={callbackProblemId}
                        role="alert"
                        className="text-caption leading-relaxed text-[var(--color-neg)]"
                      >
                        {problem}
                      </p>
                    ) : null}
                    {manualError ? (
                      <p
                        role="alert"
                        className="rounded-xl border border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] px-3 py-2 text-caption leading-relaxed text-[var(--color-neg-ink)]"
                      >
                        {manualError}
                      </p>
                    ) : null}
                  </StepCard>
                </>
              ) : (
                <section className="flex flex-col gap-3 rounded-2xl border border-bgw-border bg-bgw-elevated p-4">
                  <p className="text-body leading-relaxed text-bgw-muted">
                    Approve access in the browser signed in to your account. This dialog finishes
                    by itself once the provider redirects back.
                  </p>
                  <div>
                    <a
                      href={challenge.authorize_url}
                      target="_blank"
                      rel="noreferrer"
                      className={PRIMARY_ACTION}
                    >
                      <ArrowSquareOutIcon size={17} aria-hidden className="shrink-0" />
                      Open sign-in page
                    </a>
                  </div>
                  <PollingLine
                    label={
                      status.isError
                        ? "Couldn't reach the gateway — retrying…"
                        : status.data?.pending === false || isCompleting
                          ? "Approved — finishing the exchange…"
                          : "Listening for browser callback…"
                    }
                    tone={status.isError ? "warn" : "info"}
                  />
                  <details className="group rounded-xl border border-bgw-border bg-bgw-surface">
                    <summary
                      className={cx(
                        "flex cursor-pointer list-none items-center justify-between gap-2 rounded-xl px-3 py-2 text-caption font-medium text-bgw-muted transition-colors hover:text-bgw-ink [&::-webkit-details-marker]:hidden",
                        FOCUS_RING,
                      )}
                    >
                      Having trouble?
                      <CaretDownIcon
                        size={13}
                        aria-hidden
                        className="shrink-0 text-bgw-muted transition-transform duration-[var(--duration-caret)] group-open:rotate-180"
                      />
                    </summary>
                    <div className="flex flex-col gap-2.5 border-t border-bgw-border px-3 py-3">
                      <p className="text-caption leading-relaxed text-bgw-muted">
                        If the browser cannot reach this machine, approve anyway and press Complete
                        sign-in — the gateway still holds the pending exchange.
                      </p>
                      <UrlRow label="Redirect URL" value={challenge.redirect_uri} />
                    </div>
                  </details>
                </section>
              )
            ) : challenge ? (
              <section className="flex flex-col gap-3">
                <div className="flex flex-col items-center gap-2 rounded-2xl border border-bgw-border bg-bgw-elevated px-4 py-5 text-center">
                  <p className="text-caption font-medium tracking-wide text-bgw-muted">
                    Enter this code
                  </p>
                  <div className="flex items-center gap-2">
                    <code className="select-all rounded-xl border border-bgw-border bg-bgw-surface px-3 py-1.5 font-mono text-title font-semibold tracking-[0.28em] text-bgw-ink">
                      {challenge.user_code}
                    </code>
                    <CopyAction
                      value={challenge.user_code}
                      label="Copy user code"
                      text="Copy code"
                    />
                  </div>
                  <p className="font-mono text-caption text-bgw-muted">
                    Expires in {formatOAuthClock(remaining ?? 0)}
                  </p>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <a
                    href={challenge.verification_uri}
                    target="_blank"
                    rel="noreferrer"
                    className={PRIMARY_ACTION}
                  >
                    <ArrowSquareOutIcon size={17} aria-hidden className="shrink-0" />
                    Open verification page
                  </a>
                </div>
                <PollingLine
                  label={
                    status.isError
                      ? "Couldn't reach the gateway — retrying…"
                      : status.data?.pending === false || isCompleting
                        ? "Approved — finishing the exchange…"
                        : `Checking for approval every ${pollSeconds}s…`
                  }
                  tone="info"
                />
              </section>
            ) : null}

            {PROVIDER_NOTES[provider.id] ? (
              <p className="text-caption leading-relaxed text-bgw-muted">
                {PROVIDER_NOTES[provider.id]}
              </p>
            ) : null}
          </>
        )}
      </div>
    </Modal>
  );
}
