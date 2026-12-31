export type RoutingPreset = 'balanced' | 'fastest' | 'preferred_node';
export type NodeRuntimeState = 'ready' | 'loading' | 'paused' | 'degraded' | 'offline';
export type LocalEngineHint =
  | 'ready'
  | 'desktop_bridge_ready'
  | 'no_engine_running'
  | 'desktop_auth_required'
  | 'engine_degraded';
export type PeerStatus = 'active' | 'paused' | 'revoked';
export type NetVerdict = 'green' | 'yellow' | 'red';
export type EngineKind = 'llama_cpp' | 'ollama';
export type AgentStatus = 'active' | 'revoked';
export type CheckStatus = 'ok' | 'warning' | 'error' | 'skipped';
export type WaitingReason = 'queued' | 'loading_model' | 'failover_retry';
export type ActivityOutcome = 'ok' | 'error' | 'cancelled';

export interface SessionInfo {
  authenticated: boolean;
  scope: 'observation' | 'administration';
  csrf_token: string | null;
}

export interface RouterStatus {
  app_version: string;
  network_version: string;
  node_id: string;
  display_name: string;
  mode: 'coordinator' | 'worker' | 'both';
  preset: RoutingPreset;
  preferred_node_id?: string | null;
  advanced_mode: boolean;
  openai_api_port: number;
  openai_api_addr: string;
  web_panel_port: number;
  lan_port: number;
  require_agent_key: boolean;
  mdns_enabled: boolean;
  hourly_net_bench: boolean;
  max_in_flight_per_worker?: number;
  max_queue_depth?: number;
  preferred_lan_interface?: string | null;
  model_aliases_count?: number;
  queued_requests: number;
  peers_fail_closed: boolean;
  agents_fail_closed: boolean;
  workers_count: number;
  active_workers_count: number;
}

export interface AliasTarget {
  node_id?: string | null;
  model: string;
}

export interface ModelAliasRule {
  alias: string;
  fallback_chain: AliasTarget[];
}

export interface BuiltinAlias {
  alias: string;
  kind: 'preset' | 'fastest' | 'heavy';
}

export interface RouterConfigV1 {
  schema: string;
  mode: 'coordinator' | 'worker' | 'both';
  openai_api_port: number;
  lan_port: number;
  web_panel_port: number;
  preset: RoutingPreset;
  preferred_node_id?: string | null;
  advanced_mode: boolean;
  require_agent_key: boolean;
  preferred_lan_interface?: string | null;
  mdns_enabled: boolean;
  hourly_net_bench: boolean;
  max_in_flight_per_worker: number;
  max_queue_depth: number;
  local_engines: {
    llama_server_port: number;
    ollama_port: number;
    read_desktop_metadata: boolean;
  };
  model_aliases: ModelAliasRule[];
  desktop_config_dir?: string | null;
}

export interface EvaluatedInterface {
  name: string;
  ip: string;
  index?: number | null;
  selected: boolean;
  is_default_route: boolean;
  is_preferred: boolean;
  is_virtual: boolean;
  exclusion_reason?: string | null;
}

export interface LanInterfaceSelection {
  preferred_interface?: string | null;
  selected: EvaluatedInterface[];
  excluded: EvaluatedInterface[];
}

export interface ConfigSnapshot {
  config: RouterConfigV1;
  builtin_aliases: BuiltinAlias[];
  lan_interfaces: LanInterfaceSelection;
}

export interface AgentSummary {
  id: string;
  label: string;
  key_prefix: string;
  status: AgentStatus;
  pinned_model?: string | null;
  max_tokens_cap?: number | null;
  requests_total: number;
  requests_err: number;
  created_at_unix_ms: number;
  last_seen_unix_ms?: number | null;
}

export interface CreateAgentResponse {
  agent: AgentSummary;
  api_key: string;
}

export interface WaitingStatus {
  request_id: string;
  reason: WaitingReason;
  node_id?: string | null;
  queue_position?: number | null;
  elapsed_ms?: number | null;
}

export interface NodeLiveMetrics {
  node_id: string;
  display_name: string;
  is_local: boolean;
  state: NodeRuntimeState;
  rtt_ms?: number | null;
  rtt_passive_ms?: number | null;
  ttft_ms?: number | null;
  tokens_per_sec?: number | null;
  in_flight: number;
  queued: number;
  requests_ok: number;
  requests_err: number;
  last_waiting?: WaitingStatus | null;
  last_bench?: NetBenchSample | null;
}

