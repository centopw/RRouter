import { adminToken, api, ApiError, isObject, responseError } from "./http.ts";
export {
  ADMIN_REQUIRED_EVENT, SIGN_IN_REQUIRED_EVENT, adminToken, api, ApiError, download, saveBlob, setAdminToken, verifyAdminToken,
} from "./http.ts";

export async function getAccountSubscriptions(): Promise<AccountSubscription[]> {
  const body = await api.get<{ accounts?: AccountSubscription[] }>("/api/accounts/usage");
  return body.accounts ?? [];
}

export async function getAccountUsageHistory(
  connectionId: string,
  window: string,
): Promise<AccountUsageHistory> {
  return api.get<AccountUsageHistory>(
    `/api/accounts/usage/${encodeURIComponent(connectionId)}/history?window=${encodeURIComponent(window)}`,
  );
}

export async function getAccountQuotas(): Promise<AccountQuotaRow[]> {
  const body = await api.get<{ quotas?: AccountQuotaRow[] }>("/api/accounts/quotas");
  return body.quotas ?? [];
}

export function updateAccountQuota(id: string, patch: UpdateAccountQuota): Promise<{ quota: AccountQuotaRow }> {
  return api.put<{ quota: AccountQuotaRow }>(`/api/accounts/quotas/${encodeURIComponent(id)}`, patch);
}

export function clearAccountQuota(id: string): Promise<void> {
  return api.del<void>(`/api/accounts/quotas/${encodeURIComponent(id)}`);
}


export type Health = { ok: boolean; version: string; uptime_secs: number };

export type SystemInfo = {
  version: string;
  uptime_secs: number;
  require_api_key: boolean;
  allow_remote_admin: boolean;
  static_assets: boolean;
  master_key_source: string;
  custom_cors: boolean;
  counts: {
    connections: number;
    active_connections: number;
    api_keys: number;
    aliases: number;
    combos: number;
    disabled_models: number;
    providers: string[];
  };
};

export type Connection = {
  id: string;
  provider: string;
  name: string | null;
  email: string | null;
  auth_type: string;
  team_id: string | null;
  owner_user_id: string | null;
  base_url_override: string | null;
  proxy?: string | null;
  free_rpm?: number | null;
  free_mode?: boolean;
  priority: number;
  weight: number;
  is_active: boolean;
  backoff_level: number;
  has_access_token: boolean;
  has_refresh_token: boolean;
  has_api_key: boolean;
  last_error: string | null;
  project_id?: string | null;
  refusal?: string | null;
};

export type AccountQuotaWindow = "daily" | "weekly" | "monthly";

export type AccountQuotaRow = {
  connection_id: string;
  name: string | null;
  provider: string;
  is_active: boolean;
  window: AccountQuotaWindow;
  max_requests: number;
  max_tokens: number;
  max_cost_micros: number;
  requests: number;
  tokens: number;
  cost_micros: number;
  exhausted: boolean;
  resets_at: number | null;
};

export type SubscriptionWindow = {
  id: string;
  label: string;
  used_percent: number;
  window_seconds: number | null;
  resets_at: number | null;
};

export type UsageHistoryPoint = {
  day: number;
  used_percent: number;
};

export type AccountUsageHistory = {
  connection_id: string;
  window: string;
  window_start: number | null;
  data: UsageHistoryPoint[];
};

export type AccountSubscription = {
  connection_id: string;
  provider: string;
  name: string | null;
  plan: string | null;
  windows: SubscriptionWindow[];
  error: string | null;
  fetched_at: number;
};

export type UpdateAccountQuota = Partial<{
  window: AccountQuotaWindow;
  max_requests: number;
  max_tokens: number;
  max_cost_micros: number;
}>;

export type QuotaPingMode = "off" | "reset" | "schedule" | "smart";

export type QuotaPingSmart = {
  recent_requests: number;
  phase_offset_secs: number;
};

