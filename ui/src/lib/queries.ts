import {
  keepPreviousData,
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import {
  adminToken,
  api,
  clearAccountQuota,
  getAccountSubscriptions,
  getAccountUsageHistory,
  getAccountQuotas,
  getQuotaPings,
  getSystemResources,
  ensurePlaygroundKey,
  getUpdateStatus,
  isEndpointMissing,
  list,
  listPage,
  updateAccountQuota,
  updateQuotaPing,
  type Alias,
  type Combo,
  type CompressionStats,
  type Connection,
  type ContextWaste,
  type DoctorDismissResult,
  type DoctorPreview,
  type DoctorRunResponse,
  type DoctorState,
  type Health,
  type KeyModelMap,
  type KeyResult,
  type Model,
  type ModelProvider,
  type OAuthProvider,
  type OAuthStatus,
  type SystemInfo,
  type Webhook,
  type LayoutDocument,
  type ModelPreset,
  type PresetIndex,
  type WebhookList,
  type WebhookStatus,
  type EvalRun,
  type EvalRunDetail,
  type EvalSuite,
  type EvalSuiteDetail,
  type ProbeField,
  type ProbeKind,
  type ProbeRun,
  type Team,
  type TeamMember,
  type Template,
  type TemplateVersion,
  type UpdateTeam,
  type UpdateConnection,
  type UpdateAccountQuota,
  type UpdateKey,
  type UpdateQuotaPing,
  type UsageBucket,
  type UsageDetail,
  type UsageEvent,
  type UsageModelBucket,
  type UsageSummaryByConnection,
  type UsageSummaryRow,
} from "./api";
import {
  authState,
  getMe,
  revokeOtherSessions,
  revokeSession,
  updateMe,
  createInvite,
  listInvites,
  listUsers,
  removeUser,
  revokeInvite,
  signOut,
  updateUser,
} from "./auth";
import {
  discoverFreeMode,
  getFreeMode,
  importFreeMode,
  teardownFreeMode,
} from "./free-mode";

export const qk = {
  health: ["health"] as const,
  ready: ["ready"] as const,
  system: ["system"] as const,
  systemResources: ["system", "resources"] as const,
  connections: ["connections"] as const,
  accountQuotas: ["accounts", "quotas"] as const,
  accountSubscriptions: ["accounts", "subscriptions"] as const,
  quotaPings: ["quota-pings"] as const,
  authState: ["auth", "state"] as const,
  me: ["auth", "me"] as const,
  auditPages: (category: string, kind: string) => ["audit", "pages", category, kind] as const,
  users: ["users"] as const,
  invites: ["users", "invites"] as const,
  keys: ["keys"] as const,
  playgroundKey: ["playground", "key"] as const,
  teams: ["teams"] as const,
  evals: ["evals"] as const,
  modelPresets: ["model-presets"] as const,
  modelPreset: (id: string) => ["model-presets", id] as const,
  webhooks: ["webhooks"] as const,
  webhookStatus: ["webhooks", "status"] as const,
  evalSuite: (id: string) => ["evals", "suite", id] as const,
  evalRun: (id: string) => ["evals", "run", id] as const,
  probes: ["probes"] as const,
  probeRun: (id: string) => ["probes", "run", id] as const,
  probesLatest: (models: string[]) =>
    ["probes", "latest", [...models].sort().join(",")] as const,
  teamMembers: (id: string) => ["teams", id, "members"] as const,
  teamKeys: (id: string) => ["teams", id, "keys"] as const,
  keyModels: (id: string) => ["key-models", id] as const,
  models: ["models"] as const,
  modelCount: ["models", "count"] as const,
  modelProviders: ["model-providers"] as const,
  capabilities: ["capabilities"] as const,
  aliases: ["aliases"] as const,
  combos: ["combos"] as const,
  freeMode: ["free-mode"] as const,
  templates: ["templates"] as const,
  templateVersions: (id: string) => ["template-versions", id] as const,
  usage: (limit: number) => ["usage", limit] as const,
  usageDetail: (requestId: string) => ["usage-detail", requestId] as const,
  requestCapture: (requestId: string) => ["request-capture", requestId] as const,
  usagePages: (filters: UsageFilters) => ["usage-pages", filters] as const,
  series: (hours: number, bucket?: string, by?: string) =>
    ["usage-series", hours, bucket ?? "", by ?? ""] as const,
  summary: (hours: number | null) => ["usage-summary", hours ?? "all"] as const,
  summaryByConnection: (hours: number | null) =>
    ["usage-summary-connection", hours ?? "all"] as const,
  compressionStats: (hours: number) => ["compression-stats", hours] as const,
  contextWaste: (hours: number) => ["context-waste", hours] as const,
  doctor: ["doctor"] as const,
  oauthProviders: ["oauth-providers"] as const,
  oauthStatus: (provider: string, id: string) => ["oauth-status", provider, id] as const,
};

export function useHealth() {
  return useQuery({
    queryKey: qk.health,
    queryFn: () => api.get<Health>("/health"),
    refetchInterval: 5_000,
  });
}

export type Ready = { ready: boolean; version: string; error?: string };

export function useReady(enabled = true) {
  return useQuery({
    queryKey: qk.ready,
    queryFn: () => api.get<Ready>("/ready"),
    enabled,
    refetchInterval: 5_000,
    retry: false,
  });
}

export type PollOptions = { refetchInterval?: number | false };

export function useSystem(enabled = true, options?: PollOptions) {
  return useQuery({
    queryKey: qk.system,
    queryFn: () => api.get<SystemInfo>("/api/system"),
    enabled,
    ...options,
  });
}

export function useSystemResources(enabled = true) {
  return useQuery({
    queryKey: qk.systemResources,
    queryFn: getSystemResources,
    enabled,
    refetchInterval: 10_000,
    retry: (count, error) => !isEndpointMissing(error) && count < 1,
  });
}

export function useConnections(enabled = true, teamId?: string, options?: PollOptions) {
  return useQuery({
    queryKey: [...qk.connections, teamId ?? ""] as const,
    queryFn: () =>
      list<Connection>(teamId ? `/api/connections?team_id=${encodeURIComponent(teamId)}` : "/api/connections"),
    enabled,
    ...(options ?? {}),
  });
}

export function useAccountSubscriptions(enabled = true) {
  return useQuery({
    queryKey: qk.accountSubscriptions,
    queryFn: getAccountSubscriptions,
    refetchInterval: 300_000,
    staleTime: 270_000,
    enabled,
  });
}

export function useAccountUsageHistory(
  connectionId: string | null | undefined,
  window: string | null | undefined,
) {
  return useQuery({
    queryKey: ["accounts", "usage-history", connectionId ?? "", window ?? ""] as const,
    queryFn: () => getAccountUsageHistory(connectionId!, window!),
    refetchInterval: 300_000,
    staleTime: 270_000,
    enabled: Boolean(connectionId && window),
  });
}

export function useAccountQuotas(enabled = true) {
  return useQuery({
    queryKey: qk.accountQuotas,
    queryFn: getAccountQuotas,
    refetchInterval: 30_000,
    enabled,
  });
}

export function useUpdateAccountQuota() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: string; patch: UpdateAccountQuota }) =>
      updateAccountQuota(id, patch),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.accountQuotas }),
  });
}

