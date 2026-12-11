import { useState } from "react";
import {
  siAlibabacloud,
  siAnthropic,
  siGithub,
  siGoogle,
  siGooglegemini,
  siMistralai,
  siOllama,
  siOpenai,
  siOpenrouter,
  siX,
} from "simple-icons";

type Brand = {
  path?: string;
  color: string;
  cssColor?: string;
  domain?: string;
};

const CODEX_PATH =
  "M2.5 7A1.414 1.414 0 0 1 4.5 5L10.5 11A1.414 1.414 0 0 1 10.5 13L4.5 19A1.414 1.414 0 0 1 2.5 17L7.5 12Z" +
  "M13.91 16.59H20.5A1.414 1.414 0 0 1 20.5 19.41H13.91A1.414 1.414 0 0 1 13.91 16.59Z";

export const PROVIDER_BRANDS: Record<string, Brand> = {
  anthropic: { path: siAnthropic.path, color: "#D97757", cssColor: "var(--provider-anthropic)", domain: "anthropic.com" },
  claude: { path: siAnthropic.path, color: "#D97757", cssColor: "var(--provider-claude)", domain: "claude.ai" },
  openai: { path: siOpenai.path, color: "#10A37F", cssColor: "var(--provider-openai)", domain: "openai.com" },
  codex: { path: CODEX_PATH, color: "#0E7490", cssColor: "var(--sem-series-5)", domain: "openai.com" },
  opencode: { color: "#171C26", cssColor: "var(--provider-opencode)", domain: "opencode.ai" },
  "opencode-go": { color: "#E87040", cssColor: "var(--provider-opencode-go)", domain: "opencode.ai" },
  github: { path: siGithub.path, color: "#181717", cssColor: "var(--provider-github)", domain: "github.com" },
  gemini: { path: siGooglegemini.path, color: "#4285F4", cssColor: "var(--provider-gemini)", domain: "gemini.google.com" },
  "gemini-cli": { path: siGooglegemini.path, color: "#4285F4", cssColor: "var(--provider-gemini)", domain: "gemini.google.com" },
  "google-gemini": { path: siGooglegemini.path, color: "#4285F4", cssColor: "var(--provider-gemini)", domain: "gemini.google.com" },
  "qwen-code": { path: siAlibabacloud.path, color: "#FF6A00", domain: "qwen.ai" },
  qwen: { path: siAlibabacloud.path, color: "#FF6A00", domain: "qwen.ai" },
  "google-antigravity": { path: siGoogle.path, color: "#4285F4", cssColor: "var(--provider-google-antigravity)", domain: "antigravity.google" },
  antigravity: { path: siGoogle.path, color: "#4285F4", cssColor: "var(--provider-antigravity)", domain: "antigravity.google" },
  openrouter: { path: siOpenrouter.path, color: "#6366F1", cssColor: "var(--provider-openrouter)", domain: "openrouter.ai" },
  xai: { path: siX.path, color: "#171C26", cssColor: "var(--provider-xai)", domain: "x.ai" },
  mistral: { path: siMistralai.path, color: "#FA520F", cssColor: "var(--provider-mistral)", domain: "mistral.ai" },
  ollama: { path: siOllama.path, color: "#171C26", cssColor: "var(--provider-ollama)", domain: "ollama.com" },
  deepseek: { color: "#4D6BFE", cssColor: "var(--provider-deepseek)", domain: "deepseek.com" },
  groq: { color: "#F55036", cssColor: "var(--provider-groq)", domain: "groq.com" },
  together: { color: "#0F6FFF", cssColor: "var(--provider-together)", domain: "together.ai" },
  cerebras: { color: "#F26B3A", cssColor: "var(--provider-cerebras)", domain: "cerebras.ai" },
};

export const ENDPOINT_GLYPH_PATH =
  "M4 4h16v4H4V4Zm0 5.5h16v5H4v-5ZM4 15h16v5H4v-5Z";

export function providerBrand(provider: string): Brand {
  return PROVIDER_BRANDS[provider] ?? { color: "#5A667C", cssColor: "var(--color-muted)" };
}

