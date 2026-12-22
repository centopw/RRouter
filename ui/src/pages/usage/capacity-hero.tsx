import { Link } from "react-router-dom";
import { GatewayLines } from "../../components/gateway-lines";
import { HERO_PRIMARY, HERO_SECONDARY, HeroTile } from "../../components/molecules/Tile";
import { ProviderIcon } from "../../components/provider-icon";
import {
  capacityHeadline, limitLeft, timeSpan, type CapacityKnowledge, type ProviderCapacity,
} from "./capacity";

const MAX_BARS = 46;

function fitting(providers: ProviderCapacity[]): ProviderCapacity[] {
  let bars = 0;
  return providers.filter((provider, index) => {
    bars += Math.max(3, provider.limited.length);
    return index === 0 || bars <= MAX_BARS;
  });
}

function LimitBars({ providers, now }: { providers: ProviderCapacity[]; now: number }) {
  const limited = providers.filter((provider) => provider.limited.length > 0);
  const shown = fitting(limited);
  const total = shown.reduce((sum, provider) => sum + provider.limited.length, 0);
  const gap = total > 24 ? 2 : total > 12 ? 3 : 6;
  if (limited.length === 0) return <GatewayLines />;
  return (
    <div
      role="img"
      aria-label="Limit left on each account, grouped by provider"
      className="flex h-full justify-end gap-5 px-[22px] pt-[22px]"
    >
      {shown.map(({ provider, label, limited: accounts }) => (
        <div key={provider} className="flex min-w-7 flex-col" style={{ flex: `0 1 ${accounts.length * 58}px` }}>
          <div className="flex h-[104px] sm:h-[146px]" style={{ gap }}>
            {[...accounts].sort((a, b) => limitLeft(b) - limitLeft(a)).map((account, index) => {
              const left = limitLeft(account);
              return (
                <span
                  key={account.key}
                  className="relative min-w-[3px] flex-1 overflow-hidden rounded-xl bg-tile-ink/13"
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
          <span className="mt-3 flex min-w-0 items-center gap-2 text-small font-semibold">
            <ProviderIcon provider={provider} size={18} mono />
            {accounts.length > 1 ? <span className="truncate">{label}</span> : null}
          </span>
        </div>
      ))}
      {shown.length < limited.length ? (
        <span className="self-center whitespace-nowrap text-small font-semibold">+{limited.length - shown.length} more</span>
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
