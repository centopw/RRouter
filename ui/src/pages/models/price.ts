import type { ModelCost } from "../../lib/api";


export function isFree(cost: ModelCost | null | undefined): boolean {
  if (!cost) return false;
  return (
    cost.input === 0 &&
    cost.output === 0 &&
    (cost.cache_read ?? 0) === 0 &&
    (cost.cache_write ?? 0) === 0 &&
    (cost.request ?? 0) === 0 &&
    (cost.min_request ?? 0) === 0
  );
}

export function dollars(value: number): string {
  return `$${value.toFixed(4).replace(/(\.\d{2}\d*?)0+$/, "$1")}`;
}

export function requestDollars(value: number): string {
  if (value >= 0.01 || value === 0) return dollars(value);
  const places = Math.min(10, 1 - Math.floor(Math.log10(value)));
  return `$${value.toFixed(places).replace(/0+$/, "")}`;
}

function isRequestPriced(cost: ModelCost): boolean {
  return cost.request !== undefined && cost.input === 0 && cost.output === 0;
}

export function priceText(cost: ModelCost | null | undefined): string {
  if (!cost) return "price —";
  if (isFree(cost)) return "Free";
  if (isRequestPriced(cost)) return `${requestDollars(cost.request ?? 0)} / req`;
  const tokens = `${dollars(cost.input)} in · ${dollars(cost.output)} out /1M`;
  const withTier = cost.default_tier ? `${tokens} (${cost.default_tier})` : tokens;
  return cost.min_request
    ? `${withTier} · min ${requestDollars(cost.min_request)} / req`
    : withTier;
}

export function tierText(cost: ModelCost | null | undefined): string | null {
  const tiers = cost?.tiers ? Object.entries(cost.tiers) : [];
  if (tiers.length < 2) return null;
  return tiers
    .map(
      ([name, rates]) =>
        `${name}${name === cost?.default_tier ? " (default)" : ""}: ${dollars(rates.input)} in · ${dollars(rates.output)} out /1M`,
    )
    .join("\n");
}

export function cacheText(cost: ModelCost | null | undefined): string | null {
  if (!cost || isFree(cost)) return null;
  const parts = [
    cost.cache_read === undefined ? null : `cache read ${dollars(cost.cache_read)}`,
    cost.cache_write === undefined ? null : `cache write ${dollars(cost.cache_write)}`,
  ].filter((part): part is string => part !== null);
  return parts.length > 0 ? `${parts.join(" · ")} /1M` : null;
}

export type NumberRange = { min: number | null; max: number | null };
export type PriceRange = NumberRange;

export function rangeText(range: NumberRange | null | undefined): string | null {
  if (!range || range.min === null || range.max === null) return null;
  return range.min === range.max
    ? dollars(range.min)
    : `${dollars(range.min)}–${dollars(range.max)}`;
}