export function useClearAccountQuota() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: clearAccountQuota,
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.accountQuotas }),
  });
}

export function useQuotaPings(enabled = true) {
  return useQuery({
    queryKey: qk.quotaPings,
    queryFn: getQuotaPings,
    enabled,
    refetchInterval: 60_000,
    staleTime: 30_000,
    retry: (count, error) => !isEndpointMissing(error) && count < 1,
  });
}

export function useUpdateQuotaPing() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: string; patch: UpdateQuotaPing }) =>
      updateQuotaPing(id, patch),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.quotaPings }),
  });
}

export function useKeys(enabled = true) {
  return useQuery({
    queryKey: qk.keys,
    queryFn: () => list<KeyResult>("/api/keys"),
    enabled,
  });
}

export function usePlaygroundKey(enabled = true) {
  const client = useQueryClient();
  return useQuery({
    queryKey: qk.playgroundKey,
    queryFn: async () => {
      const result = await ensurePlaygroundKey();
      if (result.created) {
        void client.invalidateQueries({ queryKey: qk.keys });
        void client.invalidateQueries({ queryKey: qk.system });
      }
      return result;
    },
    enabled,
    staleTime: Infinity,
    retry: 1,
    refetchOnWindowFocus: false,
  });
}

export function useUpdateConnection() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: string; patch: UpdateConnection }) =>
      api.patch<Connection>(`/api/connections/${id}`, patch),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: qk.connections });
      void client.invalidateQueries({ queryKey: qk.system });
    },
  });
}

