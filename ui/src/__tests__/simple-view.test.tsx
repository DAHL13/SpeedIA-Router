import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App from '@/App';
import { setAppLanguage } from '@/i18n';
import { setCsrfToken } from '@/lib/api';

const baseStatus = {
  app_version: '0.1.0',
  network_version: '0.1.0',
  node_id: 'coord00000000001',
  display_name: 'Main PC',
  mode: 'both',
  preset: 'balanced',
  preferred_node_id: null,
  advanced_mode: false,
  openai_api_port: 4667,
  openai_api_addr: 'http://127.0.0.1:4667/v1',
  web_panel_port: 4669,
  lan_port: 4668,
  require_agent_key: true,
  mdns_enabled: true,
  hourly_net_bench: false,
  queued_requests: 0,
  peers_fail_closed: false,
  agents_fail_closed: false,
  workers_count: 2,
  active_workers_count: 2,
};

const baseNodes = [
  {
    node_id: 'coord00000000001',
    display_name: 'Main PC',
    is_local: true,
    connected: true,
    state: 'ready',
    in_flight: 0,
    queued: 0,
    rtt_ms: 0.1,
    requests_ok: 4,
    requests_err: 0,
    models: [{ id: 'qwen3-8b', engine: 'llama_cpp', supports_tools: true, supports_embeddings: false, loaded: true }],
  },
  {
    node_id: 'workr00000000002',
    display_name: 'GPU Desktop',
    is_local: false,
    connected: true,
    state: 'ready',
    peer_status: 'active',
    role: 'worker',
    last_lan_addr: '192.168.1.40:4668',
    in_flight: 0,
    queued: 0,
    rtt_ms: 1.4,
    requests_ok: 9,
    requests_err: 0,
    last_bench: {
      measured_at_unix_ms: 1000,
      rtt_p50_ms: 0.8,
      rtt_p95_ms: 1.5,
      jitter_ms: 0.3,
      bandwidth_mbps: 940,
      verdict: 'green',
      reason: 'optimal_lan',
      phase2_eligible: true,
    },
    models: [{ id: 'llama3.2-3b', engine: 'ollama', supports_tools: false, supports_embeddings: true, loaded: true }],
  },
];

