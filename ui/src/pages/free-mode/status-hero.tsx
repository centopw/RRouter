import { ArrowsClockwise } from "@phosphor-icons/react";
import { GiftArt } from "../../components/hero-art";
import { HERO_PRIMARY, HERO_SECONDARY, HeroTile, Tile } from "../../components/molecules/Tile";
import { CopyIconButton } from "../../components/ui";
import { ago, when } from "../../lib/format";
import { statusHeadline, type FreeModeState } from "../../lib/free-mode-model";

export function StatusHero({
  state,
  togglingPool,
  probingPool,
  refreshing,
  onTogglePool,
  onRefresh,
}: {
  state: FreeModeState;
  togglingPool: boolean;
  probingPool: boolean;
  refreshing: boolean;
  onTogglePool: (enabled: boolean) => void;
  onRefresh: () => void;
}) {
  const testing = probingPool || (refreshing && state.enabled);
  const headline = statusHeadline(state, testing);
  const failedCatalogs = state.catalogs.filter((catalog) => catalog.error !== null);
  const checkedAt =
    state.last_checked_at !== null && state.last_checked_at > 0 ? state.last_checked_at : null;

  return (
    <>
      <HeroTile tone={state.enabled ? "mint" : "violet"} title={headline.title} detail={headline.detail} art={<GiftArt on={state.enabled} />}>
        <button
          type="button"
          className={state.enabled ? HERO_SECONDARY : HERO_PRIMARY}
          disabled={togglingPool}
          onClick={() => onTogglePool(!state.enabled)}
        >
          {togglingPool ? "Saving…" : state.enabled ? "Turn off" : "Turn on"}
        </button>
        <button type="button" className={state.enabled ? HERO_PRIMARY : HERO_SECONDARY} disabled={togglingPool || refreshing} onClick={onRefresh}>
          <ArrowsClockwise size={18} aria-hidden />
          {refreshing ? "Checking…" : state.enabled ? "Test models" : "Look for models"}
        </button>
      </HeroTile>
      <Tile title="Free models" span="col-span-12 min-[1180px]:col-span-4">
        <p className="flex items-baseline gap-1.5">
          <span className="text-kpi font-bold tnum">{state.summary.working.toLocaleString()}</span>
          <span className="text-small text-muted tnum">of {state.summary.usable.toLocaleString()} answered</span>
        </p>
        <p className="text-small text-muted" title={checkedAt !== null ? when(checkedAt) : undefined}>
          {checkedAt !== null ? `Tested ${ago(checkedAt)}` : "Not tested yet"}
        </p>
        <p className="mt-auto flex items-center gap-1 pt-4 text-small text-muted">
          Use the model name <code className="font-mono text-fg">{state.ref}</code>
          <CopyIconButton value={state.ref} label={`Copy the model name ${state.ref}`} />
        </p>
      </Tile>
      {failedCatalogs.length > 0 ? (
        <div role="alert" className="col-span-12 rounded-2xl bg-warn-tint px-[22px] py-4 text-small text-warn-ink">
          {failedCatalogs.map((catalog) => (
            <p key={catalog.provider}>
              Could not refresh the models of {catalog.provider}: {catalog.error}
            </p>
          ))}
        </div>
      ) : null}
    </>
  );
}