export function useUpdateKey() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: string; patch: UpdateKey }) =>
      api.patch<KeyResult>(`/api/keys/${id}`, patch),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: qk.keys });
      void client.invalidateQueries({ queryKey: qk.system });
    },
  });
}

export function useKeyModels(id: string) {
  return useQuery({
    queryKey: qk.keyModels(id),
    queryFn: () => list<KeyModelMap>(`/api/keys/${id}/models`),
  });
}

export function useUpdateKeyModels(id: string) {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (models: KeyModelMap[]) =>
      api.put<{ data?: KeyModelMap[] }>(`/api/keys/${id}/models`, { models }),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: qk.keys });
      void client.invalidateQueries({ queryKey: qk.keyModels(id) });
    },
  });
}

export function usePresetIndex(enabled = true) {
  return useQuery({
    queryKey: qk.modelPresets,
    queryFn: () => api.get<PresetIndex>("/api/model-presets"),
    enabled,
    retry: false,
  });
}

export function usePresetLayout(id: string | null, enabled = true) {
  return useQuery({
    queryKey: qk.modelPreset(id ?? "none"),
    queryFn: () => api.get<ModelPreset>(`/api/model-presets/${encodeURIComponent(id ?? "")}`),
    enabled: enabled && Boolean(id),
    retry: false,
    staleTime: 5_000,
  });
}

export function useActivatePreset() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (id: string) =>
      api.post<{ active_id: string; persisted: boolean }>(
        `/api/model-presets/${encodeURIComponent(id)}/activate`,
      ),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.modelPresets }),
  });
}

export function useCreatePreset() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (input: { name: string; description?: string; layout?: LayoutDocument }) =>
      api.post<ModelPreset>("/api/model-presets", input),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.modelPresets }),
  });
}

export function useDuplicatePreset() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ id, name }: { id: string; name: string }) =>
      api.post<ModelPreset>(`/api/model-presets/${encodeURIComponent(id)}/duplicate`, { name }),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.modelPresets }),
  });
}

export function usePatchPreset() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({
      id,
      patch,
    }: {
      id: string;
      patch: { name?: string; description?: string | null };
    }) => api.patch<ModelPreset>(`/api/model-presets/${encodeURIComponent(id)}`, patch),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.modelPresets }),
  });
}

export function useMakeDefaultPreset() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (id: string) =>
      api.post<ModelPreset>(`/api/model-presets/${encodeURIComponent(id)}/default`),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: qk.modelPresets });
      void client.invalidateQueries({ queryKey: qk.modelPreset("none") });
    },
  });
}

export function useDeletePreset() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (id: string) =>
      api.del<{ deleted: boolean }>(`/api/model-presets/${encodeURIComponent(id)}`),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.modelPresets }),
  });
}

export function useModels(enabled = true) {
  return useQuery({
    queryKey: qk.models,
    queryFn: () => list<Model>("/api/models"),
    staleTime: 30_000,
    enabled,
  });
}

export function useModelsCount(enabled = true) {
  return useQuery({
    queryKey: qk.modelCount,
    queryFn: () => api.get<{ count: number }>("/api/models/count"),
    staleTime: 30_000,
    enabled,
  });
}

export function useModelProviders() {
  return useQuery({
    queryKey: qk.modelProviders,
    queryFn: () => list<ModelProvider>("/api/models/providers"),
    staleTime: 30_000,
  });
}

export function useAliases(enabled = true) {
  return useQuery({
    queryKey: qk.aliases,
    queryFn: () => list<Alias>("/api/aliases"),
    enabled,
  });
}

export function useCombos(enabled = true) {
  return useQuery({
    queryKey: qk.combos,
    queryFn: () => list<Combo>("/api/combos"),
    enabled,
  });
}

export function useFreeMode(enabled = true) {
  return useQuery({ queryKey: qk.freeMode, queryFn: getFreeMode, enabled });
}

function invalidateFreeMode(client: ReturnType<typeof useQueryClient>) {
  void client.invalidateQueries({ queryKey: qk.freeMode });
  void client.invalidateQueries({ queryKey: qk.connections });
  void client.invalidateQueries({ queryKey: qk.system });
}

export function useImportFreeMode() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (document: unknown) => importFreeMode(document),
    onSuccess: () => invalidateFreeMode(client),
  });
}

