import type { Model, UsageEvent } from "../../lib/api";

type RequestModel = Pick<Model, "enabled" | "available" | "source" | "provider" | "deprecated">;

/** Keep every callable model; offer live discovery results ahead of catalog examples. */
export function requestModels<T extends RequestModel>(models: T[], provider?: string): T[] {
  return models
    .filter((row) => row.enabled && row.available && (!provider || row.provider === provider))
    .sort(
      (a, b) =>
        Number(a.deprecated) - Number(b.deprecated) ||
        Number(b.source === "upstream") - Number(a.source === "upstream"),
    );
}

type RequestEvent = Pick<UsageEvent, "key_id" | "status" | "endpoint">;

export function successfulClientRequest<T extends RequestEvent>(
  events: T[],
  keyId: string,
): T | undefined {
  return events.find(
    (event) =>
      event.key_id === keyId &&
      event.status >= 200 &&
      event.status < 300 &&
      ["/v1/chat/completions", "/v1/messages", "/v1/responses"].includes(event.endpoint ?? ""),
  );
}