export type QuotaPingRow = {
  connection_id: string;
  provider: string;
  name: string | null;
  mode: QuotaPingMode;
  anchor: string;
  timezone: string;
  window_hours: number;
  slots_per_day: number;
  ping_model: string | null;
  last_ping_at: number | null;
  last_ping_reset_at: number | null;
  next_ping_at: number | null;
  last_error: string | null;
  updated_at: number;
  smart: QuotaPingSmart;
};

export type UpdateQuotaPing = Partial<{
  mode: QuotaPingMode;
  anchor: string;
  timezone: string;
  window_hours: number;
  slots_per_day: number;
  ping_model: string | null;
}>;

export async function getQuotaPings(): Promise<QuotaPingRow[]> {
  const body = await api.get<{ data?: QuotaPingRow[] }>("/api/quota-pings");
  return body.data ?? [];
}

export function updateQuotaPing(id: string, patch: UpdateQuotaPing): Promise<QuotaPingRow> {
  return api.put<QuotaPingRow>(`/api/quota-pings/${encodeURIComponent(id)}`, patch);
}

export function isEndpointMissing(error: unknown): boolean {
  return error instanceof ApiError && (error.status === 404 || error.status === 405);
}

export type ResourceScope = "container" | "process";

export type ResourceCpu = {
  percent_of_limit: number | null;
  cores_used: number | null;
  limit_cores: number | null;
  host_cores: number | null;
  throttled_percent: number | null;
};

export type ResourceMemory = {
  used_bytes: number | null;
  limit_bytes: number | null;
  process_rss_bytes: number | null;
  process_peak_bytes: number | null;
};

export type ResourceNetwork = {
  received_bytes_total: number | null;
  sent_bytes_total: number | null;
  received_per_sec: number | null;
  sent_per_sec: number | null;
};

export type ResourceDiskIo = {
  read_per_sec: number | null;
  written_per_sec: number | null;
};

export type ResourceProcess = {
  uptime_secs: number | null;
  threads: number | null;
  open_files: number | null;
  open_files_limit: number | null;
  requests_in_flight: number | null;
};

export type ResourceDataDir = {
  path: string | null;
  used_bytes: number | null;
  disk_free_bytes: number | null;
  disk_total_bytes: number | null;
};

export type ResourceTable = {
  name: string;
  bytes: number | null;
  rows: number | null;
};

export type ResourceDatabase = {
  backend: "sqlite" | "postgres" | null;
  total_bytes: number | null;
  connections: number | null;
  max_connections: number | null;
  tables: ResourceTable[] | null;
};

export type ResourceStorage = {
  data_dir: ResourceDataDir | null;
  database: ResourceDatabase | null;
};

export type ResourceRedis = {
  used_memory_bytes: number | null;
  connected_clients: number | null;
};

export type ResourceHistoryPoint = {
  at: number | string | null;
  cpu_cores: number | null;
  memory_bytes: number | null;
  received_per_sec: number | null;
  sent_per_sec: number | null;
};

export type ResourceHistoryField = "cpu_cores" | "memory_bytes" | "received_per_sec" | "sent_per_sec";

export type SystemResources = {
  sampled_at: number | null;
  interval_secs: number | null;
  scope: ResourceScope | null;
  cpu: ResourceCpu | null;
  memory: ResourceMemory | null;
  network: ResourceNetwork | null;
  disk_io: ResourceDiskIo | null;
  process: ResourceProcess | null;
  storage: ResourceStorage | null;
  redis: ResourceRedis | null;
  history: ResourceHistoryPoint[] | null;
};

export function getSystemResources(): Promise<SystemResources> {
  return api.get<SystemResources>("/api/system/resources");
}

export type KeyScope = "inference" | "admin";

export type KeyModelMap = { from: string; to: string };

export type BudgetWindow = "total" | "daily" | "weekly" | "monthly";