export function useDiscoverFreeMode() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (providers: string[]) => discoverFreeMode(providers),
    onSuccess: () => invalidateFreeMode(client),
  });
}

export function useTeardownFreeMode() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (disableAccounts: boolean) => teardownFreeMode(disableAccounts),
    onSuccess: () => invalidateFreeMode(client),
  });
}

export function useTemplates() {
  return useQuery({ queryKey: qk.templates, queryFn: () => list<Template>("/api/templates") });
}

export function useCreateTemplate() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (input: { name: string; body: string }) =>
      api.post<Template>("/api/templates", input),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.templates }),
  });
}

export function useUpdateTemplate() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ id, name, body }: { id: string; name: string; body: string }) =>
      api.put<Template>(`/api/templates/${encodeURIComponent(id)}`, { name, body }),
    onSuccess: (row) => {
      void client.invalidateQueries({ queryKey: qk.templates });
      void client.invalidateQueries({ queryKey: qk.templateVersions(row.id) });
    },
  });
}

export function useDeleteTemplate() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => api.del<{ deleted: boolean }>(`/api/templates/${encodeURIComponent(id)}`),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.templates }),
  });
}

export function useTemplateVersions(id: string | null) {
  return useQuery({
    queryKey: qk.templateVersions(id ?? ""),
    queryFn: () => list<TemplateVersion>(`/api/templates/${encodeURIComponent(id ?? "")}/versions`),
    enabled: id !== null && id !== "",
  });
}

export function useUsage(limit = 1000, hours?: number, teamId?: string, enabled = true) {
  const query = new URLSearchParams({ limit: String(limit) });
  if (hours !== undefined) query.set("hours", String(hours));
  if (teamId) query.set("team_id", teamId);
  return useQuery({
    queryKey: [...qk.usage(limit), hours ?? "all", teamId ?? ""] as const,
    queryFn: () => list<UsageEvent>(`/api/usage?${query}`),
    refetchInterval: 15_000,
    enabled,
  });
}

export function useLiveUsage(limit = 200, teamId?: string) {
  const query = new URLSearchParams({ limit: String(limit) });
  if (teamId) query.set("team_id", teamId);
  return useQuery({
    queryKey: ["usage-live", limit, teamId ?? ""] as const,
    queryFn: () => list<UsageEvent>(`/api/usage?${query}`),
    refetchInterval: 5_000,
  });
}

export const USAGE_PAGE_SIZE = 100;

export type UsageCursor = { before: number; before_id: number };

export type UsageFilters = {
  hours: number | null;
  provider?: string;
  model?: string;
  keyId?: string;
  teamId?: string;
  status?: "2xx" | "error";
};

export function usageFilterQuery(filters: UsageFilters): URLSearchParams {
  const query = new URLSearchParams();
  if (filters.hours !== null) query.set("hours", String(filters.hours));
  if (filters.provider) query.set("provider", filters.provider);
  if (filters.model) query.set("model", filters.model);
  if (filters.keyId) query.set("key_id", filters.keyId);
  if (filters.teamId) query.set("team_id", filters.teamId);
  if (filters.status) query.set("status", filters.status);
  return query;
}

export function useUsagePage(filters: UsageFilters) {
  return useInfiniteQuery({
    queryKey: qk.usagePages(filters),
    queryFn: ({ pageParam }) => {
      const query = usageFilterQuery(filters);
      query.set("limit", String(USAGE_PAGE_SIZE));
      if (pageParam) {
        query.set("before", String(pageParam.before));
        query.set("before_id", String(pageParam.before_id));
      }
      return listPage<UsageEvent>(`/api/usage?${query}`);
    },
    initialPageParam: null as UsageCursor | null,
    getNextPageParam: (last): UsageCursor | undefined =>
      last.next_before === null || last.next_before_id === null
        ? undefined
        : { before: last.next_before, before_id: last.next_before_id },
  });
}

export function useUsageDetail(requestId: string | null) {
  return useQuery({
    queryKey: qk.usageDetail(requestId ?? ""),
    queryFn: async () => {
      const body = await api.get<{ data?: UsageDetail }>(
        `/api/usage/${encodeURIComponent(requestId ?? "")}`,
      );
      return body.data ?? null;
    },
    enabled: requestId !== null && requestId !== "",
  });
}

export type AnatomySection = {
  bytes: number;
  tokens: number;
  count: number;
};

export type AnatomyTool = {
  name: string;
  bytes: number;
  tokens: number;
};

