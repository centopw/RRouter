import { BrandMark } from "./brand-mark";

export function GatewayLines() {
  return (
    <div aria-hidden className="relative h-full">
      <svg viewBox="350 0 330 236" preserveAspectRatio="xMaxYMid slice" className="h-full w-full">
        {Array.from({ length: 17 }, (_, index) => {
          const y = -22 + index * 17.5;
          const strong = index % 4 === 1;
          return (
            <path
              key={index}
              d={`M350,${y}C460,${y} 460,118 570,118`}
              fill="none"
              className="stroke-tile-ink"
              strokeWidth={strong ? 5 : 1.6}
              opacity={strong ? 0.85 : 0.28}
            />
          );
        })}
        <path d="M570,118H700" className="stroke-tile-ink" strokeWidth={22} />
        <circle cx={570} cy={118} r={33} className="fill-tile-ink" />
        <svg x={552} y={100} width={36} height={36} className="text-white">
          <BrandMark decorative className="h-9 w-9" />
        </svg>
      </svg>
    </div>
  );
}