export type Guardrails = {
  max_prompt_chars?: number;
  blocked: string[];
  scan_output: boolean;
  redact_pii?: boolean;
};

export type KeyResult = {
  id: string;
  name: string | null;
  created_at: number;
  is_active: boolean;
  scope: KeyScope;
  rpm: number;
  tpm: number;
  budget_tokens: number;
  spent_tokens: number;
  budget_micros: number;
  spent_micros: number;
  budget_window: BudgetWindow;
  allowed_models: string[] | null;
  expires_at: number | null;
  models?: KeyModelMap[];
  guardrails: Guardrails | null;
  team_id?: string | null;
  kind?: KeyKind;
  last_used_at?: number;
};

export type UpdateKey = Partial<{
  name: string | null;
  is_active: boolean;
  scope: KeyScope;
  rpm: number;
  tpm: number;
  budget_tokens: number;
  budget_micros: number;
  budget_window: BudgetWindow;
  allowed_models: string[] | null;
  expires_at: number | null;
  guardrails: Guardrails | null;
  team_id: string | null;
}>;

export type KeyKind = "user" | "playground" | "doctor";

export type PlaygroundKey = { key: string; id: string; created: boolean };


export type TeamRole = "team_admin" | "member" | "viewer";

export type TeamMember = {
  team_id: string;
  user_id: string;
  email: string | null;
  name: string | null;
  role: TeamRole;
  created_at: number;
};

export type TeamSpend = { requests: number; tokens: number; cost_micros: number };

export type Team = {
  id: string;
  name: string;
  created_at: number;
  budget_tokens: number;
  budget_micros: number;
  budget_window: BudgetWindow;
  allowed_models?: string[] | null;
  members: number;
  spend: TeamSpend;
  members_list?: TeamMember[];
};

export type UpdateTeam = Partial<{
  name: string;
  budget_tokens: number;
  budget_micros: number;
  budget_window: BudgetWindow;
  allowed_models?: string[] | null;
}>;


export type EvalSuite = {
  id: string;
  name: string;
  description: string | null;
  system_prompt: string | null;
  cases: number;
  created_at: number;
  updated_at: number;
};

export type EvalCase = {
  id: string;
  suite_id: string;
  name: string | null;
  input: string;
  expected: string | null;
  created_at: number;
};

export type EvalRunStatus = "pending" | "running" | "completed" | "failed";

export type EvalSummary = {
  cases: number;
  passed: number;
  failed: number;
  unscored: number;
  errors: number;
  duration_ms: number;
  error?: string | null;
};

export type EvalRun = {
  id: string;
  suite_id: string;
  model: string;
  judge_model: string | null;
  status: EvalRunStatus;
  created_at: number;
  completed_at: number | null;
  summary: EvalSummary | null;
  progress: { done: number; total: number };
};

export type EvalResult = {
  id: string;
  run_id: string;
  case_id: string;
  case_name: string | null;
  case_input: string;
  output: string | null;
  score: number | null;
  passed: boolean | null;
  latency_ms: number | null;
  error: string | null;
  created_at: number;
};

export type EvalSuiteDetail = { data: EvalSuite; cases: EvalCase[]; runs: EvalRun[] };
export type EvalRunDetail = { data: EvalRun; results: EvalResult[] };


export type ProbeKind =
  | "context"
  | "recall"
  | "max_output"
  | "vision"
  | "tools"
  | "reasoning"
  | "structured";

export type ProbeStatus = "pass" | "fail" | "error" | "skipped";

export type ProbeResult = {
  kind: ProbeKind;
  status: ProbeStatus;
  latency_ms: number;
  detail: string;
  data: Record<string, unknown>;
};

export type Detected = {
  context: number | null;
  max_output: number | null;
  vision: boolean | null;
  tools: boolean | null;
  reasoning: boolean | null;
  structured: boolean | null;
};

export type ProbeField = Exclude<keyof Detected, "structured">;

