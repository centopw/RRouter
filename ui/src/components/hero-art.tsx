import type { ReactNode } from "react";

const INK = "stroke-tile-ink";

function Scene({ children }: { children: ReactNode }) {
  return (
    <svg aria-hidden viewBox="0 0 360 226" preserveAspectRatio="xMaxYMid meet" className="h-full w-full" fill="none">
      {children}
    </svg>
  );
}

export function BadgeArt({ initial }: { initial: string }) {
  return (
    <Scene>
      <path d="M196,-6L240,46M284,-6L240,46" className={INK} strokeWidth={5} opacity={0.35} />
      <rect x={156} y={42} width={168} height={204} rx={22} className="fill-tile-plate" />
      <rect x={222} y={54} width={36} height={8} rx={4} className="fill-tile-ink" opacity={0.25} />
      <circle cx={240} cy={118} r={36} className="fill-tile-ink" />
      <text x={240} y={131} textAnchor="middle" className="fill-white text-[36px] font-bold">{initial}</text>
      <path d="M196,176h88M212,196h56" className={INK} strokeWidth={8} strokeLinecap="round" opacity={0.3} />
    </Scene>
  );
}

export function DevicesArt() {
  return (
    <Scene>
      <rect x={92} y={48} width={178} height={116} rx={14} className="fill-tile-ink" />
      <rect x={102} y={58} width={158} height={96} rx={7} className="fill-tile-plate" />
      <path d="M118,78h54M118,96h94M118,114h72" className={INK} strokeWidth={7} strokeLinecap="round" opacity={0.3} />
      <path d="M70,176h222" className={INK} strokeWidth={13} strokeLinecap="round" />
      <rect x={264} y={92} width={66} height={104} rx={15} className="fill-tile-plate stroke-tile-ink" strokeWidth={8} />
      <path d="M288,180h18" className={INK} strokeWidth={5} strokeLinecap="round" />
      <path d="M284,138l10,10l18,-20" className={INK} strokeWidth={7} strokeLinecap="round" strokeLinejoin="round" />
    </Scene>
  );
}

export function LockArt() {
  return (
    <Scene>
      {[72, 100, 128].map((radius, index) => (
        <circle key={radius} cx={246} cy={118} r={radius} className={INK} strokeWidth={2} opacity={0.28 - index * 0.07} />
      ))}
      <path d="M216,104V78a30,30 0 0 1 60,0v26" className={INK} strokeWidth={13} strokeLinecap="round" />
      <rect x={194} y={98} width={104} height={82} rx={20} className="fill-tile-ink" />
      <circle cx={246} cy={132} r={10} className="fill-tile-plate" />
      <path d="M246,136v20" className="stroke-tile-plate" strokeWidth={8} strokeLinecap="round" />
    </Scene>
  );
}

export function GuardArt({ on }: { on: boolean }) {
  return (
    <Scene>
      <path d="M40,118H190" className={INK} strokeWidth={5} opacity={0.85} />
      <path d="M260,118H372" className={INK} strokeWidth={on ? 5 : 8} strokeLinecap="round" strokeDasharray={on ? undefined : "0.1 15"} />
      <path d="M226,44l56,20v46c0,38 -24,62 -56,76c-32,-14 -56,-38 -56,-76v-46Z" className={on ? "fill-tile-ink" : "fill-tile-plate stroke-tile-ink"} strokeWidth={on ? 0 : 7} />
      {on ? (
        <path d="M202,114l17,17l33,-36" className="stroke-tile-plate" strokeWidth={10} strokeLinecap="round" strokeLinejoin="round" />
      ) : (
        <path d="M206,116h40" className={INK} strokeWidth={9} strokeLinecap="round" />
      )}
    </Scene>
  );
}

export function PulseArt() {
  return (
    <Scene>
      {[56, 104, 152].map((y, index) => (
        <g key={y}>
          <rect x={150} y={y - 22} width={180} height={40} rx={12} className={index === 0 ? "fill-tile-ink" : "fill-tile-plate"} />
          <circle cx={172} cy={y - 2} r={6} className={index === 0 ? "fill-tile-mint" : "fill-tile-ink"} />
          <path d={`M194,${y - 2}h${[92, 64, 78][index]}`} className={index === 0 ? "stroke-tile-plate" : INK} strokeWidth={6} strokeLinecap="round" opacity={0.4} />
        </g>
      ))}
      <path d="M40,190H130l14,-22l20,40l18,-30l10,12H372" className={INK} strokeWidth={5} strokeLinejoin="round" strokeLinecap="round" />
    </Scene>
  );
}

