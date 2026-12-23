import { useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { ArrowRight, CaretRight } from "@phosphor-icons/react";
import { Tile } from "../molecules/Tile";
import { ErrorNote, cx } from "../ui";
import type { RequestAttempt } from "../../lib/api";
import {
  attemptLabel,
  attemptLine,
  errorText,
  groupAttempts,
  groupError,
  groupLine,
  type AttemptGroup,
  type CandidateState,
  type PathCandidate,
  type RequestPath,
} from "./panel-model";

const STATE: Record<CandidateState, string> = {
  chosen: "bg-pos-tint text-pos-ink",
  tried: "bg-neg-tint text-neg-ink",
  skipped: "bg-surface-2 text-muted",
};

export function HowItGotThere({
  requested,
  note,
  path,
  provider,
  connectionId,
  failed,
  isPending,
  isError,
  error,
  onRetry,
}: {
  requested: string;
  note: string | null;
  path: RequestPath;
  provider: string;
  connectionId: string | null;
  failed: boolean;
  isPending: boolean;
  isError: boolean;
  error: unknown;
  onRetry: () => void;
}) {
  const ended = path.answered ?? path.last;
  const link =
    connectionId !== null ? (
      <Link
        to={`/providers?inspect=${encodeURIComponent(connectionId)}`}
        className="inline-flex min-h-11 items-center gap-1 text-small font-semibold text-accent-text"
      >
        <span>Open provider</span>
        <ArrowRight size={14} />
      </Link>
    ) : null;

  if (path.hops.length === 0 && path.loose.length <= 1 && !isPending && !isError) {
    return (
      <Tile title="How it got there" span="col-span-12">
        <ol className="flex flex-col gap-3">
          <Step dot={failed ? "bg-neg-fill" : "bg-pos-fill"} last>
            <p className="flex flex-wrap items-baseline gap-x-2 gap-y-1 text-body">
              <span className="break-all font-mono">{requested}</span>
              <span className="text-muted">→</span>
              <span className="text-muted">{failed ? "refused by" : "answered by"}</span>
              <span className="font-semibold">{provider}</span>
              {ended ? (
                <span className="tabular-nums text-muted">{attemptLine(ended, path.total)}</span>
              ) : null}
            </p>
            {note ? <p className="break-words text-small text-muted">{note}</p> : null}
            {link}
          </Step>
        </ol>
      </Tile>
    );
  }

  const steps: { dot: string | null; body: ReactNode }[] = [
    {
      dot: "bg-fg",
      body: (
        <>
          <p className="text-small text-muted">Asked for</p>
          <p className="break-all font-mono text-body font-semibold">{requested}</p>
          {note ? <p className="break-words text-small text-muted">{note}</p> : null}
        </>
      ),
    },
  ];

  for (const hop of path.hops) {
    steps.push({
      dot: "bg-surface-3",
      body:
        hop.kind === "combo" ? (
          <>
            <p className="text-small text-muted">
              Combo <span className="font-mono text-fg break-all">{hop.name}</span> · {hop.strategy}
            </p>
            <Candidates
              candidates={hop.candidates}
              showStates={!isPending && !isError}
              tries={path.total}
              lastAttempt={path.last}
            />
          </>
        ) : hop.kind === "pool" ? (
          <>
            <p className="text-small text-muted">
              Free pool <span className="font-mono text-fg break-all">{hop.reference}</span>
            </p>
            <Candidates
              candidates={hop.candidates}
              showStates={!isPending && !isError}
              tries={path.total}
              lastAttempt={path.last}
            />
          </>
        ) : hop.kind === "alias" ? (
          <>
            <p className="text-small text-muted">
              Alias <span className="font-mono text-fg break-all">{hop.name}</span>
            </p>
            <p className="break-all font-mono text-body">{hop.target}</p>
          </>
        ) : hop.kind === "fallback" ? (
          <>
            <p className="text-small text-muted">
              Fallback from <span className="font-mono text-fg break-all">{hop.from}</span>
            </p>
            <p className="break-all font-mono text-body">{hop.to}</p>
            <p className="break-words text-small text-muted">{hop.reason}</p>
          </>
        ) : (
          <p className="break-words text-small text-muted">{hop.text}</p>
        ),
    });
  }

  for (const group of groupAttempts(path.loose, attemptLabel)) {
    steps.push({
      dot: group.attempts.some(attemptFailed) ? "bg-neg-fill" : "bg-pos-fill",
      body: (
        <>
          <p className="text-small text-muted">Tried</p>
          <p className="break-all font-mono text-body">{group.ref}</p>
          <AttemptFacts
            group={group}
            tries={path.total}
            showError={!containsAttempt(group, path.last)}
          />
        </>
      ),
    });
  }

  steps.push({
    dot: failed ? "bg-neg-fill" : "bg-pos-fill",
    body: (
      <>
        <p className="text-small text-muted">{failed ? "Refused by" : "Answered by"}</p>
        <p className="text-body font-semibold">{provider}</p>
        {link}
      </>
    ),
  });

  if (isPending) {
    steps.push({ dot: null, body: <p className="text-small text-muted">Loading attempts…</p> });
  }
  if (isError) {
    steps.push({
      dot: null,
      body: <ErrorNote title="Could not load the attempts" error={error} onRetry={onRetry} />,
    });
  }

  return (
    <Tile title="How it got there" span="col-span-12">
      <ol className="relative flex flex-col gap-4">
        {steps.map((step, index) => (
          <Step key={index} dot={step.dot} last={index === steps.length - 1}>
            {step.body}
          </Step>
        ))}
      </ol>
    </Tile>
  );
}

function Step({ dot, last, children }: { dot: string | null; last: boolean; children: ReactNode }) {
  return (
    <li className="relative pl-6">
      {dot === null ? null : (
        <>
          {last ? null : (
            <span
              aria-hidden
              className="absolute bottom-[-16px] left-[4px] top-[17px] w-0.5 rounded-full bg-surface-3"
            />
          )}
          <span
            aria-hidden
            className={cx("absolute left-0 top-[7px] size-2.5 rounded-full ring-4 ring-surface", dot)}
          />
        </>
      )}
      {children}
    </li>
  );
}

function Candidates({
  candidates,
  showStates,
  tries,
  lastAttempt,
}: {
  candidates: PathCandidate[];
  showStates: boolean;
  tries: number;
  lastAttempt: RequestAttempt | null;
}) {
  if (candidates.length === 0) return null;
  return (
    <ul className="mt-1.5 flex flex-col gap-2.5">
      {candidates.map((candidate) => (
        <li key={candidate.ref} className="min-w-0">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span className="break-all font-mono text-body">{candidate.ref}</span>
            {showStates ? (
              <span
                className={cx(
                  "rounded-full px-2 py-0.5 text-small font-semibold",
                  STATE[candidate.state],
                )}
              >
                {candidate.state}
              </span>
            ) : null}
          </div>
          {candidate.reason ? (
            <p className="break-words text-small text-muted">{candidate.reason}</p>
          ) : null}
          {groupAttempts(candidate.attempts, attemptLabel).map((group) => (
            <div key={group.attempts[0]!.attempt} className="mt-0.5">
              <AttemptFacts group={group} tries={tries} showError={!containsAttempt(group, lastAttempt)} />
            </div>
          ))}
        </li>
      ))}
    </ul>
  );
}

function AttemptFacts({
  group,
  tries,
  showError,
}: {
  group: AttemptGroup;
  tries: number;
  showError: boolean;
}) {
  const [open, setOpen] = useState(false);
  const message = showError ? groupError(group) : null;
  const repeated = group.attempts.length > 1;
  return (
    <div className="min-w-0">
      {repeated ? (
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((value) => !value)}
          className="inline-flex items-center gap-1 rounded-lg py-0.5 font-mono text-small tabular-nums text-muted transition-colors hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
        >
          <CaretRight size={11} aria-hidden className={cx("transition-transform", open && "rotate-90")} />
          {groupLine(group, tries)}
        </button>
      ) : (
        <p className="font-mono text-small tabular-nums text-muted">{groupLine(group, tries)}</p>
      )}
      {open ? (
        <ul className="mt-1 flex flex-col gap-0.5 pl-4">
          {group.attempts.map((attempt) => (
            <li
              key={attempt.attempt}
              className="break-all font-mono text-small tabular-nums text-muted"
            >
              Try {attempt.attempt} · {attemptLine(attempt, 1)}
              {attempt.error ? ` · ${errorText(attempt.error)}` : ""}
            </li>
          ))}
        </ul>
      ) : null}
      {message ? <p className="mt-0.5 break-words text-small text-neg-ink">{message}</p> : null}
    </div>
  );
}

function containsAttempt(group: AttemptGroup, attempt: RequestAttempt | null): boolean {
  return attempt !== null && group.attempts.includes(attempt);
}

function attemptFailed(attempt: RequestAttempt): boolean {
  return attempt.status === 0 || attempt.status >= 400 || attempt.error !== null;
}