export type ProbeRunStatus = "running" | "done" | "failed";

export type ProbeRun = {
  id: string;
  model: string;
  kinds: ProbeKind[];
  status: ProbeRunStatus;
  results: ProbeResult[];
  detected: Detected | null;
  error: string | null;
  created_at: number;
  finished_at: number | null;
};

export type Webhook = {
  id: string;
  url: string;
  event_types: string[];
  secret_env: string | null;
  has_secret: boolean;
  secret_configured: boolean;
  ready: boolean;
  enabled: boolean;
  created_at: number;
  updated_at: number | null;
};

export type WebhookList = {
  webhooks: Webhook[];
  max: number;
  event_types: string[];
  event_types_csv?: string;
};

export type WebhookAttempt = {
  id: number;
  type: string;
  status: string;
  attempts: number;
  created_at: number;
  next_attempt_at: number | null;
  last_error: string | null;
  delivered_at: number | null;
};

export type WebhookStatus = {
  outbox: {
    pending: number;
    delivering: number;
    delivered: number;
    unmatched: number;
    dead: number;
  };
  recent: WebhookAttempt[];
};

export const MAX_CONNECTION_NAME = 80;

export type UpdateConnection = Partial<{
  priority: number;
  weight: number;
  name: string | null;
}>;

export type NewKey = { id: string; key: string };

export type Alias = { alias: string; target: string };
export type ComboStrategy = "fallback" | "round_robin" | "smart";
export type ComboTier = "subscription" | "paid" | "free";

export type Combo = {
  name: string;
  reference?: string;
  models: string[];
  strategy?: ComboStrategy;
  router_model?: string | null;
  tier?: ComboTier | null;
};

export type ComboListingState = "listed" | "missing" | "custom_only" | "unknown";

export type ComboListing = { state: ComboListingState; provider: string | null };

export type ComboMemberEntry = { ref: string; listing?: ComboListing | null };

export type ComboWithMembers = Combo & { members?: ComboMemberEntry[] | null };

export type Template = {
  id: string;
  name: string;
  body: string;
  version: number;
  created_at: number;
  updated_at: number;
};

export type TemplateVersion = { version: number; body: string; created_at: number };

export type UsageSummaryRow = {
  provider: string;
  model: string;
  requests: number;
  errors: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  cost_micros: number;
  avg_latency_ms: number;
};

export type UsageSummaryByConnection = UsageSummaryRow & { connection_id: string | null };

export type CompressionStats = {
  hours: number;
  requests: number;
  rtk_requests: number;
  rtk_before: number;
  rtk_after: number;
  rtk_saved: number;
  rtk_saved_tokens_estimate: number;
  caveman_requests: number;
  context_requests?: number;
  context_before?: number;
  context_after?: number;
  context_saved?: number;
  context_saved_tokens_estimate?: number;
};

export type ContextToolGroupKind = "mcp" | "namespace" | "builtin";

export type ContextClientKind =
  | "claude-code"
  | "codex"
  | "opencode"
  | "omp"
  | "cursor"
  | "cline"
  | "other";

export type ContextWasteToolGroup = {
  name: string;
  kind: ContextToolGroupKind;
  requests: number;
  sessions: number;
  declared_tools: number;
  avg_tokens: number;
  total_tokens: number;
  calls: number;
  called_sessions: number;
  unused: boolean;
  est_usd_cached: number;
  est_usd_uncached: number;
};

export type ContextWasteClient = {
  client: ContextClientKind | string;
  requests: number;
  sessions: number;
  avg_total_tokens: number;
  tool_share_median: number;
  unused_group_tokens: number;
};

export type ContextWasteFindingSeverity = "warn" | "info";

export type ContextWasteUnusedGroupFinding = {
  kind: "unused_group";
  severity: ContextWasteFindingSeverity;
  group: string;
  client?: string | null;
  requests: number;
  sessions: number;
  tokens: number;
  avg_tokens: number;
  est_usd_cached: number;
  est_usd_uncached: number;
  fingerprint?: string;
  dismissed?: boolean;
};