function jsonResp(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

describe('Simple View (Stage 5)', () => {
  beforeEach(async () => {
    await setAppLanguage('es');
    setCsrfToken(null);
    vi.restoreAllMocks();
  });

  it('renders Simple View, copies endpoint, switches presets, pauses/resumes, runs pairing and bench with zero inline styles', async () => {
    const user = userEvent.setup();
    let statusState: Omit<typeof baseStatus, 'preferred_node_id'> & { preferred_node_id: string | null } = { ...baseStatus };
    let nodesState = baseNodes.map((n) => ({ ...n }));
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input.toString();
      const method = (init?.method ?? 'GET').toUpperCase();

      if (url === '/api/v1/session') {
        return jsonResp({ authenticated: true, scope: 'administration', csrf_token: 'csrf-test-1' });
      }
      if (url === '/api/v1/status') {
        return jsonResp(statusState);
      }
      if (url === '/api/v1/nodes') {
        return jsonResp({ nodes: nodesState });
      }
      if (url === '/api/v1/config/preset' && method === 'POST') {
        const body = JSON.parse(String(init?.body)) as { preset: string; preferred_node_id: string | null };
        statusState = { ...statusState, preset: body.preset, preferred_node_id: body.preferred_node_id };
        return jsonResp({
          preset: statusState.preset,
          preferred_node_id: statusState.preferred_node_id,
          advanced_mode: statusState.advanced_mode,
        });
      }
      if (url === '/api/v1/config/advanced-mode' && method === 'POST') {
        const body = JSON.parse(String(init?.body)) as { advanced_mode: boolean };
        statusState = { ...statusState, advanced_mode: body.advanced_mode };
        return jsonResp({ advanced_mode: statusState.advanced_mode });
      }
      if (url === '/api/v1/nodes/workr00000000002/pause' && method === 'POST') {
        nodesState = nodesState.map((n) =>
          n.node_id === 'workr00000000002' ? { ...n, state: 'paused' } : n,
        );
        return jsonResp({ node_id: 'workr00000000002', state: 'paused' });
      }
      if (url === '/api/v1/nodes/workr00000000002/resume' && method === 'POST') {
        nodesState = nodesState.map((n) =>
          n.node_id === 'workr00000000002' ? { ...n, state: 'ready' } : n,
        );
        return jsonResp({ node_id: 'workr00000000002', state: 'ready' });
      }
      if (url === '/api/v1/pairing/start' && method === 'POST') {
        return jsonResp({
          mdns_enabled: true,
          discovered: [
            {
              node_id: 'workr00000000003',
              display_name: 'Mini Linux',
              addrs: ['192.168.1.50:4668'],
              network_version: '0.1.0',
              role: 'worker',
              compatible_network_version: true,
              requires_pairing: true,
            },
          ],
          firewall_port: 4668,
          firewall_hint_en: 'Allow TCP 4668 on Private Networks only.',
          firewall_hint_es: 'Permite TCP 4668 solo en Red Privada.',
        });
      }
      if (url === '/api/v1/pairing/join' && method === 'POST') {
        return jsonResp({
          status: 'awaiting_sas',
          pairing_session_id: 'sess-123',
          sas_code: 'A1B2-C3D4',
          peer_node_id: 'workr00000000003',
          peer_display_name: 'Mini Linux',
          peer_addr: '192.168.1.50:4668',
        });
      }
      if (url === '/api/v1/pairing/confirm' && method === 'POST') {
        return jsonResp({
          status: 'paired',
          peer: { node_id: 'workr00000000003', display_name: 'Mini Linux' },
        });
      }
      if (url === '/api/v1/bench-net/run' && method === 'POST') {
        return jsonResp({
          results: [
            {
              node_id: 'workr00000000002',
              display_name: 'GPU Desktop',
              probes_sent: 20,
              probes_lost: 0,
              bytes_transferred: 1000000,
              sample: {
                measured_at_unix_ms: 2000,
                rtt_p50_ms: 1.2,
                rtt_p95_ms: 2.1,
                jitter_ms: 0.4,
                bandwidth_mbps: 920,
                verdict: 'green',
                reason: 'optimal_lan',
                phase2_eligible: true,
              },
              explanation: {
                i18n_key: 'net_bench.reason.optimal_lan',
                summary_en: 'Optimal LAN.',
                action_en: 'Ready for Mode A.',
                summary_es: 'Red óptima.',
                action_es: 'Lista para Modo A.',
              },
            },
          ],
        });
      }
      if (url === '/api/v1/config') {
        return jsonResp({
          config: {
            schema: 'speedia.router_config.v1',
            mode: 'both',
            openai_api_port: 4667,
            lan_port: 4668,
            web_panel_port: 4669,
            preset: statusState.preset,
            preferred_node_id: statusState.preferred_node_id,
            advanced_mode: statusState.advanced_mode,
            require_agent_key: true,
            preferred_lan_interface: null,
            mdns_enabled: true,
            hourly_net_bench: false,
            max_in_flight_per_worker: 1,
            max_queue_depth: 16,
            local_engines: { llama_server_port: 8080, ollama_port: 11434, read_desktop_metadata: true },
            model_aliases: [],
          },
          builtin_aliases: [
            { alias: 'auto', kind: 'preset' },
            { alias: 'speedia/fast', kind: 'fastest' },
            { alias: 'speedia/heavy', kind: 'heavy' },
          ],
          lan_interfaces: { preferred_interface: null, selected: [], excluded: [] },
        });
      }
      if (url === '/api/v1/agents' && method === 'GET') {
        return jsonResp({ agents: [] });
      }
      if (url === '/api/v1/metrics') {
        return jsonResp({
          captured_at_unix_ms: 2000,
          queued_requests: 0,
          nodes: [],
          agents: [],
          recent_activity: [],
        });
      }
      if (url === '/api/v1/bench-net/history') {
        return jsonResp({ read_only: false, read_only_notice: null, nodes: [] });
      }
      return jsonResp({ error: { code: 'not_found', message: url } }, 404);
    });
    vi.stubGlobal('fetch', fetchMock);

    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    });

    const { container } = render(<App />);

    // Local endpoint visible & copy feedback.
    expect(await screen.findByText('http://127.0.0.1:4667/v1')).toBeInTheDocument();
    const copyBtn = screen.getByRole('button', { name: 'Copiar dirección' });
    await user.click(copyBtn);
    await waitFor(() => expect(copyBtn).toHaveAttribute('data-copy-state', 'copied'));
    expect(writeText).toHaveBeenCalledWith('http://127.0.0.1:4667/v1');

    // Preset switching including preferred node selector.
    await user.click(screen.getByRole('button', { name: 'Máxima velocidad' }));
    await user.click(screen.getByRole('button', { name: 'Nodo preferido + respaldo' }));
    expect(await screen.findByLabelText('PC preferida')).toBeInTheDocument();

    // Pause and resume remote node.
    const gpuCard = screen.getByRole('heading', { name: 'GPU Desktop' }).closest('article')!;
    await user.click(within(gpuCard).getByRole('button', { name: 'Pausar nodo' }));
    expect(await within(gpuCard).findByRole('button', { name: 'Reanudar' })).toBeInTheDocument();
    await user.click(within(gpuCard).getByRole('button', { name: 'Reanudar' }));
    expect(await within(gpuCard).findByRole('button', { name: 'Pausar nodo' })).toBeInTheDocument();

    // Network benchmark verdict.
    await user.click(screen.getByRole('button', { name: 'Medir mi red' }));
    expect(await screen.findByText('920 Mbps')).toBeInTheDocument();
    expect(screen.getByText('Red óptima.')).toBeInTheDocument();

    // Add PC dialog: mDNS discovered device + Windows Firewall guide + Flow A SAS confirm.
    await user.click(screen.getByRole('button', { name: 'Añadir otra PC' }));
    const dialog = await screen.findByRole('dialog');
    expect(within(dialog).getByText(/Firewall de Windows/i)).toBeInTheDocument();
    await user.click(await within(dialog).findByRole('button', { name: /Mini Linux/i }));
    await user.type(within(dialog).getByLabelText('Código de 8 caracteres'), 'K7P4-M9X2');
    await user.click(within(dialog).getByRole('button', { name: 'Iniciar emparejamiento' }));
    expect(await within(dialog).findByText('A1B2-C3D4')).toBeInTheDocument();
    await user.click(within(dialog).getByRole('button', { name: 'Sí coincide, vincular' }));
    expect(await screen.findByText(/Mini Linux emparejado correctamente/i)).toBeInTheDocument();

    // Advanced mode switch saves preference and displays full Advanced Mode section.
    const advSwitch = screen.getByRole('switch', { name: 'Modo Avanzado' });
    expect(advSwitch).toHaveAttribute('aria-checked', 'false');
    await user.click(advSwitch);
    expect(await screen.findByRole('heading', { name: 'Controles avanzados' })).toBeInTheDocument();

    // Zero inline style attributes anywhere in the rendered DOM.
    expect(container.querySelectorAll('[style]').length).toBe(0);

    // Language toggle switches to English cleanly.
    await user.click(screen.getByRole('button', { name: 'EN' }));
    expect(await screen.findByText('Single local endpoint')).toBeInTheDocument();
    expect(document.documentElement.lang).toBe('en');
  });

  it('renders clear local engine hints for standby, auth required, and Desktop bridge ready', async () => {
    const user = userEvent.setup();
    let localNode = {
      node_id: 'coord00000000001',
      display_name: 'Main PC',
      is_local: true,
      connected: true,
      state: 'degraded',
      local_engine_hint: 'no_engine_running',
      in_flight: 0,
      queued: 0,
      rtt_ms: 0.1,
      requests_ok: 0,
      requests_err: 0,
      models: [] as Array<{
        id: string;
        engine: string;
        supports_tools: boolean;
        supports_embeddings: boolean;
        loaded: boolean;
      }>,
    };

    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = typeof input === 'string' ? input : input.toString();
        if (url === '/api/v1/session') {
          return jsonResp({ authenticated: true, scope: 'administration', csrf_token: 'csrf-hint' });
        }
        if (url === '/api/v1/status') {
          return jsonResp(baseStatus);
        }
        if (url === '/api/v1/nodes') {
          return jsonResp({ nodes: [localNode] });
        }
        return jsonResp({}, 200);
      }),
    );

    const { unmount: unmount1 } = render(<App />);
    const mainCard = (await screen.findByRole('heading', { name: 'Main PC' })).closest('article')!;
    expect(within(mainCard).getByText('En espera')).toBeInTheDocument();
    expect(within(mainCard).queryByText('Degradado')).not.toBeInTheDocument();
    expect(within(mainCard).getByText(/Abre SpeedIA Desktop y pulsa Lanzar/i)).toBeInTheDocument();

    // Verify English parity for standby.
    await user.click(screen.getByRole('button', { name: 'EN' }));
    expect(await within(mainCard).findByText('Standby')).toBeInTheDocument();
    expect(within(mainCard).getByText(/Open SpeedIA Desktop and click Launch/i)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'ES' }));
    unmount1();

    // Switch to desktop_auth_required.
    localNode = { ...localNode, state: 'degraded', local_engine_hint: 'desktop_auth_required', models: [] };
    const { unmount: unmount2 } = render(<App />);
    const authCard = (await screen.findByRole('heading', { name: 'Main PC' })).closest('article')!;
    expect(within(authCard).getByText('Requiere enlace')).toBeInTheDocument();
    expect(within(authCard).getByText(/Permitir enlace con SpeedIA Router/i)).toBeInTheDocument();
    unmount2();

    // Switch to desktop_bridge_ready.
    localNode = {
      ...localNode,
      state: 'ready',
      local_engine_hint: 'desktop_bridge_ready',
      models: [{ id: 'qwen3-8b', engine: 'llama_cpp', supports_tools: true, supports_embeddings: false, loaded: true }],
    };
    const { container } = render(<App />);
    const readyCard = (await screen.findByRole('heading', { name: 'Main PC' })).closest('article')!;
    expect(within(readyCard).getByText('Listo')).toBeInTheDocument();
    expect(within(readyCard).getByText('Enlazado con SpeedIA Desktop')).toBeInTheDocument();
    expect(within(readyCard).getByText('qwen3-8b')).toBeInTheDocument();
    expect(container.querySelectorAll('[style]').length).toBe(0);
  });
});
