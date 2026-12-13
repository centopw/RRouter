import { useRequestCapture } from "../lib/queries";

export type CapturePart = "request" | "response";

export function useCaptureText(requestId: string | null, part: CapturePart): string {
  const query = useRequestCapture(requestId);
  const payload = query.data;
  if (!payload?.captured) return "";
  const text = part === "request" ? payload.request_body : payload.response_body;
  return text ?? "";
}