export type ContextWasteHeavyGroupFinding = {
  kind: "heavy_group";
  severity: ContextWasteFindingSeverity;
  group: string;
  client?: string | null;
  requests: number;
  sessions: number;
  tokens: number;
  avg_tokens: number;
  est_usd_cached: number;
  est_usd_uncached: number;
  fingerprint?: string;
  dismissed?: boolean;
};

export type ContextWasteHighToolShareFinding = {
  kind: "high_tool_share";
  severity: ContextWasteFindingSeverity;
  share: number;
  requests: number;
  fingerprint?: string;
  dismissed?: boolean;
};

export type ContextWasteOversizedResultsFinding = {
  kind: "oversized_results";
  severity: ContextWasteFindingSeverity;
  requests: number;
  tokens: number;
  context_mode: boolean;
  fingerprint?: string;
  dismissed?: boolean;
};

export type ContextWasteFinding =
  | ContextWasteUnusedGroupFinding
  | ContextWasteHeavyGroupFinding
  | ContextWasteHighToolShareFinding
  | ContextWasteOversizedResultsFinding;

export type ContextWaste = {
  hours: number;
  enabled: boolean;
  requests: number;
  sessions: number;
  avg_total_tokens: number;
  avg_system_tokens: number;
  avg_tools_tokens: number;
  tool_share_median: number;
  unused_group_tokens: number;
  est_wasted_usd_cached: number;
  est_wasted_usd_uncached: number;
  oversized_results: {
    requests: number;
    tokens: number;
  };
  tool_groups: ContextWasteToolGroup[];
  by_client: ContextWasteClient[];
  findings: ContextWasteFinding[];
};

export type DoctorRunStatus = "ok" | "failed" | "running";

export type DoctorRunMode = "llm" | "rules";

export type DoctorFindingSource = "rule" | "llm";

export type DoctorFindingSeverity = "warn" | "info" | (string & {});

export type DoctorRun = {
  id: string;
  started_at: number;
  finished_at: number | null;
  status: DoctorRunStatus;
  mode: DoctorRunMode;
  model: string | null;
  error: string | null;
  input_tokens: number;
  output_tokens: number;
  summary: string | null;
};

export type DoctorFinding = {
  fingerprint: string;
  source: DoctorFindingSource;
  severity: DoctorFindingSeverity;
  priority: number;
  title: string;
  explanation: string;
  action: string;
  est_tokens_saved: number | null;
  est_usd_cached: number | null;
  est_usd_uncached: number | null;
  dismissed: boolean;
};

export type DoctorState = {
  enabled: boolean;
  interval_hours: number;
  model: string | null;
  running: boolean;
  next_run_at: number | null;
  last_run: DoctorRun | null;
  findings: DoctorFinding[];
};

export type DoctorRunResponse = {
  run_id: string;
};

export type DoctorPreview = {
  model: string | null;
  system_prompt: string;
  input: unknown;
  estimated_input_tokens: number;
};

export type DoctorDismissResult = {
  fingerprint: string;
  dismissed: boolean;
};

export type UsageEvent = {
  id: number | null;
  request_id: string;
  key_id: string | null;
  ts: number;
  provider: string;
  model: string;
  connection_id: string | null;
  endpoint: string | null;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  cost_micros: number;
  latency_ms: number;
  ttft_ms: number;
  upstream_ms: number;
  status: number;
  streamed: boolean;
  error: string | null;
  requested_model: string | null;
  finish_reason: string | null;
  reasoning_effort: string | null;
  reasoning_tokens: number;
  session_id: string | null;
  resolved_ref: string | null;
  route_trail?: string | null;
  route?: string[];
  method: string;
  protocol: string | null;
};

