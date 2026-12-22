import { useQuery } from "@tanstack/react-query";
import { api } from "../../lib/api";

export const UNSET_ACCENT = "#c2410c";

export type CompressionLevel = "lite" | "full" | "ultra";

export type ContextModeLevel = "gentle" | "balanced" | "aggressive";

export type CompressionSettings = {
  rtk?: boolean;
  caveman?: boolean;
  caveman_level?: CompressionLevel;
  context_mode?: boolean;
  context_mode_level?: ContextModeLevel;
};

export type DoctorSettings = {
  enabled?: boolean;
  interval_hours?: number;
};

export type Brand = {
  brand_name?: string;
  brand_color?: string;
  logo_url?: string;
  footer_text?: string;
  compression?: CompressionSettings;
  context_analytics?: boolean;
  doctor?: DoctorSettings;
  capability_defaults?: Record<string, string | null | undefined>;
};

export const GATEWAY_SETTINGS_KEY = ["gateway-settings"] as const;

export function useGatewaySettings() {
  return useQuery({
    queryKey: GATEWAY_SETTINGS_KEY,
    queryFn: () => api.get<Brand>("/api/settings"),
    staleTime: 60_000,
  });
}
