import { useRequestCapture } from "../lib/queries";

export type CapturePart = "request" | "response";

export const CAPTURE_MISSING_BODY =
  "No bodies are stored for this request. Capture was off when it ran, or its captures were deleted after the retention limit.";

export function useCapture(requestId: string | null) {
  return useRequestCapture(requestId);
}

export function useCaptureText(requestId: string | null, part: CapturePart): string {
  const query = useCapture(requestId);
  const payload = query.data;
  if (!payload?.captured) return "";
  const text = part === "request" ? payload.request_body : payload.response_body;
  return text ?? "";
}
