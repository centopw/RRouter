import type { Connection } from "./api";

export function isCustomConnection(connection: Connection): boolean {
  return (
    connection.auth_type === "api_key" &&
    connection.base_url_override !== null &&
    (connection.provider === "openai" || connection.provider === "anthropic")
  );
}

export function derivedIdentifiers(
  connection: Connection,
  display: string,
): Array<{ text: string; mono?: boolean }> {
  const parts: Array<{ text: string; mono?: boolean }> = [];
  if (connection.email) parts.push({ text: connection.email });
  if (connection.project_id) {
    parts.push({ text: `project ${connection.project_id}`, mono: true });
  }
  if (connection.auth_type === "oauth") parts.push({ text: `${display} (OAuth)` });
  return parts;
}

export function connectionLabel(connection: Connection, display: string): string {
  if (isCustomConnection(connection)) {
    return connection.name ?? `${display} (custom URL)`;
  }
  return connection.name ?? derivedIdentifiers(connection, display)[0]?.text ?? display;
}

export function providerLabel(provider: string): string {
  return provider === "claude"
    ? "Claude"
    : provider === "codex"
      ? "Codex"
      : provider === "github"
        ? "GitHub Copilot"
        : provider === "opencode-go"
          ? "OpenCode Go"
          : provider === "opencode"
            ? "OpenCode"
            : provider;
}
