import { BookOpenIcon, ChatTextIcon, DatabaseIcon, ShieldCheckIcon } from "@phosphor-icons/react";
import { BrandMark } from "../../components/brand-mark";
import { HeroTile } from "../../components/molecules/Tile";
import { ProviderIcon } from "../../components/provider-icon";

const PROMPTS = [
  { icon: BookOpenIcon, label: "Explain", text: "Explain what this gateway does in two sentences." },
  { icon: DatabaseIcon, label: "Write SQL", text: "Write a SQL query that joins users to their latest order." },
  { icon: ShieldCheckIcon, label: "Weigh risks", text: "Summarise the risks of sending customer data to three providers." },
  { icon: ChatTextIcon, label: "Draft text", text: "Draft a one-paragraph changelog for a retry policy." },
];

function RoundTrip({ provider }: { provider: string }) {
  return (
    <svg aria-hidden viewBox="330 0 350 236" preserveAspectRatio="xMaxYMid meet" className="h-full w-full">
      {[-46, -23, 0, 23, 46].map((offset) => (
        <path
          key={offset}
          d={`M318,${118 + offset}C365,${118 + offset} 370,118 415,118`}
          fill="none"
          className="stroke-tile-ink"
          strokeWidth={offset === 0 ? 5 : 1.6}
          opacity={offset === 0 ? 0.85 : 0.28}
        />
      ))}
      <path d="M415,118C450,14 575,14 612,118" fill="none" className="stroke-tile-ink" strokeWidth={5} opacity={0.85} />
      <path
        d="M612,118C575,222 450,222 415,118"
        fill="none"
        className="stroke-tile-ink"
        strokeWidth={8}
        strokeLinecap="round"
        strokeDasharray="0.1 14"
      />
      <path d="M489,20h50a11,11 0 0 1 11,11v19a11,11 0 0 1 -11,11h-30l-13,12v-12h-7a11,11 0 0 1 -11,-11v-19a11,11 0 0 1 11,-11Z" className="fill-tile-ink" />
      <path d="M493,35h42M493,46h26" className="stroke-tile-violet" strokeWidth={4} strokeLinecap="round" />
      <circle cx={415} cy={118} r={33} className="fill-tile-ink" />
      <svg x={397} y={100} width={36} height={36} className="text-white">
        <BrandMark decorative />
      </svg>
      <foreignObject x={579} y={85} width={66} height={66}>
        <span className="grid size-[66px] place-items-center rounded-2xl bg-tile-plate text-tile-ink">
          <ProviderIcon provider={provider} size={34} mono />
        </span>
      </foreignObject>
    </svg>
  );
}

export function PlaygroundHero({ provider, modelLabel, onPick }: {
  provider: string;
  modelLabel: string;
  onPick: (prompt: string) => void;
}) {
  return (
    <>
      <HeroTile
        tone="violet"
        title={modelLabel ? `Try ${modelLabel}` : "Pick a model to try"}
        detail="Messages take the same route as your clients, so replies, speed and cost are real."
        art={<RoundTrip provider={provider} />}
      />
      <div role="group" aria-label="Example prompts" className="grid grid-cols-2 gap-2.5 xl:grid-cols-4">
        {PROMPTS.map(({ icon: Icon, label, text }) => (
          <button
            key={label}
            type="button"
            onClick={() => onPick(text)}
            className="flex flex-col rounded-2xl bg-surface p-4 text-left transition-colors hover:bg-surface-2 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
          >
            <span className="grid size-[38px] place-items-center rounded-xl bg-surface-3 text-fg">
              <Icon size={20} aria-hidden />
            </span>
            <span className="mt-3 text-body font-semibold text-fg">{label}</span>
            <span className="mt-0.5 text-small text-muted text-pretty">{text}</span>
          </button>
        ))}
      </div>
    </>
  );
}