export type AnatomyGroup = AnatomySection & {
  name: string;
  top?: AnatomyTool[];
};

export type AnatomyCallTool = {
  name: string;
  count: number;
};

export type AnatomyCallGroup = {
  name: string;
  count: number;
  tools?: AnatomyCallTool[];
};

export type RequestAnatomy = {
  dialect: string;
  total: AnatomySection;
  system: AnatomySection;
  tools: AnatomySection & { groups: AnatomyGroup[] };
  messages: AnatomySection & {
    by_role: Record<"user" | "assistant" | "tool", AnatomySection>;
  };
  tool_calls: AnatomySection & { groups?: AnatomyCallGroup[] };
  tool_results: AnatomySection & { groups: AnatomyGroup[] };
  oversized_results?: AnatomySection;
  images: AnatomySection;
  files: AnatomySection;
};

export type RequestCapture = {
  request_id: string;
  captured: boolean;
  enabled: boolean;
  ts?: number;
  request_headers?: Record<string, string> | null;
  request_body?: string;
  response_body?: string | null;
  request_bytes?: number;
  response_bytes?: number;
  request_truncated?: boolean;
  response_truncated?: boolean;
  request_anatomy?: RequestAnatomy | null;
};

export function useRequestCapture(requestId: string | null) {
  return useQuery({
    queryKey: qk.requestCapture(requestId ?? ""),
    queryFn: () =>
      api.get<RequestCapture>(
        `/api/usage/${encodeURIComponent(requestId ?? "")}/capture`,
      ),
    enabled: Boolean(requestId),
    staleTime: 30_000,
  });
}

export function useUsageSeries(hours: number, bucket?: string, teamId?: string) {
  const query = new URLSearchParams({ hours: String(hours) });
  if (bucket) query.set("bucket", bucket);
  if (teamId) query.set("team_id", teamId);
  return useQuery({
    queryKey: [...qk.series(hours, bucket), teamId ?? ""] as const,
    queryFn: () => list<UsageBucket>(`/api/usage/series?${query}`),
    refetchInterval: 30_000,
  });
}

export function useUsageByModel(hours: number, bucket?: string, teamId?: string) {
  const query = new URLSearchParams({ hours: String(hours), by: "model" });
  if (bucket) query.set("bucket", bucket);
  if (teamId) query.set("team_id", teamId);
  return useQuery({
    queryKey: [...qk.series(hours, bucket, "model"), teamId ?? ""] as const,
    queryFn: () => list<UsageModelBucket>(`/api/usage/series?${query}`),
    refetchInterval: 30_000,
  });
}

export function useUsageSummary(hours: number | null = null, teamId?: string) {
  const query = new URLSearchParams();
  if (hours !== null) query.set("hours", String(hours));
  if (teamId) query.set("team_id", teamId);
  const suffix = query.toString();
  return useQuery({
    queryKey: [...qk.summary(hours), teamId ?? ""] as const,
    queryFn: () =>
      list<UsageSummaryRow>(`/api/usage/summary${suffix === "" ? "" : `?${suffix}`}`),
    refetchInterval: 15_000,
    placeholderData: keepPreviousData,
  });
}

export function useCompressionStats(hours: number, teamId?: string) {
  const query = new URLSearchParams({ hours: String(hours) });
  if (teamId) query.set("team_id", teamId);
  return useQuery({
    queryKey: [...qk.compressionStats(hours), teamId ?? ""] as const,
    queryFn: () => api.get<CompressionStats>(`/api/compression/stats?${query}`),
    refetchInterval: 15_000,
  });
}

export function useContextWaste(
  hours: number,
  teamId?: string,
  options?: { keyId?: string; client?: string },
) {
  const query = new URLSearchParams({ hours: String(hours) });
  if (teamId) query.set("team_id", teamId);
  if (options?.keyId) query.set("key_id", options.keyId);
  if (options?.client) query.set("client", options.client);
  return useQuery({
    queryKey: [
      ...qk.contextWaste(hours),
      teamId ?? "",
      options?.keyId ?? "",
      options?.client ?? "",
    ] as const,
    queryFn: () => api.get<ContextWaste>(`/api/usage/context-waste?${query}`),
    refetchInterval: 15_000,
    retry: (count, error) => !isEndpointMissing(error) && count < 1,
  });
}

