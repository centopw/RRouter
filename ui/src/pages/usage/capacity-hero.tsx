import { Link } from "react-router-dom";
import { GatewayLines } from "../../components/gateway-lines";
import { HERO_PRIMARY, HERO_SECONDARY, HeroTile } from "../../components/molecules/Tile";
import { ProviderIcon } from "../../components/provider-icon";
import {
  capacityHeadline, limitLeft, timeSpan, type CapacityKnowledge, type ProviderCapacity,
} from "./capacity";

const MAX_PROVIDERS = 4;
const MAX_ACCOUNT_BARS = 12;
function LimitBars({ providers, now }: { providers: ProviderCapacity[]; now: number }) {
  const limited = providers.filter((provider) => provider.limited.length > 0);
  const shown = limited.slice(0, MAX_PROVIDERS);
  const total = shown.reduce((sum, provider) => sum + provider.limited.length, 0);
  const gap = total > 12 ? 1 : total > 8 ? 2 : total > 4 ? 3 : 5;
  if (limited.length === 0) return <GatewayLines />;
  const clipped = shown.filter((provider) => provider.limited.length > MAX_ACCOUNT_BARS);
  const aria = [
    "Limit left on each account, grouped by provider",
    shown.length < limited.length
      ? `the ${shown.length} most urgent of ${limited.length} providers are drawn`
      : null,
    ...clipped.map(
      (provider) =>
        `${provider.label}: only the ${MAX_ACCOUNT_BARS} accounts with the least limit left of ${provider.limited.length} are drawn`,
    ),
  ].filter(Boolean);
  return (
    <div
      role="img"
      aria-label={`${aria.join("; ")}.`}
      className="flex h-full min-w-0 justify-end gap-3 px-[22px] pb-3.5 pt-4"
    >
      {shown.map(({ provider, label, limited: accounts }) => (
        <div key={provider} className="flex h-full min-w-[18px] flex-col" style={{ flex: `0 1 ${accounts.length * 58}px` }}>
          <div className="flex min-h-0 flex-1" style={{ gap }}>
            {[...accounts].sort((a, b) => limitLeft(b) - limitLeft(a)).slice(-MAX_ACCOUNT_BARS).map((account, index) => {
              const left = limitLeft(account);
              return (
                <span
                  key={account.key}
                  className="relative min-w-[2px] flex-1 overflow-hidden rounded-xl bg-tile-ink/13"
                  data-tip={`${account.accountName}\n${left}% of the limit left${account.earliestHitAt === null ? "" : `\nRuns out in ${timeSpan(account.earliestHitAt - now)}`}`}
                >
                  <span
                    className="chart-grow absolute inset-x-0 bottom-0 rounded-xl bg-tile-ink"
                    style={{ height: `${left}%`, animationDelay: `${index * 25}ms` }}
                  />
                </span>
              );
            })}
          </div>
          <span className="mt-2 flex min-w-0 items-center gap-2 overflow-hidden text-caption font-semibold">
            <ProviderIcon provider={provider} size={18} mono className="shrink-0" />
            {accounts.length > 1 ? <span className="truncate">{label}</span> : null}
            {accounts.length > MAX_ACCOUNT_BARS ? (
              <span className="shrink-0 whitespace-nowrap">
                lowest {MAX_ACCOUNT_BARS} of {accounts.length}
              </span>
            ) : null}
          </span>
        </div>
      ))}
      {shown.length < limited.length ? (
        <span className="shrink-0 self-center whitespace-nowrap text-caption font-semibold">+{limited.length - shown.length} more</span>
      ) : null}
    </div>
  );
}

export function CapacityHero({ providers, knowledge, now, onRetry }: {
  providers: ProviderCapacity[];
  knowledge: CapacityKnowledge;
  now: number;
  onRetry: () => void;
}) {
  const { tone, title, detail } = capacityHeadline(providers, knowledge, now);
  return (
    <HeroTile tone={tone} title={title} detail={detail} art={<LimitBars providers={providers} now={now} />}>
      {knowledge === "error" ? (
        <button type="button" onClick={onRetry} className={HERO_PRIMARY}>Try again</button>
      ) : (
        <Link to="/providers" viewTransition className={HERO_PRIMARY}>Review accounts</Link>
      )}
      {knowledge === "admin_only" ? null : (
        <Link to="/providers?add=new" className={HERO_SECONDARY}>Add an account</Link>
      )}
    </HeroTile>
  );
}