export type RequestAttempt = {
  attempt: number;
  ts: number;
  provider: string;
  model: string;
  connection_id: string | null;
  status: number;
  error: string | null;
  latency_ms: number;
};

export type UsageDetail = {
  request: UsageEvent;
  attempts: RequestAttempt[];
};

export type ReplayResult = {
  request_id: string | null;
  replay_of: string;
  model: string;
  original_model: string | null;
  status: number;
  response: unknown;
  original_response: unknown;
};

export function replayPath(requestId: string): string {
  return `/api/usage/${encodeURIComponent(requestId)}/replay`;
}

export function replayRequest(requestId: string, model: string): Promise<ReplayResult> {
  return api.post<ReplayResult>(replayPath(requestId), { model, stream: false });
}

export function replayBodyText(value: unknown): string {
  if (value === null || value === undefined) return "";
  if (typeof value === "string") return value;
  return JSON.stringify(value, null, 2);
}

export type UsageBucket = {
  start: number;
  requests: number;
  errors: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  cost_micros: number;
  avg_latency_ms: number;
};

export type UsageModelBucket = {
  start: number;
  provider: string;
  model: string;
  requests: number;
  errors: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  cost_micros: number;
  avg_latency_ms: number;
};

export type Capabilities = {
  vision: boolean;
  pdf: boolean;
  audio_input: boolean;
  video_input: boolean;
  image_output: boolean;
  audio_output: boolean;
  tools: boolean;
  reasoning: boolean;
  search: boolean;
};

export type TierRates = {
  input: number;
  output: number;
  cache_read?: number;
  cache_write?: number;
};

export type ModelCost = {
  input: number;
  output: number;
  cache_read?: number;
  cache_write?: number;
  request?: number;
  min_request?: number;
  default_tier?: string;
  tiers?: Record<string, TierRates>;
};

export type ReasoningSupport = {
  supported_efforts?: string[];
  default_effort?: string;
  default_enabled: boolean;
  supports_max_tokens: boolean;
  mandatory: boolean;
};

export type Model = {
  ref: string;
  provider: string;
  code: string;
  id: string;
  display: string | null;
  context: number | null;
  max_output: number | null;
  capabilities: Capabilities;
  reasoning?: ReasoningSupport | null;
  cost: ModelCost | null;
  source: "catalog" | "upstream" | "custom" | "synced" | "probe";
  enabled: boolean;
  available: boolean;
  deprecated: boolean;
};

export type ModelProvider = {
  id: string;
  display: string;
  code: string;
  custom?: boolean;
  base_url?: string | null;
  currency?: string;
  usd_rate?: number;
  kind: "oauth" | "api_key" | "local";
  has_connection: boolean;
  scope: "global" | "team" | "none";
  listed: boolean;
  dialect?: string;
  compaction?: "openai_responses" | "anthropic_messages" | null;
  requires_base_url_override: boolean;
  base_url_example: string | null;
};


export const LAYOUT_SCHEMA_VERSION = 1;

export type GroupAccess = {
  teams?: string[];
  keys?: string[];
  users?: string[];
};

export type LayoutGroup = {
  id: string;
  name: string;
  provider?: string;
  visible?: boolean;
  access?: GroupAccess;
};

export type LayoutItem = {
  provider: string;
  id: string;
  group?: string;
  position: number;
  visible: boolean;
  last_visible_position?: number;
  hidden_at?: number;
};

export type LayoutDocument = {
  schema_version: number;
  auto_include_new: boolean;
  groups?: LayoutGroup[];
  items: LayoutItem[];
};

export async function setGroupAccess(
  groupId: string,
  access: GroupAccess | null,
): Promise<{ group_id: string; access?: GroupAccess }> {
  return api.put<{ group_id: string; access?: GroupAccess }>(
    `/api/model-groups/${encodeURIComponent(groupId)}/access`,
    access ?? { all: true },
  );
}