export interface AgentLiveMetrics {
  agent_id: string;
  label: string;
  requests_total: number;
  requests_err: number;
  last_seen_unix_ms?: number | null;
}

export interface ActivityRecord {
  timestamp_unix_ms: number;
  agent_id?: string | null;
  node_id: string;
  model: string;
  ttft_ms?: number | null;
  tokens_per_sec?: number | null;
  status: ActivityOutcome;
}

export interface LiveMetricsSnapshot {
  captured_at_unix_ms: number;
  queued_requests: number;
  nodes: NodeLiveMetrics[];
  agents: AgentLiveMetrics[];
  recent_activity: ActivityRecord[];
  net_bench_history_read_only?: boolean;
}

export interface NodeNetBenchHistory {
  node_id: string;
  samples: NetBenchSample[];
}

export interface NetBenchHistoryResponse {
  read_only: boolean;
  read_only_notice?: string | null;
  nodes: NodeNetBenchHistory[];
}

export interface EngineCheckReport {
  engine: EngineKind;
  host: string;
  port: number;
  port_source: string;
  status: CheckStatus;
  state: NodeRuntimeState;
  models_count: number;
  model_ids: string[];
  auth_required?: boolean;
  error?: string | null;
}

export interface PeerReachabilityReport {
  target: string;
  status: CheckStatus;
  reachable: boolean;
  connect_ms?: number | null;
  detail: string;
  firewall_hint?: string | null;
}

export interface DoctorReport {
  network_version: string;
  mdns_enabled: boolean;
  desktop_detected: boolean;
  desktop_hw_profile_loaded: boolean;
  desktop_engine_session_active?: boolean;
  desktop_engine_session_engine?: EngineKind | null;
  desktop_engine_session_port?: number | null;
  desktop_warnings: string[];
  engines: EngineCheckReport[];
  lan_interfaces: LanInterfaceSelection;
  peer_check?: PeerReachabilityReport | null;
  recommendations: string[];
}

export interface NetBenchSample {
  measured_at_unix_ms: number;
  rtt_p50_ms: number;
  rtt_p95_ms: number;
  jitter_ms: number;
  bandwidth_mbps: number;
  verdict: NetVerdict;
  reason: string;
  phase2_eligible: boolean;
}

export interface NetVerdictExplanation {
  i18n_key: string;
  summary_en: string;
  action_en: string;
  summary_es: string;
  action_es: string;
}

export interface NetBenchReport {
  node_id: string;
  display_name: string;
  sample: NetBenchSample;
  probes_sent: number;
  probes_lost: number;
  bytes_transferred: number;
  explanation: NetVerdictExplanation;
}

export interface NodeModelView {
  id: string;
  engine: EngineKind;
  supports_tools: boolean;
  supports_embeddings: boolean;
  loaded: boolean;
  context_length?: number | null;
}

export interface NodeCardView {
  node_id: string;
  display_name: string;
  is_local: boolean;
  connected: boolean;
  state: NodeRuntimeState;
  peer_status?: PeerStatus | null;
  role?: 'worker' | 'coordinator' | 'observer' | 'controller' | null;
  last_lan_addr?: string | null;
  in_flight: number;
  queued: number;
  rtt_ms?: number | null;
  rtt_passive_ms?: number | null;
  ttft_ms?: number | null;
  tokens_per_sec?: number | null;
  requests_ok: number;
  requests_err: number;
  last_bench?: NetBenchSample | null;
  local_engine_hint?: LocalEngineHint | null;
  models: NodeModelView[];
}

export interface DiscoveredLanNode {
  node_id: string;
  display_name: string;
  addrs: string[];
  network_version: string;
  role?: string | null;
  compatible_network_version: boolean;
  requires_pairing: boolean;
}

export interface PairingStartResponse {
  mdns_enabled: boolean;
  discovered: DiscoveredLanNode[];
  firewall_port: number;
  firewall_hint_en: string;
  firewall_hint_es: string;
}

export interface PairingJoinResponse {
  status: 'paired' | 'awaiting_sas';
  pairing_session_id?: string;
  sas_code?: string;
  peer_node_id?: string;
  peer_display_name?: string;
  peer_addr?: string;
  peer?: {
    node_id: string;
    display_name: string;
  };
}