export function useDoctor() {
  return useQuery({
    queryKey: qk.doctor,
    queryFn: () => api.get<DoctorState>("/api/doctor"),
    refetchInterval: (query) => (query.state.data?.running ? 2_000 : 30_000),
    retry: (count, error) => !isEndpointMissing(error) && count < 1,
  });
}

export function useRunDoctor() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: () => api.post<DoctorRunResponse>("/api/doctor/run"),
    onSuccess: () => {
      client.setQueryData<DoctorState>(qk.doctor, (old) =>
        old ? { ...old, running: true } : old,
      );
      void client.invalidateQueries({ queryKey: qk.doctor });
    },
  });
}

export function useDoctorPreview() {
  return useMutation({
    mutationFn: () => api.get<DoctorPreview>("/api/doctor/preview"),
  });
}

export function useDismissDoctorFinding() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ fingerprint, dismissed }: { fingerprint: string; dismissed: boolean }) =>
      api.put<DoctorDismissResult>(
        `/api/doctor/findings/${encodeURIComponent(fingerprint)}`,
        { dismissed },
      ),
    onSuccess: (result) => {
      client.setQueryData<DoctorState>(qk.doctor, (old) =>
        old
          ? {
              ...old,
              findings: old.findings.map((item) =>
                item.fingerprint === result.fingerprint
                  ? { ...item, dismissed: result.dismissed }
                  : item,
              ),
            }
          : old,
      );
      void client.invalidateQueries({ queryKey: qk.doctor });
      void client.invalidateQueries({ queryKey: ["context-waste"] });
    },
  });
}

export function useUsageSummaryByConnection(
  hours: number | null,
  enabled = true,
  teamId?: string,
) {
  const query = new URLSearchParams({ group_by: "connection" });
  if (hours !== null) query.set("hours", String(hours));
  if (teamId) query.set("team_id", teamId);
  return useQuery({
    queryKey: [...qk.summaryByConnection(hours), teamId ?? ""] as const,
    queryFn: () => list<UsageSummaryByConnection>(`/api/usage/summary?${query}`),
    refetchInterval: 15_000,
    placeholderData: keepPreviousData,
    enabled,
  });
}

export function useOAuthProviders(enabled = true) {
  return useQuery({
    queryKey: qk.oauthProviders,
    queryFn: () => list<OAuthProvider>("/api/oauth/providers"),
    staleTime: 60_000,
    enabled,
  });
}

export function useOAuthStatus(provider: string | null, id: string | null, intervalMs: number) {
  return useQuery({
    queryKey: qk.oauthStatus(provider ?? "", id ?? ""),
    queryFn: () => api.get<OAuthStatus>(`/api/oauth/${provider}/status/${id}`),
    enabled: Boolean(provider && id),
    refetchInterval: intervalMs,
    retry: false,
    staleTime: 0,
  });
}

export function useTeams() {
  return useQuery({ queryKey: qk.teams, queryFn: () => list<Team>("/api/teams") });
}

export function useCreateTeam() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (input: UpdateTeam & { name: string }) => api.post<Team>("/api/teams", input),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.teams }),
  });
}

export function useUpdateTeam() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: string; patch: UpdateTeam }) =>
      api.patch<Team>(`/api/teams/${encodeURIComponent(id)}`, patch),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.teams }),
  });
}

export function useDeleteTeam() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (id: string) =>
      api.del<{ deleted: boolean }>(`/api/teams/${encodeURIComponent(id)}`),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: qk.teams });
      void client.invalidateQueries({ queryKey: qk.keys });
    },
  });
}

export function useTeamMembers(id: string | null) {
  return useQuery({
    queryKey: qk.teamMembers(id ?? ""),
    queryFn: () => list<TeamMember>(`/api/teams/${encodeURIComponent(id ?? "")}/members`),
    enabled: id !== null,
  });
}

export function useTeamKeys(id: string | null, enabled = true) {
  return useQuery({
    queryKey: qk.teamKeys(id ?? ""),
    queryFn: () => list<KeyResult>(`/api/teams/${encodeURIComponent(id ?? "")}/keys`),
    enabled: enabled && id !== null,
  });
}

export function useAddTeamMember() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ id, email, role }: { id: string; email: string; role: string }) =>
      api.post<TeamMember>(`/api/teams/${encodeURIComponent(id)}/members`, { email, role }),
    onSuccess: (_member, { id }) => {
      void client.invalidateQueries({ queryKey: qk.teams });
      void client.invalidateQueries({ queryKey: qk.teamMembers(id) });
    },
  });
}

