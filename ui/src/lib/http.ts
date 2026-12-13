export class ApiError extends Error {
  readonly status: number;
  readonly body: unknown;
  constructor(status: number, message: string, body: unknown) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.body = body;
  }
}

type Json = Record<string, unknown>;

const ADMIN_TOKEN_KEY = "rrouter:admin-token";

export const ADMIN_REQUIRED_EVENT = "rrouter:admin-token-required";
export const SIGN_IN_REQUIRED_EVENT = "rrouter:sign-in-required";

export function adminToken(): string | null {
  try {
    return window.sessionStorage.getItem(ADMIN_TOKEN_KEY);
  } catch {
    return null;
  }
}

export function setAdminToken(token: string | null): void {
  try {
    if (token) window.sessionStorage.setItem(ADMIN_TOKEN_KEY, token);
    else window.sessionStorage.removeItem(ADMIN_TOKEN_KEY);
  } catch {
  }
}

function isAdminPath(path: string): boolean {
  return path.startsWith("/api/") || path.startsWith("/metrics");
}

function csrfHeader(method: string | undefined): Record<string, string> {
  const verb = (method ?? "GET").toUpperCase();
  return verb === "GET" || verb === "HEAD" ? {} : { "x-rrouter-csrf": "1" };
}

function needsSession(path: string): boolean {
  return isAdminPath(path) && (
    !path.startsWith("/api/auth/") || /^\/api\/auth\/me(?:[/?]|$)/.test(path)
  );
}

let rotation: Promise<boolean> | null = null;
let sessionVersion = 0;
function rotateSession(): Promise<boolean> {
  if (!rotation) {
    rotation = fetch("/api/auth/refresh", { method: "POST", headers: { "x-rrouter-csrf": "1" } })
      .then(async (res) => {
        if (res.status === 401) return false;
        if (!res.ok) throw await responseError(res);
        sessionVersion += 1;
        return true;
      })
      .finally(() => { rotation = null; });
  }
  return rotation;
}

async function fetchResponse(path: string, init?: RequestInit): Promise<Response> {
  const token = isAdminPath(path) ? adminToken() : null;
  const headers = new Headers(init?.headers);
  if (init?.body && !headers.has("content-type")) headers.set("content-type", "application/json");
  for (const [key, value] of Object.entries(csrfHeader(init?.method))) headers.set(key, value);
  if (token) headers.set("x-admin-token", token);
  const send = () => fetch(path, { ...init, headers });
  const sentAt = sessionVersion;
  let res = await send();
  if (res.status === 401 && needsSession(path)) {
    if (!token && (sentAt !== sessionVersion || await rotateSession())) res = await send();
    if (res.status === 401) {
      if (token) setAdminToken(null);
      window.dispatchEvent(new Event(token ? ADMIN_REQUIRED_EVENT : SIGN_IN_REQUIRED_EVENT));
    }
  }
  if (!res.ok) throw await responseError(res);
  return res;
}

export async function verifyAdminToken(token: string): Promise<void> {
  const res = await fetch("/api/system", {
    method: "GET",
    headers: { "x-admin-token": token },
  });
  if (!res.ok) throw await responseError(res);
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetchResponse(path, init);
  const text = await res.text();
  if (!text) return null as T;
  try {
    return JSON.parse(text) as T;
  } catch {
    throw new ApiError(res.status, "The gateway returned an unreadable response. Try again.", null);
  }
}

export async function responseError(res: Response): Promise<ApiError> {
  const text = await res.text();
  const body: unknown = text ? safeJson(text) : null;
  const message = isObject(body) && isObject(body.error) && typeof body.error.message === "string"
    ? body.error.message
    : `${res.status} ${res.statusText}`.trim();
  return new ApiError(res.status, message, body);
}

export async function download(path: string): Promise<{ blob: Blob; filename: string | null }> {
  const res = await fetchResponse(path);
  return { blob: await res.blob(), filename: attachmentName(res.headers.get("content-disposition")) };
}

export function saveBlob(blob: Blob, filename: string): void {
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  document.body.appendChild(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function attachmentName(header: string | null): string | null {
  if (!header) return null;
  const encoded = /filename\*\s*=\s*UTF-8''([^;]+)/i.exec(header)?.[1]?.trim();
  if (encoded) {
    try {
      return decodeURIComponent(encoded);
    } catch {
      return null;
    }
  }
  return /filename\s*=\s*"?([^";]+)"?/i.exec(header)?.[1]?.trim() ?? null;
}

function safeJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

export function isObject(v: unknown): v is Json {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

export const api = {
  get: <T>(path: string) => request<T>(path),
  post: <T>(path: string, body?: unknown) =>
    request<T>(path, { method: "POST", body: body === undefined ? undefined : JSON.stringify(body) }),
  put: <T>(path: string, body?: unknown) =>
    request<T>(path, { method: "PUT", body: body === undefined ? undefined : JSON.stringify(body) }),
  patch: <T>(path: string, body?: unknown) =>
    request<T>(path, { method: "PATCH", body: body === undefined ? undefined : JSON.stringify(body) }),
  del: <T>(path: string) => request<T>(path, { method: "DELETE" }),
};