const LOCAL_TLDS = [
  ".localhost",
  ".local",
  ".localdomain",
  ".internal",
  ".home.arpa",
  ".lan",
  ".intranet",
];

function isPrivateOrLocalHost(host: string): boolean {
  if (!host || host === "localhost") return true;
  if (LOCAL_TLDS.some((suffix) => host.endsWith(suffix))) return true;
  if (host.startsWith("[") || host.includes(":")) return true;

  const ipv4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(host);
  if (ipv4) {
    const a = Number(ipv4[1]);
    const b = Number(ipv4[2]);
    const c = Number(ipv4[3]);
    const d = Number(ipv4[4]);
    if (a > 255 || b > 255 || c > 255 || d > 255) return true;
    if (a === 0) return true;
    if (a === 10) return true;
    if (a === 100 && b >= 64 && b <= 127) return true;
    if (a === 127) return true;
    if (a === 169 && b === 254) return true;
    if (a === 172 && b >= 16 && b <= 31) return true;
    if (a === 192 && b === 0 && (c === 0 || c === 2)) return true;
    if (a === 192 && b === 168) return true;
    if (a === 198 && (b === 18 || b === 19)) return true;
    if (a === 198 && b === 51 && c === 100) return true;
    if (a === 203 && b === 0 && c === 113) return true;
    if (a >= 224) return true;
    return false;
  }

  const labels = host.split(".");
  if (labels.length < 2 || labels.some((label) => label.length === 0)) {
    return true;
  }

  return false;
}

export function faviconHostFromBaseUrl(baseUrl?: string | null): string | null {
  if (!baseUrl) return null;
  const trimmed = baseUrl.trim();
  if (!trimmed || /\s/.test(trimmed)) return null;

  let candidate = trimmed;
  if (!/^[a-z][a-z0-9+.-]*:\/\//i.test(candidate)) {
    if (
      /^[a-z][a-z0-9+.-]*:/i.test(candidate) &&
      !/^[a-z0-9.-]+:\d+(?:[/?#]|$)/i.test(candidate)
    ) {
      return null;
    }
    candidate = `https://${candidate}`;
  }

  let parsed: URL;
  try {
    parsed = new URL(candidate);
  } catch {
    return null;
  }

  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return null;
  }

  const host = parsed.hostname.toLowerCase().replace(/\.+$/, "");
  if (!host || isPrivateOrLocalHost(host)) {
    return null;
  }

  return host;
}

export type ProviderIconProps = {
  provider: string;
  size?: number;
  className?: string;
  baseUrl?: string | null;
  custom?: boolean;
};

export function ProviderIcon({
  provider,
  size = 18,
  className,
  baseUrl,
  custom = false,
}: ProviderIconProps) {
  const brand = PROVIDER_BRANDS[provider];
  const [failedSrc, setFailedSrc] = useState<string | null>(null);

  const endpointMark = (
    <svg
      aria-hidden
      className={className}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill={custom ? "var(--color-muted)" : (brand?.cssColor ?? "var(--color-muted)")}
      style={{ flexShrink: 0, display: "block" }}
    >
      <path d={ENDPOINT_GLYPH_PATH} />
    </svg>
  );
  if (custom) return endpointMark;

  if (brand?.path) {
    return (
      <svg
        aria-hidden
        className={className}
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill={brand.cssColor ?? brand.color}
        style={{ flexShrink: 0, display: "block" }}
      >
        <path d={brand.path} />
      </svg>
    );
  }
  const domain = brand?.domain ?? faviconHostFromBaseUrl(baseUrl);
  const faviconSrc = domain
    ? `https://www.google.com/s2/favicons?domain=${encodeURIComponent(domain)}&sz=64`
    : null;
  if (faviconSrc && failedSrc !== faviconSrc) {
    return (
      <img
        src={faviconSrc}
        alt=""
        width={size}
        height={size}
        loading="lazy"
        referrerPolicy="no-referrer"
        className={className}
        style={{ width: size, height: size, objectFit: "contain", flexShrink: 0 }}
        onError={() => setFailedSrc(faviconSrc)}
      />
    );
  }
  return endpointMark;
}
