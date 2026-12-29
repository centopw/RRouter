import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { cx } from "../lib/cx";
import { compact } from "../lib/format";

export function ChartTip() {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const move = (event: PointerEvent) => {
      const tip = ref.current;
      if (!tip) return;
      const target = event.target instanceof Element ? event.target.closest<HTMLElement | SVGElement>("[data-tip]") : null;
      tip.style.opacity = target ? "1" : "0";
      if (!target) return;
      tip.textContent = target.dataset.tip ?? "";
      const x = Math.min(event.clientX + 14, innerWidth - tip.offsetWidth - 8);
      const y = Math.max(event.clientY - tip.offsetHeight - 12, 8);
      tip.style.transform = `translate(${x}px, ${y}px)`;
    };
    document.addEventListener("pointermove", move);
    return () => document.removeEventListener("pointermove", move);
  }, []);
  return (
    <div
      ref={ref}
      aria-hidden
      className="pointer-events-none fixed left-0 top-0 z-[var(--z-toast)] whitespace-pre rounded-xl bg-fg px-3 py-2 text-small font-medium text-bg opacity-0 transition-opacity"
    />
  );
}

export function Plot({ label, height, className, children }: {
  label: string;
  height: number;
  className?: string;
  children: (width: number) => ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useEffect(() => {
    const element = ref.current;
    if (!element) return;
    const observer = new ResizeObserver(([entry]) => setWidth(Math.floor(entry!.contentRect.width)));
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  return (
    <div ref={ref} className={className} style={{ height }}>
      {width > 0 ? (
        <svg role="img" aria-label={label} width={width} height={height} className="block overflow-visible fill-muted text-small">
          {children(width)}
        </svg>
      ) : null}
    </div>
  );
}

export type Point = { value: number; tip: string };

function smooth(points: ReadonlyArray<readonly [number, number]>): string {
  return points
    .map(([x, y], index) => {
      if (index === 0) return `M${x},${y}`;
      const [px, py] = points[index - 1]!;
      const middle = (px + x) / 2;
      return `C${middle},${py} ${middle},${y} ${x},${y}`;
    })
    .join("");
}

export function BleedArea({ points, color, label }: { points: ReadonlyArray<Point>; color: string; label: string }) {
  const gradient = useId();
  const height = 96;
  const max = Math.max(1, ...points.map((point) => point.value));
  if (points.length < 2) return null;
  return (
    <Plot label={label} height={height} className="chart-bleed absolute inset-x-0 bottom-0">
      {(width) => {
        const line = smooth(
          points.map(({ value }, index) => [(index * width) / (points.length - 1), height - 10 - (value / max) * (height - 24)]),
        );
        const band = width / points.length;
        return (
          <>
            <defs>
              <linearGradient id={gradient} x2="0" y2="1">
                <stop stopColor={color} stopOpacity={0.34} />
                <stop offset={1} stopColor={color} stopOpacity={0} />
              </linearGradient>
            </defs>
            <g className="chart-sweep">
              <path d={`${line}L${width},${height}L0,${height}Z`} fill={`url(#${gradient})`} />
              <path d={line} fill="none" stroke={color} strokeWidth={2} strokeLinecap="round" />
            </g>
            {points.map(({ tip }, index) => (
              <rect key={index} className="chart-band" x={index * band} width={band} height={height} data-tip={tip} />
            ))}
          </>
        );
      }}
    </Plot>
  );
}

export type Column = { base: number; top: number; label: string; tip: string };

function axisMax(value: number): number {
  const step = 10 ** Math.floor(Math.log10(Math.max(1, value)));
  return Math.ceil(value / step) * step || 1;
}

export function StackedColumns({ columns, height, label }: { columns: ReadonlyArray<Column>; height: number; label: string }) {
  const max = axisMax(Math.max(1, ...columns.map((column) => column.base + column.top)));
  return (
    <Plot label={label} height={height}>
      {(width) => {
        const left = 42;
        const floor = height - 24;
        const step = (width - left) / columns.length;
        const bar = Math.min(step - 3, 34);
        const scale = (value: number) => (value / max) * (floor - 8);
        const every = Math.max(1, Math.ceil(64 / step));
        return (
          <>
            {[0, 0.5, 1].map((share) => (
              <g key={share}>
                <line x1={left} x2={width} y1={floor - scale(max * share)} y2={floor - scale(max * share)} className="stroke-surface-3" />
                <text x={0} y={floor - scale(max * share) + 4}>{share ? compact(max * share) : 0}</text>
              </g>
            ))}
            {columns.map((column, index) => {
              const x = left + index * step + (step - bar) / 2;
              const base = scale(column.base);
              const top = scale(column.top);
              const last = index === columns.length - 1;
              return (
                <g key={index}>
                  <g className="chart-grow" style={{ animationDelay: `${index * 14}ms` }}>
                    {base > 1 ? <rect x={x} y={floor - base} width={bar} height={base} rx={Math.min(4, base / 2)} className="fill-pos-fill" /> : null}
                    {top > 1 ? (
                      <rect
                        x={x}
                        y={floor - base - top - (base > 1 ? 2 : 0)}
                        width={bar}
                        height={top}
                        rx={Math.min(4, top / 2)}
                        className="fill-[color-mix(in_srgb,var(--color-pos-fill)_38%,var(--color-surface))]"
                      />
                    ) : null}
                  </g>
                  {(columns.length - 1 - index) % every === 0 ? (
                    <text x={last && step < 60 ? width : x + bar / 2} y={height - 2} textAnchor={last && step < 60 ? "end" : "middle"}>
                      {column.label}
                    </text>
                  ) : null}
                  <rect className="chart-band" x={left + index * step} width={step} height={floor} data-tip={column.tip} />
                </g>
              );
            })}
          </>
        );
      }}
    </Plot>
  );
}

export type HeatRow = { label: string; cells: ReadonlyArray<Point> };

export function HourHeat({ rows, height, label }: { rows: ReadonlyArray<HeatRow>; height: number; label: string }) {
  const max = Math.max(1, ...rows.flatMap((row) => row.cells.map((cell) => cell.value)));
  return (
    <Plot label={label} height={height}>
      {(width) => {
        const left = 34;
        const cellWidth = (width - left) / 24;
        const cellHeight = (height - 20) / rows.length;
        const shade = (value: number) =>
          value > 0
            ? `color-mix(in srgb, var(--color-pos-fill) ${18 + (Math.ceil(Math.sqrt(value / max) * 5) / 5) * 82}%, var(--color-surface))`
            : "var(--color-surface-2)";
        return (
          <g className="chart-sweep">
            {rows.map((row, y) => (
              <g key={row.label}>
                <text y={y * cellHeight + cellHeight / 2 + 4}>{row.label}</text>
                {row.cells.map((cell, x) => (
                  <rect
                    key={x}
                    x={left + x * cellWidth + 1}
                    y={y * cellHeight + 1}
                    width={cellWidth - 2}
                    height={cellHeight - 2}
                    rx={4}
                    fill={shade(cell.value)}
                    data-tip={cell.tip}
                  />
                ))}
              </g>
            ))}
            {[0, 6, 12, 18].map((hour) => (
              <text key={hour} x={left + hour * cellWidth + 1} y={height - 1}>{String(hour).padStart(2, "0")}:00</text>
            ))}
          </g>
        );
      }}
    </Plot>
  );
}

export type SplitPart = { label: string; value: number; color: string };

export function SplitBar({ parts, className }: { parts: ReadonlyArray<SplitPart>; className?: string }) {
  const shown = parts.filter((part) => part.value > 0);
  return (
    <div className={cx("mt-auto pt-3.5", className)}>
      <div aria-hidden className="flex h-3 gap-[3px]">
        {shown.map((part) => (
          <span key={part.label} className="min-w-1.5 rounded-full" style={{ flexGrow: part.value, backgroundColor: part.color }} />
        ))}
      </div>
      <dl className="mt-1">
        {shown.map((part) => (
          <div key={part.label} className="mt-1 flex items-center gap-2 text-small">
            <span aria-hidden className="size-2 shrink-0 rounded-full" style={{ backgroundColor: part.color }} />
            <dt className="truncate text-muted">{part.label}</dt>
            <dd className="num ml-auto font-semibold">{part.value.toLocaleString()}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}