export function useRemoveTeamMember() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ id, userId }: { id: string; userId: string }) =>
      api.del<{ removed: boolean }>(
        `/api/teams/${encodeURIComponent(id)}/members/${encodeURIComponent(userId)}`,
      ),
    onSuccess: (_result, { id }) => {
      void client.invalidateQueries({ queryKey: qk.teams });
      void client.invalidateQueries({ queryKey: qk.teamMembers(id) });
    },
  });
}

export function useEvalSuites() {
  return useQuery({ queryKey: qk.evals, queryFn: () => list<EvalSuite>("/api/evals/suites") });
}

export function useEvalSuite(id: string | null) {
  return useQuery({
    queryKey: qk.evalSuite(id ?? ""),
    queryFn: () => api.get<EvalSuiteDetail>(`/api/evals/suites/${encodeURIComponent(id ?? "")}`),
    enabled: id !== null,
  });
}

export function useEvalRun(id: string | null) {
  return useQuery({
    queryKey: qk.evalRun(id ?? ""),
    queryFn: () => api.get<EvalRunDetail>(`/api/evals/runs/${encodeURIComponent(id ?? "")}`),
    enabled: id !== null,
    refetchInterval: (query) => {
      const status = query.state.data?.data.status;
      return status === "pending" || status === "running" ? 1_000 : false;
    },
  });
}

function invalidateEvals(client: ReturnType<typeof useQueryClient>, suiteId?: string) {
  void client.invalidateQueries({ queryKey: qk.evals });
  if (suiteId) void client.invalidateQueries({ queryKey: qk.evalSuite(suiteId) });
}

export function useCreateEvalSuite() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (input: { name: string; description?: string; system_prompt?: string }) =>
      api.post<EvalSuite>("/api/evals/suites", input),
    onSuccess: () => invalidateEvals(client),
  });
}

export function useUpdateEvalSuite() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({
      id,
      patch,
    }: {
      id: string;
      patch: { name?: string; description?: string | null; system_prompt?: string | null };
    }) => api.patch<EvalSuite>(`/api/evals/suites/${encodeURIComponent(id)}`, patch),
    onSuccess: (_body, { id }) => invalidateEvals(client, id),
  });
}

export function useDeleteEvalSuite() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (id: string) =>
      api.del<{ deleted: boolean }>(`/api/evals/suites/${encodeURIComponent(id)}`),
    onSuccess: () => invalidateEvals(client),
  });
}

export function useCreateEvalCase() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ suiteId, input, expected, name }: { suiteId: string; input: string; expected?: string; name?: string }) =>
      api.post<{ data: unknown }>(`/api/evals/suites/${encodeURIComponent(suiteId)}/cases`, {
        input,
        expected,
        name,
      }),
    onSuccess: (_body, { suiteId }) => invalidateEvals(client, suiteId),
  });
}

export function useDeleteEvalCase() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ suiteId, caseId }: { suiteId: string; caseId: string }) =>
      api.del<{ deleted: boolean }>(
        `/api/evals/suites/${encodeURIComponent(suiteId)}/cases/${encodeURIComponent(caseId)}`,
      ),
    onSuccess: (_body, { suiteId }) => invalidateEvals(client, suiteId),
  });
}

export function useStartEvalRun() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({
      suiteId,
      model,
      judgeModel,
      apiKey,
    }: {
      suiteId: string;
      model: string;
      judgeModel?: string;
      apiKey?: string;
    }) =>
      api.post<{ data: EvalRun }>("/api/evals/runs", {
        suite_id: suiteId,
        model,
        ...(judgeModel ? { judge_model: judgeModel } : {}),
        ...(apiKey ? { api_key: apiKey } : {}),
      }),
    onSuccess: (_body, { suiteId }) => invalidateEvals(client, suiteId),
  });
}

export function useStartProbes() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (input: { models: string[]; kinds: ProbeKind[]; ceiling?: number }) =>
      api.post<{ runs: ProbeRun[] }>("/api/probes", input),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.probes }),
  });
}

export function useProbeRun(id: string | null) {
  return useQuery({
    queryKey: qk.probeRun(id ?? ""),
    queryFn: () => api.get<ProbeRun>(`/api/probes/runs/${encodeURIComponent(id ?? "")}`),
    enabled: id !== null,
    refetchInterval: (query) => {
      const status = query.state.data?.status;
      return status === "running" ? 1_500 : false;
    },
  });
}

