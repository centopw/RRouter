import { Plot } from "../../components/charts";
import { compact } from "../../lib/format";
import type { FlowNode, RequestFlow } from "./flow-model";

const BAR = 9;

type Box = FlowNode & { index: number; y: number; height: number; labelY: number };

function stack(nodes: FlowNode[], unit: number, gap: number): Box[] {
  let y = 4;
  let lastLabel = -99;
  return nodes
    .map((node, index) => ({ ...node, index }))
    .filter((node) => node.requests > 0)
    .map((node) => {
      const height = Math.max(node.requests * unit, 3);
      const labelY = Math.max(y + height / 2 + 4, lastLabel + 17);
      lastLabel = labelY;
      const box = { ...node, y, height, labelY };
      y += height + gap;
      return box;
    });
}

function ribbon(x1: number, y1: number, x2: number, y2: number, thickness: number): string {
  const middle = (x1 + x2) / 2;
  return `M${x1},${y1}C${middle},${y1} ${middle},${y2} ${x2},${y2}V${y2 + thickness}C${middle},${y2 + thickness} ${middle},${y1 + thickness} ${x1},${y1 + thickness}Z`;
}

export function RequestFlowChart({ flow, height }: { flow: RequestFlow; height: number }) {
  return (
    <Plot label="Requests from providers to models" height={height}>
      {(width) => {
        const small = width < 500;
        const gap = small ? 12 : 16;
        const unit = (height - 8 - gap * 5) / Math.max(1, flow.total);
        const sources = stack(flow.sources, unit, gap);
        const targets = stack(flow.targets, unit, gap);
        const middle = small ? 0 : width * 0.3;
        const right = small ? width * 0.52 : width - 208;
        const trunk = flow.total * unit;
        const trunkY = (height - trunk) / 2;
        const leaving = new Map<number, number>();
        const arriving = new Map<number, number>();
        let trunkOffset = trunkY;
        return (
          <g className="chart-sweep">
            <g className="chart-flows">
              {small
                ? null
                : sources.map((source) => {
                    const from = trunkOffset;
                    trunkOffset += source.requests * unit;
                    return (
                      <path
                        key={source.index}
                        d={ribbon(BAR + 2, from, middle - 2, source.y, Math.max(source.requests * unit, 1.5))}
                        fill={source.color}
                        data-tip={`${source.label}\n${source.requests.toLocaleString()} requests`}
                      />
                    );
                  })}
              {flow.links.map((link) => {
                const source = sources.find((box) => box.index === link.source)!;
                const target = targets.find((box) => box.index === link.target)!;
                const out = leaving.get(link.source) ?? 0;
                const into = arriving.get(link.target) ?? 0;
                const thickness = link.requests * unit;
                leaving.set(link.source, out + thickness);
                arriving.set(link.target, into + thickness);
                return (
                  <path
                    key={`${link.source}-${link.target}`}
                    d={ribbon(middle + BAR + 2, source.y + out, right - 2, target.y + into, Math.max(thickness, 1.5))}
                    fill={source.color}
                    data-tip={`${source.label} to ${target.label}\n${link.requests.toLocaleString()} requests`}
                  />
                );
              })}
            </g>
            {small ? null : <rect y={trunkY} width={BAR} height={trunk} rx={4} className="fill-fg" />}
            {[...sources.map((box) => ({ box, x: middle })), ...targets.map((box) => ({ box, x: right }))].map(({ box, x }) => (
              <g key={`${x}-${box.index}`}>
                <rect x={x} y={box.y} width={BAR} height={box.height} rx={Math.min(4, box.height / 2)} fill={box.color} />
                <text
                  x={x + BAR + 9}
                  y={box.labelY}
                  className="stroke-surface"
                  strokeWidth={box.height < 14 ? 5 : 0}
                  strokeLinejoin="round"
                  paintOrder="stroke"
                >
                  <tspan className="fill-fg font-semibold">{shorten(box.label, small ? 18 : 24)}</tspan>
                  {small ? null : <tspan dx={5}>{compact(box.requests)}</tspan>}
                </text>
              </g>
            ))}
          </g>
        );
      }}
    </Plot>
  );
}

function shorten(label: string, max: number): string {
  return label.length > max ? `${label.slice(0, max - 1)}…` : label;
}