export interface PairingConfirmResponse {
  status: 'paired' | 'rejected';
  peer?: {
    node_id: string;
    display_name: string;
  };
}

export class ApiError extends Error {
  status: number;
  code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
  }
}

export const CSRF_HEADER = 'X-SpeedIA-Router-CSRF';

let cachedCsrfToken: string | null = null;

export function setCsrfToken(token: string | null): void {
  cachedCsrfToken = token;
}

async function parseErrorResponse(resp: Response): Promise<ApiError> {
  try {
    const body = (await resp.json()) as { error?: { code?: string; message?: string } };
    return new ApiError(
      resp.status,
      body.error?.code ?? 'http_error',
      body.error?.message ?? resp.statusText,
    );
  } catch {
    return new ApiError(resp.status, 'http_error', resp.statusText || 'Request failed');
  }
}

async function requestJson<T>(path: string, init?: RequestInit): Promise<T> {
  const method = (init?.method ?? 'GET').toUpperCase();
  const headers = new Headers(init?.headers);
  if (init?.body && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json');
  }
  if (method !== 'GET' && method !== 'HEAD' && cachedCsrfToken) {
    headers.set(CSRF_HEADER, cachedCsrfToken);
  }

  const resp = await fetch(path, {
    ...init,
    method,
    headers,
    credentials: 'same-origin',
  });

  if (!resp.ok) {
    throw await parseErrorResponse(resp);
  }
  return (await resp.json()) as T;
}

