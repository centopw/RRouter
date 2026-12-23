import { Tile } from "../molecules/Tile";
import { cx } from "../../lib/cx";
import type { Figure, HeroSummary } from "./panel-model";

export function WhatHappened({ summary, figures }: { summary: HeroSummary; figures: Figure[] }) {
  return (
    <>
      <section
        className={cx(
          "col-span-12 flex min-w-0 flex-col gap-1 self-start overflow-hidden rounded-2xl px-[22px] py-4 text-tile-ink",
          summary.tone === "mint" ? "bg-tile-mint" : "bg-tile-coral",
          figures.length > 0 && "lg:col-span-5",
        )}
      >
        <p className="text-title font-bold text-balance">{summary.sentence}</p>
        {summary.detail ? <p className="text-small text-tile-ink/80">{summary.detail}</p> : null}
        {summary.error ? <p className="break-words text-body text-tile-ink/90">{summary.error}</p> : null}
        {summary.next ? <p className="max-w-[64ch] text-small text-tile-ink/80">{summary.next}</p> : null}
      </section>
      {figures.length > 0 ? (
        <Tile span="col-span-12 lg:col-span-7" className="justify-center">
          <dl className="grid grid-cols-3 gap-3">
            {figures.map((figure) => (
              <div key={figure.label} className="min-w-0">
                <dt className="text-small text-muted">{figure.label}</dt>
                <dd
                  className={
                    figure.quiet
                      ? "text-body font-medium text-muted"
                      : "text-title font-bold tabular-nums"
                  }
                >
                  {figure.value}
                </dd>
                {figure.note ? <p className="text-small text-muted">{figure.note}</p> : null}
              </div>
            ))}
          </dl>
        </Tile>
      ) : null}
    </>
  );
}