export function CaptureArt({ on }: { on: boolean }) {
  return (
    <Scene>
      <rect x={152} y={34} width={136} height={172} rx={18} className="fill-tile-plate" transform="rotate(5 220 120)" opacity={0.55} />
      <rect x={146} y={30} width={136} height={172} rx={18} className="fill-tile-plate" />
      <path
        d="M168,64h64M168,88h92M168,112h76M168,136h92M168,160h50"
        className={INK}
        strokeWidth={8}
        strokeLinecap="round"
        strokeDasharray={on ? undefined : "0.1 14"}
        opacity={on ? 0.75 : 0.35}
      />
      <circle cx={288} cy={174} r={29} className="fill-tile-ink" />
      {on ? <circle cx={288} cy={174} r={11} className="fill-tile-coral" /> : <path d="M277,174h22" className="stroke-tile-plate" strokeWidth={7} strokeLinecap="round" />}
    </Scene>
  );
}

const DAYS = [22, 30, 27, 44, 52, 48, 70, 88, 81, 112, 134, 150];

export function HistoryArt() {
  return (
    <Scene>
      {DAYS.map((height, index) => (
        <rect
          key={index}
          x={64 + index * 23}
          y={196 - height}
          width={15}
          height={height}
          rx={6}
          className="fill-tile-ink"
          opacity={0.12 + (index / DAYS.length) * 0.85}
        />
      ))}
      <path d="M52,204H350" className={INK} strokeWidth={4} strokeLinecap="round" opacity={0.35} />
    </Scene>
  );
}

export function EventsArt({ on }: { on: boolean }) {
  return (
    <Scene>
      {[58, 118, 178].map((y, index) => (
        <g key={y}>
          <path
            d={`M132,118C190,118 200,${y} 268,${y}`}
            className={INK}
            strokeWidth={on ? 5 : 7}
            strokeLinecap="round"
            strokeDasharray={on ? undefined : "0.1 14"}
            opacity={0.85}
          />
          <rect x={268} y={y - 22} width={62} height={44} rx={13} className={index === 1 ? "fill-tile-ink" : "fill-tile-plate"} />
          <path d={`M284,${y}h30`} className={index === 1 ? "stroke-tile-plate" : INK} strokeWidth={6} strokeLinecap="round" opacity={0.5} />
        </g>
      ))}
      <circle cx={122} cy={118} r={34} className="fill-tile-ink" />
      <path d="M126,98l-14,22h20l-12,20" className="stroke-tile-plate" strokeWidth={6} strokeLinecap="round" strokeLinejoin="round" />
    </Scene>
  );
}

export function LogArt({ on }: { on: boolean }) {
  return (
    <Scene>
      <rect x={112} y={34} width={218} height={176} rx={20} className="fill-tile-ink" />
      {[132, 146, 160].map((x) => <circle key={x} cx={x} cy={54} r={4} className="fill-tile-plate" opacity={0.4} />)}
      {on ? (
        <g className="stroke-tile-plate" strokeWidth={7} strokeLinecap="round">
          <path d="M132,84h26M176,84h104" opacity={0.85} />
          <path d="M132,108h26M176,108h72" opacity={0.6} />
          <path d="M132,132h26M176,132h124" opacity={0.45} />
          <path d="M132,156h26M176,156h88" opacity={0.3} />
        </g>
      ) : null}
      <path d={on ? "M132,184h16" : "M132,84h16"} className="stroke-tile-cyan" strokeWidth={8} strokeLinecap="round" />
    </Scene>
  );
}

export function PeopleArt() {
  return (
    <Scene>
      {[
        { x: 148, y: 128, r: 27, tone: "fill-tile-plate" },
        { x: 316, y: 128, r: 27, tone: "fill-tile-plate" },
        { x: 232, y: 96, r: 38, tone: "fill-tile-ink" },
      ].map(({ x, y, r, tone }) => (
        <g key={x} className={tone}>
          <circle cx={x} cy={y} r={r} />
          <path d={`M${x - r * 1.7},240v-${20 + r * 0.4}a${r * 1.7},${r * 1.7} 0 0 1 ${r * 3.4},0v60Z`} />
        </g>
      ))}
    </Scene>
  );
}