export const api = {
  async fetchSession(): Promise<SessionInfo> {
    const session = await requestJson<SessionInfo>('/api/v1/session');
    cachedCsrfToken = session.csrf_token;
    return session;
  },

  async fetchStatus(): Promise<RouterStatus> {
    return requestJson<RouterStatus>('/api/v1/status');
  },

  async fetchNodes(): Promise<NodeCardView[]> {
    const res = await requestJson<{ nodes: NodeCardView[] }>('/api/v1/nodes');
    return res.nodes;
  },

  async refreshNodes(): Promise<NodeCardView[]> {
    const res = await requestJson<{ nodes: NodeCardView[] }>('/api/v1/nodes/refresh', {
      method: 'POST',
    });
    return res.nodes;
  },

  async updatePreset(
    preset: RoutingPreset,
    preferred_node_id: string | null,
  ): Promise<{ preset: RoutingPreset; preferred_node_id: string | null; advanced_mode: boolean }> {
    return requestJson('/api/v1/config/preset', {
      method: 'POST',
      body: JSON.stringify({ preset, preferred_node_id }),
    });
  },

  async updateAdvancedMode(advanced_mode: boolean): Promise<{ advanced_mode: boolean }> {
    return requestJson('/api/v1/config/advanced-mode', {
      method: 'POST',
      body: JSON.stringify({ advanced_mode }),
    });
  },

  async pauseNode(nodeId: string): Promise<{ node_id: string; state: NodeRuntimeState }> {
    return requestJson(`/api/v1/nodes/${encodeURIComponent(nodeId)}/pause`, {
      method: 'POST',
    });
  },

  async resumeNode(nodeId: string): Promise<{ node_id: string; state: NodeRuntimeState }> {
    return requestJson(`/api/v1/nodes/${encodeURIComponent(nodeId)}/resume`, {
      method: 'POST',
    });
  },

  async revokeNode(nodeId: string): Promise<void> {
    await requestJson(`/api/v1/nodes/${encodeURIComponent(nodeId)}/revoke`, {
      method: 'POST',
    });
  },

  async startPairing(): Promise<PairingStartResponse> {
    return requestJson<PairingStartResponse>('/api/v1/pairing/start', {
      method: 'POST',
    });
  },

  async joinPairingManual(addr: string, code: string): Promise<PairingJoinResponse> {
    return requestJson<PairingJoinResponse>('/api/v1/pairing/join', {
      method: 'POST',
      body: JSON.stringify({ flow: 'manual', addr, code }),
    });
  },

  async joinPairingCliToken(token: string): Promise<PairingJoinResponse> {
    return requestJson<PairingJoinResponse>('/api/v1/pairing/join', {
      method: 'POST',
      body: JSON.stringify({ flow: 'cli_token', token }),
    });
  },

  async confirmPairing(
    pairing_session_id: string,
    approved: boolean,
  ): Promise<PairingConfirmResponse> {
    return requestJson<PairingConfirmResponse>('/api/v1/pairing/confirm', {
      method: 'POST',
      body: JSON.stringify({ pairing_session_id, approved }),
    });
  },

  async runNetBench(node_id?: string): Promise<NetBenchReport[]> {
    const res = await requestJson<{ results: NetBenchReport[] }>('/api/v1/bench-net/run', {
      method: 'POST',
      body: JSON.stringify(node_id ? { node_id } : {}),
    });
    return res.results;
  },

  async fetchConfig(): Promise<ConfigSnapshot> {
    return requestJson<ConfigSnapshot>('/api/v1/config');
  },

  async updateAliases(model_aliases: ModelAliasRule[]): Promise<{ model_aliases: ModelAliasRule[] }> {
    return requestJson('/api/v1/config/aliases', {
      method: 'POST',
      body: JSON.stringify({ model_aliases }),
    });
  },

  async updateNetworkConfig(payload: {
    max_in_flight_per_worker: number;
    max_queue_depth: number;
    preferred_lan_interface: string | null;
    mdns_enabled: boolean;
    hourly_net_bench: boolean;
    desktop_config_dir?: string | null;
  }): Promise<{
    config: RouterConfigV1;
    lan_interfaces: LanInterfaceSelection;
    restart_required?: boolean;
  }> {
    return requestJson('/api/v1/config/network', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  },

  async fetchAgents(): Promise<AgentSummary[]> {
    const res = await requestJson<{ agents: AgentSummary[] }>('/api/v1/agents');
    return res.agents;
  },

  async createAgent(payload: {
    id: string;
    label?: string;
    pinned_model?: string | null;
    max_tokens_cap?: number | null;
  }): Promise<CreateAgentResponse> {
    const body: Record<string, unknown> = { id: payload.id };
    if (payload.label) {
      body.label = payload.label;
    }
    if (payload.pinned_model) {
      body.pinned_model = payload.pinned_model;
    }
    if (payload.max_tokens_cap !== undefined && payload.max_tokens_cap !== null) {
      body.max_tokens_cap = payload.max_tokens_cap;
    }
    return requestJson<CreateAgentResponse>('/api/v1/agents', {
      method: 'POST',
      body: JSON.stringify(body),
    });
  },

  async updateAgent(
    id: string,
    patch: {
      label?: string;
      pinned_model?: string | null;
      max_tokens_cap?: number | null;
    },
  ): Promise<AgentSummary> {
    const res = await requestJson<{ agent: AgentSummary }>(
      `/api/v1/agents/${encodeURIComponent(id)}`,
      {
        method: 'PATCH',
        body: JSON.stringify(patch),
      },
    );
    return res.agent;
  },

  async revokeAgent(id: string): Promise<AgentSummary> {
    const res = await requestJson<{ agent: AgentSummary }>(
      `/api/v1/agents/${encodeURIComponent(id)}/revoke`,
      { method: 'POST' },
    );
    return res.agent;
  },

  async deleteAgent(id: string): Promise<void> {
    await requestJson(`/api/v1/agents/${encodeURIComponent(id)}`, {
      method: 'DELETE',
    });
  },

  async fetchMetrics(): Promise<LiveMetricsSnapshot> {
    return requestJson<LiveMetricsSnapshot>('/api/v1/metrics');
  },

  async fetchBenchHistory(): Promise<NetBenchHistoryResponse> {
    return requestJson<NetBenchHistoryResponse>('/api/v1/bench-net/history');
  },

  async runDoctor(peer?: string): Promise<DoctorReport> {
    const body = peer && peer.trim().length > 0 ? { peer: peer.trim() } : {};
    return requestJson<DoctorReport>('/api/v1/doctor', {
      method: 'POST',
      body: JSON.stringify(body),
    });
  },
};

export function subscribeLocalEvents(onEvent: (kind: string) => void): () => void {
  if (typeof EventSource === 'undefined') {
    return () => {};
  }
  const source = new EventSource('/api/v1/events', { withCredentials: true });
  const kinds = ['nodes_changed', 'config_changed', 'agents_changed', 'bench_completed', 'waiting'];
  const listeners = kinds.map((kind) => {
    const handler = () => onEvent(kind);
    source.addEventListener(kind, handler);
    return { kind, handler };
  });
  return () => {
    for (const { kind, handler } of listeners) {
      source.removeEventListener(kind, handler);
    }
    source.close();
  };
}
