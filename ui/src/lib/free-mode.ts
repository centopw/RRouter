import { ApiError, api } from "./api";
import {
  parseDiscoverResult,
  parseFreeModeState,
  parseModelToggleResult,
  parseProbeAllResult,
  parseProbeSingleResult,
  type FreeAccount,
  type FreeCatalogStatus,
  type FreeDiscoverError,
  type FreeDiscoverProvider,
  type FreeDiscoverResult,
  type FreeImportResult,
  type FreeModePatch,
  type FreeModeState,
  type FreeModeSummary,
  type FreeModel,
  type FreeModelAuthMode,
  type FreeModelProbe,
  type FreeModelToggleResult,
  type FreeProbeAllResult,
  type FreeProbeSingleResult,
} from "../pages/free-mode/model";

export type {
  FreeAccount,
  FreeCatalogStatus,
  FreeDiscoverError,
  FreeDiscoverProvider,
  FreeDiscoverResult,
  FreeImportResult,
  FreeModePatch,
  FreeModeState,
  FreeModeSummary,
  FreeModel,
  FreeModelAuthMode,
  FreeModelProbe,
  FreeModelToggleResult,
  FreeProbeAllResult,
  FreeProbeSingleResult,
};

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function countOf(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}


export async function getFreeMode(): Promise<FreeModeState> {
  const body = await api.get<unknown>("/api/free-mode");
  return parseFreeModeState(body);
}

export async function refreshFreeMode(): Promise<FreeModeState> {
  const body = await api.get<unknown>("/api/free-mode?refresh=true");
  return parseFreeModeState(body);
}

export async function patchFreeMode(patch: FreeModePatch): Promise<FreeModeState> {
  const body = await api.patch<unknown>("/api/free-mode", patch);
  return parseFreeModeState(body);
}

export async function patchFreeModeModel(input: {
  provider: string;
  model: string;
  enabled: boolean;
}): Promise<FreeModelToggleResult> {
  const body = await api.patch<unknown>("/api/free-mode/models", input);
  return parseModelToggleResult(body);
}

export async function probeFreeModel(input: {
  provider: string;
  model: string;
}): Promise<FreeProbeSingleResult> {
  const body = await api.post<unknown>("/api/free-mode/probe", input);
  return parseProbeSingleResult(body);
}

export async function probeAllFreeModels(opts?: {
  refreshCatalogs?: boolean;
}): Promise<FreeProbeAllResult> {
  const body = await api.post<unknown>("/api/free-mode/probe", {
    all: true,
    ...(opts?.refreshCatalogs ? { refresh_catalogs: true } : {}),
  });
  return parseProbeAllResult(body);
}

export async function importFreeMode(document: unknown): Promise<FreeImportResult> {
  const body = await api.post<Partial<FreeImportResult> & { accounts?: Record<string, unknown> }>(
    "/api/free-mode/import",
    document,
  );
  const accounts: Record<string, unknown> = isObject(body.accounts) ? body.accounts : {};
  return {
    ok: body.ok === true,
    providers: countOf(body.providers),
    accounts: { created: countOf(accounts.created), updated: countOf(accounts.updated) },
    disabled: countOf(body.disabled),
  };
}

export function discoverFreeMode(providers: string[]): Promise<FreeDiscoverResult> {
  return api
    .post<unknown>("/api/free-mode/discover", providers.length === 0 ? {} : { providers })
    .then(parseDiscoverResult);
}

export function teardownFreeMode(disableAccounts: boolean): Promise<unknown> {
  return api.del<unknown>(`/api/free-mode${disableAccounts ? "?disable=true" : ""}`);
}

export function freeModeProblems(error: unknown): string[] {
  if (!(error instanceof ApiError)) {
    return [error instanceof Error ? error.message : String(error)];
  }
  const body = error.body;
  const failure = isObject(body) && isObject(body.error) ? body.error : null;
  const details = failure && Array.isArray(failure.details) ? failure.details : [];
  const named = details.filter((detail): detail is string => typeof detail === "string");
  return named.length > 0 ? named : [error.message];
}

export function providersOf(accounts: FreeAccount[]): string[] {
  const seen: string[] = [];
  for (const account of accounts) {
    const provider = account.provider.trim();
    if (provider !== "" && !seen.includes(provider)) seen.push(provider);
  }
  return seen;
}