export function useLatestProbes(models: string[]) {
  const key = [...models].sort().join(",");
  return useQuery({
    queryKey: qk.probesLatest(models),
    queryFn: () =>
      api.get<{ runs: ProbeRun[] }>(`/api/probes/latest?models=${encodeURIComponent(key)}`),
    enabled: models.length > 0,
  });
}

export function useApplyProbe() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ id, fields }: { id: string; fields: ProbeField[] }) =>
      api.post<Model>(`/api/probes/runs/${encodeURIComponent(id)}/apply`, { fields }),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: qk.models });
      void client.invalidateQueries({ queryKey: qk.probes });
    },
  });
}

export function useWebhooks(enabled = true) {
  return useQuery({
    queryKey: qk.webhooks,
    queryFn: () => api.get<WebhookList>("/api/webhooks"),
    enabled,
  });
}

export function useWebhookStatus(enabled = true) {
  return useQuery({
    queryKey: qk.webhookStatus,
    queryFn: () => api.get<WebhookStatus>("/api/webhooks/status"),
    enabled,
  });
}

export function useCreateWebhook() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (input: { url: string; event_types: string[]; secret_env: string }) =>
      api.post<{ webhook: Webhook }>("/api/webhooks", input),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.webhooks }),
  });
}

export function useUpdateWebhook() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({
      id,
      patch,
    }: {
      id: string;
      patch: Partial<{ url: string; event_types: string[]; secret_env: string; enabled: boolean }>;
    }) => api.patch<{ webhook: Webhook }>(`/api/webhooks/${encodeURIComponent(id)}`, patch),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.webhooks }),
  });
}

export function useDeleteWebhook() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (id: string) =>
      api.del<{ deleted: boolean }>(`/api/webhooks/${encodeURIComponent(id)}`),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.webhooks }),
  });
}


export function useUpdateStatus(enabled = true) {
  return useQuery({
    queryKey: ["update"] as const,
    queryFn: getUpdateStatus,
    enabled,
    staleTime: 5 * 60_000,
    refetchInterval: 5 * 60_000,
    retry: false,
  });
}

export function useAuthState() {
  return useQuery({
    queryKey: qk.authState,
    queryFn: authState,
    staleTime: 30_000,
    retry: 1,
  });
}

export function useIsAdmin(): boolean {
  const state = useAuthState();
  return state.data?.user?.role === "admin" || adminToken() !== null;
}

export function useSignOut() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: signOut,
    onSettled: () => {
      client.setQueryData(qk.authState, { initialized: true, setup_code_required: false, signup: "invite_only", user: null });
      void client.invalidateQueries({ queryKey: qk.authState });
    },
  });
}

export function useUsers(enabled: boolean) {
  return useQuery({
    queryKey: qk.users,
    queryFn: listUsers,
    enabled,
  });
}

export function useInvites(enabled: boolean) {
  return useQuery({
    queryKey: qk.invites,
    queryFn: listInvites,
    enabled,
  });
}

export function useUpdateUser() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: string; patch: Parameters<typeof updateUser>[1] }) =>
      updateUser(id, patch),
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.users }),
  });
}

export function useRemoveUser() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: removeUser,
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.users }),
  });
}

export function useCreateInvite() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: createInvite,
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.invites }),
  });
}

export function useRevokeInvite() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: revokeInvite,
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.invites }),
  });
}


export function useMe() {
  return useQuery({ queryKey: qk.me, queryFn: getMe });
}

export function useUpdateMe() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: updateMe,
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: qk.me });
      void client.invalidateQueries({ queryKey: qk.authState });
    },
  });
}

export function useRevokeSession() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: revokeSession,
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.me }),
  });
}

export function useRevokeOtherSessions() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: revokeOtherSessions,
    onSuccess: () => void client.invalidateQueries({ queryKey: qk.me }),
  });
}


export type CapabilityName = "search" | "rerank" | "embeddings";

export type CapabilityProvider = {
  provider: string;
  display: string;
  default_model: string | null;
  connected: boolean;
  accounts: number;
};

export type Capabilities = {
  defaults: Partial<Record<CapabilityName, string | null>>;
  providers: Partial<Record<CapabilityName, CapabilityProvider[]>>;
};

export function useCapabilities() {
  return useQuery({
    queryKey: qk.capabilities,
    queryFn: () => api.get<Capabilities>("/api/capabilities"),
    staleTime: 30_000,
  });
}
