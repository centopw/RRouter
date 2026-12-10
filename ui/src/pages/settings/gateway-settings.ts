import { useQuery } from "@tanstack/react-query";
import { api } from "../../lib/api";

export type CompressionLevel = "lite" | "full" | "ultra";

export type CompressionSettings = {
  rtk?: boolean;
  caveman?: boolean;
  caveman_level?: CompressionLevel;
};

export type Brand = {
  brand_name?: string;
  brand_color?: string;
  logo_url?: string;
  footer_text?: string;
  compression?: CompressionSettings;
};

export const GATEWAY_SETTINGS_KEY = ["gateway-settings"] as const;

export function useGatewaySettings() {
  return useQuery({
    queryKey: GATEWAY_SETTINGS_KEY,
    queryFn: () => api.get<Brand>("/api/settings"),
    staleTime: 60_000,
  });
}
