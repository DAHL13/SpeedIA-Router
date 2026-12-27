export type RoutingPreset = 'balanced' | 'fastest' | 'preferred_node';
export type NodeRuntimeState = 'ready' | 'loading' | 'paused' | 'degraded' | 'offline';
export type PeerStatus = 'active' | 'paused' | 'revoked';
export type NetVerdict = 'green' | 'yellow' | 'red';
export type EngineKind = 'llama_cpp' | 'ollama';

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
  queued_requests: number;
  peers_fail_closed: boolean;
  agents_fail_closed: boolean;
  workers_count: number;
  active_workers_count: number;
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
};

export function subscribeLocalEvents(onEvent: (kind: string) => void): () => void {
  if (typeof EventSource === 'undefined') {
    return () => {};
  }
  const source = new EventSource('/api/v1/events', { withCredentials: true });
  const kinds = ['nodes_changed', 'config_changed', 'bench_completed', 'waiting'];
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
