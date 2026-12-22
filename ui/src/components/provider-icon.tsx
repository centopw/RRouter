import { useState } from "react";
import { cx } from "../lib/cx";
import { PROVIDER_BRANDS } from "./provider-brands";

export const ENDPOINT_GLYPH_PATH =
  "M4 4h16v4H4V4Zm0 5.5h16v5H4v-5ZM4 15h16v5H4v-5Z";

export function providerBrand(provider: string): { color: string; cssColor?: string } {
  return PROVIDER_BRANDS[provider] ?? { color: "#5A667C", cssColor: "var(--color-muted)" };
}

export function providerIconUrl(provider: string): string {
  return `/api/models/providers/${encodeURIComponent(provider)}/icon`;
}

export type ProviderIconProps = {
  provider: string;
  size?: number;
  className?: string;
  mono?: boolean;
};

export function ProviderIcon({ provider, size = 18, className, mono = false }: ProviderIconProps) {
  const brand = PROVIDER_BRANDS[provider];
  const [failedProvider, setFailedProvider] = useState<string | null>(null);

  if (!brand && provider && failedProvider !== provider) {
    return (
      <img
        src={providerIconUrl(provider)}
        alt=""
        width={size}
        height={size}
        loading="lazy"
        className={className}
        style={{ width: size, height: size, objectFit: "contain", flexShrink: 0 }}
        onError={() => setFailedProvider(provider)}
      />
    );
  }

  return (
    <svg
      aria-hidden
      className={className}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill={mono ? "currentColor" : brand ? (brand.cssColor ?? brand.color) : "var(--color-muted)"}
      fillRule={brand ? "evenodd" : undefined}
      style={{ flexShrink: 0, display: "block" }}
    >
      <path d={brand?.path ?? ENDPOINT_GLYPH_PATH} />
    </svg>
  );
}

export function ProviderLogo({ provider, size = 38, className }: { provider: string; size?: number; className?: string }) {
  const brand = PROVIDER_BRANDS[provider];
  return (
    <span
      className={cx("grid shrink-0 place-items-center overflow-hidden rounded-xl text-tile-ink", !brand && "bg-surface-2", className)}
      style={{ width: size, height: size, backgroundColor: brand ? `var(--tile-${brand.tile})` : undefined }}
    >
      <ProviderIcon provider={provider} size={Math.round(size * (brand ? 0.53 : 0.63))} mono={Boolean(brand)} className="rounded-md" />
    </span>
  );
}