export type ModelPreset = {
  id: string;
  name: string;
  description: string | null;
  scope: string;
  owner_user_id: string | null;
  team_id: string | null;
  is_default: boolean;
  revision: number;
  layout: LayoutDocument;
  created_by: string | null;
  created_at: number;
  updated_at: number;
};

export type PresetSummary = Omit<ModelPreset, "layout"> & {
  entry_count: number;
  visible_count: number;
};

export type PresetIndex = {
  data: PresetSummary[];
  active_id: string | null;
  default_id: string | null;
};

export type SyncResult = { ok: boolean; models: number; providers: number; synced_at: number };
export type FetchResult = {
  provider: string;
  status: number;
  count: number;
  added: number;
  data: string[];
};
export type ModelTest = {
  ok: boolean;
  status: number;
  latency_ms: number;
  model: string;
  reply?: string;
  error?: string;
};

export type OAuthProvider = {
  id: string;
  display: string;
  flow: string;
  manual?: boolean;
};
export type OAuthChallenge =
  | {
      kind: "pkce";
      authorize_url: string;
      redirect_uri: string;
      manual?: boolean;
    }
  | {
      kind: "device_code";
      verification_uri: string;
      user_code: string;
      expires_in: number;
      interval: number;
    };
export type OAuthStart = {
  id: string;
  provider: string;
  flow: string;
  challenge: OAuthChallenge;
};
export type OAuthStatus = { id: string; provider: string; pending: boolean };

export async function list<T>(path: string): Promise<T[]> {
  const body = await api.get<{ data?: T[] }>(path);
  return body.data ?? [];
}

export type Page<T> = {
  data: T[];
  next_before: number | null;
  next_before_id: number | null;
};

export async function listPage<T>(path: string): Promise<Page<T>> {
  const body = await api.get<Partial<Page<T>>>(path);
  return {
    data: body.data ?? [],
    next_before: body.next_before ?? null,
    next_before_id: body.next_before_id ?? null,
  };
}

export function ensurePlaygroundKey(): Promise<PlaygroundKey> {
  return api.post<PlaygroundKey>("/api/playground/key", {});
}

export const PLAYGROUND_HEADERS: Record<string, string> = { "x-rrouter-playground": "1" };

export function isSameOriginPath(path: string): boolean {
  return path.startsWith("/") && !path.startsWith("//") && !path.startsWith("/\\");
}

export function playgroundHeaders(
  path: string,
  token: string | null = adminToken(),
): Record<string, string> {
  const trimmed = token?.trim();
  return {
    ...PLAYGROUND_HEADERS,
    ...(trimmed && isSameOriginPath(path) ? { "x-admin-token": trimmed } : {}),
  };
}

const REWRITE_INSTRUCTION = [
  "You rewrite prompts for an AI assistant.",
  "Turn the user's draft into one clearer, more specific prompt: keep its intent and every",
  "constraint it states, add only detail that makes it unambiguous, and drop preamble.",
  "Reply with the rewritten prompt alone — no commentary, no quotes, no code fences.",
].join(" ");

type RewriteOptions = {
  draft: string;
  model: string;
  key: string;
  signal: AbortSignal;
  onText: (text: string) => void;
};