export function TeamArt() {
  return (
    <Scene>
      <path d="M150,116H236M236,58V174M236,58h30M236,116h30M236,174h30" className={INK} strokeWidth={5} strokeLinejoin="round" />
      <rect x={94} y={84} width={68} height={64} rx={18} className="fill-tile-ink" />
      <path d="M112,128V116M128,128V102M144,128V110" className="stroke-tile-plate" strokeWidth={7} strokeLinecap="round" />
      {[58, 116, 174].map((y, index) => (
        <g key={y}>
          <rect x={262} y={y - 21} width={74} height={42} rx={13} className="fill-tile-plate" />
          <circle cx={283} cy={y} r={8} className="fill-tile-ink" />
          <path d={`M300,${y}h${[20, 12, 16][index]}`} className={INK} strokeWidth={6} strokeLinecap="round" opacity={0.35} />
        </g>
      ))}
    </Scene>
  );
}

export function SqueezeArt() {
  return (
    <Scene>
      {[0, 1, 2, 3, 4].map((row) => (
        <g key={row} strokeLinecap="round">
          <path d={`M52,${58 + row * 30}H${[178, 150, 186, 140, 170][row]}`} className={INK} strokeWidth={13} opacity={0.22} />
          <path d={`M276,${86 + row * 16}h${[52, 40, 56, 34, 48][row]}`} className={INK} strokeWidth={9} />
        </g>
      ))}
      <path d="M212,40V72l22,20v52l-22,20v32" className={INK} strokeWidth={6} strokeLinejoin="round" strokeLinecap="round" />
      <path d="M340,58v120" className="stroke-tile-plate" strokeWidth={7} strokeLinecap="round" />
    </Scene>
  );
}

export function SearchArt() {
  return (
    <Scene>
      {[52, 104, 156].map((y, index) => (
        <g key={y}>
          <rect x={90} y={y - 18} width={210} height={40} rx={13} className="fill-tile-plate" opacity={index === 1 ? 1 : 0.55} />
          <path d={`M110,${y + 2}h${[96, 74, 110][index]}`} className={INK} strokeWidth={7} strokeLinecap="round" opacity={0.35} />
        </g>
      ))}
      <circle cx={262} cy={108} r={46} className="fill-tile-plate stroke-tile-ink" strokeWidth={13} />
      <path d="M296,142l34,34" className={INK} strokeWidth={17} strokeLinecap="round" />
      <path d="M240,98a26,26 0 0 1 20,-14" className={INK} strokeWidth={7} strokeLinecap="round" opacity={0.35} />
    </Scene>
  );
}

export function RankArt() {
  return (
    <Scene>
      {[224, 176, 132, 88].map((width, index) => (
        <g key={width}>
          <rect x={106} y={30 + index * 44} width={width} height={34} rx={12} className={index === 0 ? "fill-tile-ink" : "fill-tile-plate"} opacity={1 - index * 0.17} />
          <circle cx={126} cy={47 + index * 44} r={6} className={index === 0 ? "fill-tile-plate" : "fill-tile-ink"} />
        </g>
      ))}
      <path d="M72,186V46M52,66l20,-22l20,22" className={INK} strokeWidth={8} strokeLinecap="round" strokeLinejoin="round" />
    </Scene>
  );
}

const POINTS = [[112, 164], [146, 142], [130, 186], [206, 62], [236, 84], [250, 48], [288, 150], [318, 170], [306, 124]] as const;

export function VectorArt() {
  return (
    <Scene>
      <path d="M112,164L146,142L130,186ZM206,62L236,84L250,48ZM288,150L318,170L306,124Z" className={INK} strokeWidth={4} opacity={0.35} strokeLinejoin="round" />
      <path d="M146,142L206,62M236,84L288,150" className={INK} strokeWidth={4} strokeDasharray="0.1 11" strokeLinecap="round" />
      {POINTS.map(([x, y], index) => (
        <circle key={x} cx={x} cy={y} r={index % 3 === 0 ? 17 : 12} className={index % 3 === 0 ? "fill-tile-ink" : "fill-tile-plate"} />
      ))}
    </Scene>
  );
}

export function GiftArt({ on }: { on: boolean }) {
  return (
    <Scene>
      <rect x={156} y={92} width={148} height={112} rx={18} className="fill-tile-plate" opacity={on ? 1 : 0.6} />
      <rect x={142} y={70} width={176} height={42} rx={14} className="fill-tile-ink" opacity={on ? 1 : 0.45} />
      <path d="M230,70v134" className={INK} strokeWidth={14} opacity={on ? 1 : 0.45} />
      <path d="M230,68C196,66 178,44 194,30C212,18 228,44 230,68C232,44 248,18 266,30C282,44 264,66 230,68Z" className={INK} strokeWidth={9} strokeLinejoin="round" opacity={on ? 1 : 0.45} />
    </Scene>
  );
}
