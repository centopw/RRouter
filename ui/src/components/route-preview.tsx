import { useEffect, useMemo, useState } from "react";
import { useQueries } from "@tanstack/react-query";
import { WarningCircle } from "@phosphor-icons/react";
import { cx } from "../lib/cx";
import { explainRoute, type ExplainCandidate, type ExplainRouteResponse } from "../lib/api";
import { usePresetIndex, usePresetLayout } from "../lib/queries";

export type RoutePreviewProps = {
  targets: string[];
  emptyMessage?: string;
  className?: string;
};

function isFreeCandidate(candidate: ExplainCandidate, response: ExplainRouteResponse): boolean {
  if (candidate.connection_id === null || candidate.connection_id.startsWith("free:")) {
    return true;
  }
  const ref = `${candidate.provider}/${candidate.model}`;
  return response.route.some(
    (step) => step.kind === "free_pool" && step.models.includes(ref),
  );
}

function isFreeTargetRef(target: string): boolean {
  const lower = target.trim().toLowerCase();
  return lower === "free" || lower.startsWith("free:") || lower.startsWith("free/");
}

function errorMessage(error: unknown): string {
  if (error instanceof Error && error.message.trim() !== "") return error.message;
  return "Could not resolve route.";
}

export function RoutePreview({
  targets,
  emptyMessage = "Add a target to preview the resolved multi-hop route.",
  className,
}: RoutePreviewProps) {
  const presetIndex = usePresetIndex(true);
  const activePresetId = presetIndex.data?.active_id ?? presetIndex.data?.default_id ?? null;
  const activePreset = usePresetLayout(activePresetId, Boolean(activePresetId));
  const groups = useMemo(() => {
    const raw = activePreset.data?.layout.groups ?? [];
    return raw.filter((group) => group.name.trim() !== "" && group.visible !== false);
  }, [activePreset.data]);

  const [defaultGroup, setDefaultGroup] = useState("");

  useEffect(() => {
    if (defaultGroup !== "" && !groups.some((group) => group.name === defaultGroup)) {
      setDefaultGroup("");
    }
  }, [groups, defaultGroup]);

  const cleanTargets = useMemo(
    () => targets.map((item) => item.trim()).filter((item) => item !== ""),
    [targets],
  );

  const explanations = useQueries({
    queries: cleanTargets.map((target) => ({
      queryKey: ["route-explain", target, defaultGroup] as const,
      queryFn: () =>
        explainRoute({
          model: target,
          default_group: defaultGroup || undefined,
        }),
      retry: false,
      staleTime: 10_000,
    })),
  });

  let runningPriority = 0;

  return (
    <aside
      aria-label="Live route preview"
      className={cx(
        "flex min-w-0 flex-col gap-4 bg-bgw-elevated/70 p-5",
        className,
      )}
    >
      <div>
        <h3 className="text-body font-semibold text-bgw-ink">Live route preview</h3>
        <p className="mt-0.5 text-caption text-bgw-muted">
          Resolved multi-hop trace from Explain route
        </p>
      </div>

      <div className="flex items-center justify-between gap-3 rounded-xl border border-bgw-border bg-bgw-surface px-3 py-2">
        <label
          htmlFor="route-preview-default-group"
          className="shrink-0 text-caption font-medium text-bgw-muted"
        >
          Default group
        </label>
        <select
          id="route-preview-default-group"
          aria-label="Default group"
          value={defaultGroup}
          onChange={(event) => setDefaultGroup(event.target.value)}
          className="min-w-0 max-w-[65%] truncate bg-transparent text-right font-mono text-caption font-medium text-bgw-ink focus:outline-none"
        >
          <option value="">None (direct)</option>
          {groups.map((group) => (
            <option key={group.id} value={group.name}>
              {group.name}
            </option>
          ))}
        </select>
      </div>

      {cleanTargets.length === 0 ? (
        <div className="rounded-xl border border-dashed border-bgw-border bg-bgw-surface/60 px-4 py-8 text-center text-caption text-bgw-muted">
          {emptyMessage}
        </div>
      ) : (
        <ol className="relative flex flex-col gap-3">
          {cleanTargets.map((target, index) => {
            const query = explanations[index];
            const data = query?.data;
            const isLast = index === cleanTargets.length - 1;
            const candidates = data?.candidates ?? [];
            const routeSteps = data?.route ?? [];
            const isFree =
              isFreeTargetRef(target) ||
              (Boolean(data) &&
                candidates.length > 0 &&
                candidates.every((candidate) => isFreeCandidate(candidate, data!)));
            const expanded =
              routeSteps.length > 0 ||
              candidates.length > 1 ||
              (candidates.length === 1 &&
                `${candidates[0]!.provider}/${candidates[0]!.model}` !== target);

            const hopPriorities = candidates.map((candidate) => {
              if (data && isFreeCandidate(candidate, data)) return null;
              runningPriority += 1;
              return runningPriority;
            });

            return (
              <li key={`${target}-${index}`} className="relative flex items-start gap-3">
                {!isLast ? (
                  <span
                    aria-hidden
                    className="pointer-events-none absolute left-[11px] top-6 bottom-[-14px] w-px bg-surface-3"
                  />
                ) : null}
                <span
                  className={cx(
                    "relative z-10 mt-2.5 flex h-6 w-6 shrink-0 items-center justify-center rounded-full font-mono text-caption font-semibold",
                    isFree
                      ? "bg-bgw-sage-soft text-bgw-sage"
                      : index === 0
                        ? "bg-bgw-primary text-bgw-on-primary"
                        : "bg-bgw-subtle text-bgw-muted",
                  )}
                >
                  {index + 1}
                </span>

                <div className="min-w-0 flex-1 rounded-xl border border-bgw-border bg-bgw-surface px-3.5 py-2.5 shadow-[0_1px_2px_rgba(0,0,0,0.03)]">
                  <div className="flex items-center justify-between gap-2">
                    <span
                      className="min-w-0 truncate font-mono text-caption font-medium text-bgw-ink"
                      title={target}
                    >
                      {target}
                    </span>
                    {query?.isLoading ? (
                      <span className="shrink-0 font-mono text-caption text-bgw-muted">
                        Resolving…
                      </span>
                    ) : query?.isError ? (
                      <span className="shrink-0 rounded bg-[var(--color-neg-tint)] px-1.5 py-0.5 font-mono text-caption font-semibold text-[var(--color-neg-ink)]">
                        error
                      </span>
                    ) : isFree ? (
                      <span className="shrink-0 rounded bg-bgw-sage-soft px-2 py-0.5 font-mono text-caption font-semibold text-bgw-sage">
                        free-tier
                      </span>
                    ) : expanded ? (
                      <span className="shrink-0 text-caption font-medium text-bgw-muted">
                        Expanded
                      </span>
                    ) : hopPriorities[0] !== null && hopPriorities[0] !== undefined ? (
                      <span className="shrink-0 rounded bg-bgw-subtle px-2 py-0.5 font-mono text-caption font-medium text-bgw-muted">
                        Priority {hopPriorities[0]}
                      </span>
                    ) : null}
                  </div>

                  {query?.isError ? (
                    <div className="mt-2 flex items-start gap-1.5 rounded-lg bg-[var(--color-neg-tint)] px-2.5 py-1.5 text-caption text-[var(--color-neg-ink)]">
                      <WarningCircle size={13} aria-hidden className="mt-0.5 shrink-0" />
                      <span className="min-w-0 break-words">{errorMessage(query.error)}</span>
                    </div>
                  ) : null}

                  {data && expanded ? (
                    <div className="mt-2.5 ml-1 flex flex-col gap-1.5 border-l border-bgw-border pl-3">
                      {routeSteps.length > 0 ? (
                        <div className="flex flex-wrap gap-1">
                          {routeSteps.map((step, stepIndex) => (
                            <span
                              key={`${step.kind}-${stepIndex}`}
                              className="rounded bg-bgw-elevated px-1.5 py-0.5 font-mono text-caption text-bgw-muted"
                              title={step.summary}
                            >
                              {step.summary}
                            </span>
                          ))}
                        </div>
                      ) : null}

                      {candidates.length === 0 ? (
                        <span className="text-caption text-bgw-muted">
                          No active upstream candidates matched.
                        </span>
                      ) : (
                        candidates.map((candidate, candidateIndex) => {
                          const candidateFree = isFreeCandidate(candidate, data);
                          const priority = hopPriorities[candidateIndex];
                          const ref = `${candidate.provider}/${candidate.model}`;
                          return (
                            <div
                              key={`${ref}-${candidate.connection_id}-${candidateIndex}`}
                              className="flex items-center justify-between gap-2"
                            >
                              <span
                                className="min-w-0 truncate font-mono text-caption text-bgw-ink"
                                title={`${ref} (${candidate.connection_id})`}
                              >
                                {ref}
                              </span>
                              {candidateFree ? (
                                <span className="shrink-0 rounded bg-bgw-sage-soft px-2 py-0.5 font-mono text-caption font-semibold text-bgw-sage">
                                  free-tier
                                </span>
                              ) : (
                                <span className="shrink-0 rounded bg-bgw-subtle px-2 py-0.5 font-mono text-caption font-medium text-bgw-muted">
                                  Priority {priority ?? candidateIndex + 1}
                                </span>
                              )}
                            </div>
                          );
                        })
                      )}
                    </div>
                  ) : null}
                </div>
              </li>
            );
          })}
        </ol>
      )}
    </aside>
  );
}