export async function rewritePrompt({
  draft,
  model,
  key,
  signal,
  onText,
}: RewriteOptions): Promise<string> {
  const path = "/v1/chat/completions";
  const res = await fetch(path, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      authorization: `Bearer ${key}`,
      ...playgroundHeaders(path),
    },
    body: JSON.stringify({
      model,
      stream: true,
      temperature: 0.3,
      messages: [
        { role: "system", content: REWRITE_INSTRUCTION },
        { role: "user", content: draft },
      ],
    }),
    signal,
  });
  if (!res.ok) {
    throw await responseError(res);
  }
  if (!res.body) {
    throw new ApiError(res.status, "The gateway returned no response body.", null);
  }

  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  let rewrite = "";
  let finished = false;

  const applyFrame = (frame: string): "stop" | null => {
    const payload = frame
      .split("\n")
      .filter((line) => line.startsWith("data:"))
      .map((line) => line.slice("data:".length).trimStart())
      .join("\n")
      .trim();
    if (payload === "") return null;
    if (payload === "[DONE]") return "stop";
    let json: unknown;
    try {
      json = JSON.parse(payload);
    } catch {
      return null;
    }
    if (isObject(json) && isObject(json.error) && typeof json.error.message === "string") {
      throw new ApiError(res.status, json.error.message, json);
    }
    if (!isObject(json) || !Array.isArray(json.choices)) return null;
    const choice = json.choices[0];
    if (!isObject(choice) || !isObject(choice.delta)) return null;
    const piece = choice.delta.content;
    if (typeof piece === "string" && piece !== "") {
      rewrite += piece;
      onText(rewrite);
    }
    return null;
  };

  try {
    while (!finished) {
      const { done, value } = await reader.read();
      if (done) break;
      buffer = `${buffer}${decoder.decode(value, { stream: true })}`.replace(/\r\n/g, "\n");
      let cut = buffer.indexOf("\n\n");
      while (cut !== -1) {
        const frame = buffer.slice(0, cut);
        buffer = buffer.slice(cut + 2);
        if (applyFrame(frame) === "stop") {
          finished = true;
          break;
        }
        cut = buffer.indexOf("\n\n");
      }
    }
    if (!finished && buffer.trim() !== "") applyFrame(buffer);
  } finally {
    await reader.cancel().catch(() => undefined);
  }
  return rewrite;
}

export type UpdateDeployment = {
  kind: string;
  label: string;
  automatic: boolean;
  can_download: boolean;
  command: string | null;
  detail: string;
};

export type UpdateStatus = {
  current_version: string;
  update_available: boolean;
  up_to_date: boolean;
  latest_version: string | null;
  release_url: string;
  notes: string | null;
  published_at: string | null;
  checked_at: number | null;
  phase: string;
  error: string | null;
  last_error: string | null;
  rate_limited_until: number | null;
  downloaded: boolean;
  deployment: UpdateDeployment;
  options: { auto_check: boolean; auto_download: boolean };
};

export function getUpdateStatus(): Promise<UpdateStatus> {
  return api.get<UpdateStatus>("/api/update");
}

export function checkForUpdate(): Promise<UpdateStatus> {
  return api.post<UpdateStatus>("/api/update/check");
}

export type ExplainRouteStep =
  | {
      kind: "combo";
      name: string;
      strategy: string;
      models: string[];
      summary: string;
    }
  | {
      kind: "alias";
      name: string;
      target: string;
      summary: string;
    }
  | {
      kind: "fallback";
      from: string;
      to: string;
      reason: string;
      summary: string;
    }
  | {
      kind: "free_pool";
      reference: string;
      models: string[];
      summary: string;
    };

export type ExplainCandidate = {
  provider: string;
  model: string;
  connection_id: string | null;
  priority: number;
  dialect: string;
  subscription_used_percent: number | null;
  subscription_resets_at: number | null;
};

export type ExplainRouteResponse = {
  model: string;
  stream: boolean;
  strategy: string;
  subscription_reserve_percent: number;
  capacity_hints: number;
  route: ExplainRouteStep[];
  candidates: ExplainCandidate[];
};

export async function explainRoute(input: {
  model: string;
  default_group?: string;
  stream?: boolean;
}): Promise<ExplainRouteResponse> {
  const payload: Record<string, unknown> = { model: input.model };
  if (input.default_group && input.default_group.trim() !== "") {
    payload.default_group = input.default_group.trim();
  }
  if (input.stream !== undefined) {
    payload.stream = input.stream;
  }
  const body = await api.post<{ data: ExplainRouteResponse }>("/api/route/explain", payload);
  return body.data;
}

