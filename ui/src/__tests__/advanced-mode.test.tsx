import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App from '@/App';
import { setAppLanguage } from '@/i18n';
import { setCsrfToken, type AgentSummary, type ModelAliasRule } from '@/lib/api';

function jsonResp(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

describe('Advanced Mode flows (Stage 6)', () => {
  beforeEach(async () => {
    await setAppLanguage('es');
    setCsrfToken(null);
    vi.restoreAllMocks();
  });

  it('manages agents and recipes, custom fallback-chain aliases, network config, history, live metrics, and doctor', async () => {
    const user = userEvent.setup();

    let agents: AgentSummary[] = [];
    let aliases: ModelAliasRule[] = [];
    let networkCfg = {
      schema: 'speedia.router_config.v1',
      mode: 'both',
      openai_api_port: 4667,
      lan_port: 4668,
      web_panel_port: 4669,
      preset: 'balanced',
      preferred_node_id: null,
      advanced_mode: true,
      require_agent_key: true,
      preferred_lan_interface: null as string | null,
      mdns_enabled: true,
      hourly_net_bench: false,
      max_in_flight_per_worker: 1,
      max_queue_depth: 16,
      local_engines: {
        llama_server_port: 8080,
        ollama_port: 11434,
        read_desktop_metadata: true,
      },
      model_aliases: aliases,
    };

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input.toString();
      const method = (init?.method ?? 'GET').toUpperCase();

      if (url === '/api/v1/session') {
        return jsonResp({ authenticated: true, scope: 'administration', csrf_token: 'csrf-adv-1' });
      }
      if (url === '/api/v1/status') {
        return jsonResp({
          app_version: '0.1.0',
          network_version: '0.1.0',
          node_id: 'coord00000000001',
          display_name: 'Main PC',
          mode: 'both',
          preset: 'balanced',
          preferred_node_id: null,
          advanced_mode: true,
          openai_api_port: 4667,
          openai_api_addr: 'http://127.0.0.1:4667/v1',
          web_panel_port: 4669,
          lan_port: 4668,
          require_agent_key: true,
          mdns_enabled: networkCfg.mdns_enabled,
          hourly_net_bench: networkCfg.hourly_net_bench,
          queued_requests: 0,
          peers_fail_closed: false,
          agents_fail_closed: false,
          workers_count: 2,
          active_workers_count: 2,
        });
      }
      if (url === '/api/v1/nodes') {
        return jsonResp({
          nodes: [
            {
              node_id: 'coord00000000001',
              display_name: 'Main PC',
              is_local: true,
              connected: true,
              state: 'ready',
              in_flight: 0,
              queued: 0,
              rtt_ms: 0.1,
              requests_ok: 12,
              requests_err: 0,
              models: [
                {
                  id: 'qwen3-8b',
                  engine: 'llama_cpp',
                  supports_tools: true,
                  supports_embeddings: false,
                  loaded: true,
                },
              ],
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
              in_flight: 1,
              queued: 0,
              rtt_ms: 1.4,
              requests_ok: 8,
              requests_err: 1,
              models: [
                {
                  id: 'llama3.2-3b',
                  engine: 'ollama',
                  supports_tools: false,
                  supports_embeddings: true,
                  loaded: true,
                },
              ],
            },
          ],
        });
      }
      if (url === '/api/v1/config') {
        return jsonResp({
          config: { ...networkCfg, model_aliases: aliases },
          builtin_aliases: [
            { alias: 'auto', kind: 'preset' },
            { alias: 'speedia/fast', kind: 'fastest' },
            { alias: 'speedia/heavy', kind: 'heavy' },
          ],
          lan_interfaces: {
            preferred_interface: networkCfg.preferred_lan_interface,
            selected: [
              {
                name: 'Ethernet',
                ip: '192.168.1.10',
                selected: true,
                is_default_route: true,
                is_preferred: false,
                is_virtual: false,
                exclusion_reason: null,
              },
            ],
            excluded: [
              {
                name: 'vEthernet (WSL)',
                ip: '172.27.16.1',
                selected: false,
                is_default_route: false,
                is_preferred: false,
                is_virtual: true,
                exclusion_reason: 'virtual_adapter',
              },
            ],
          },
        });
      }
      if (url === '/api/v1/config/aliases' && method === 'POST') {
        const body = JSON.parse(String(init?.body)) as { model_aliases: ModelAliasRule[] };
        aliases = body.model_aliases;
        return jsonResp({ model_aliases: aliases });
      }
      if (url === '/api/v1/nodes/refresh' && method === 'POST') {
        return jsonResp({
          nodes: [
            {
              node_id: 'coord00000000001',
              display_name: 'Main PC',
              is_local: true,
              connected: true,
              state: 'ready',
              local_engine_hint: 'desktop_bridge_ready',
              in_flight: 0,
              queued: 0,
              rtt_ms: 0.1,
              requests_ok: 12,
              requests_err: 0,
              models: [
                {
                  id: 'qwen3-8b',
                  engine: 'llama_cpp',
                  supports_tools: true,
                  supports_embeddings: false,
                  loaded: true,
                },
              ],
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
              in_flight: 1,
              queued: 0,
              rtt_ms: 1.4,
              requests_ok: 8,
              requests_err: 1,
              models: [
                {
                  id: 'llama3.2-3b',
                  engine: 'ollama',
                  supports_tools: false,
                  supports_embeddings: true,
                  loaded: true,
                },
              ],
            },
          ],
        });
      }
      if (url === '/api/v1/config/network' && method === 'POST') {
        const body = JSON.parse(String(init?.body)) as typeof networkCfg;
        networkCfg = { ...networkCfg, ...body };
        return jsonResp({
          config: { ...networkCfg, model_aliases: aliases },
          lan_interfaces: {
            preferred_interface: networkCfg.preferred_lan_interface,
            selected: [
              {
                name: 'Ethernet',
                ip: '192.168.1.10',
                selected: true,
                is_default_route: true,
                is_preferred: networkCfg.preferred_lan_interface === 'Ethernet',
                is_virtual: false,
                exclusion_reason: null,
              },
            ],
            excluded: [],
          },
        });
      }
      if (url === '/api/v1/agents' && method === 'GET') {
        return jsonResp({ agents });
      }
      if (url === '/api/v1/agents' && method === 'POST') {
        const body = JSON.parse(String(init?.body)) as {
          id: string;
          label?: string;
          pinned_model?: string;
          max_tokens_cap?: number;
        };
        const created: AgentSummary = {
          id: body.id,
          label: body.label ?? body.id,
          key_prefix: `spdr-${body.id}-a1b2`,
          status: 'active',
          pinned_model: body.pinned_model ?? null,
          max_tokens_cap: body.max_tokens_cap ?? null,
          requests_total: 0,
          requests_err: 0,
          created_at_unix_ms: 1766800000000,
          last_seen_unix_ms: null,
        };
        agents = [...agents, created];
        return jsonResp({ agent: created, api_key: `spdr-${body.id}-0123456789abcdef0123456789abcdef` }, 201);
      }
      if (url.startsWith('/api/v1/agents/') && method === 'PATCH') {
        const id = decodeURIComponent(url.replace('/api/v1/agents/', ''));
        const body = JSON.parse(String(init?.body)) as {
          label?: string;
          pinned_model?: string | null;
          max_tokens_cap?: number | null;
        };
        agents = agents.map((a) => (a.id === id ? { ...a, ...body } : a));
        return jsonResp({ agent: agents.find((a) => a.id === id) });
      }
      if (url.endsWith('/revoke') && url.startsWith('/api/v1/agents/') && method === 'POST') {
        const id = decodeURIComponent(url.replace('/api/v1/agents/', '').replace('/revoke', ''));
        agents = agents.map((a) => (a.id === id ? { ...a, status: 'revoked' } : a));
        return jsonResp({ agent: agents.find((a) => a.id === id) });
      }
      if (url.startsWith('/api/v1/agents/') && method === 'DELETE') {
        const id = decodeURIComponent(url.replace('/api/v1/agents/', ''));
        agents = agents.filter((a) => a.id !== id);
        return jsonResp({ agent: { id } });
      }
      if (url === '/api/v1/metrics') {
        return jsonResp({
          captured_at_unix_ms: 1766800005000,
          queued_requests: 1,
          nodes: [
            {
              node_id: 'workr00000000002',
              display_name: 'GPU Desktop',
              is_local: false,
              state: 'ready',
              rtt_ms: 1.4,
              rtt_passive_ms: 1.2,
              ttft_ms: 145.5,
              tokens_per_sec: 42.5,
              in_flight: 1,
              queued: 1,
              requests_ok: 8,
              requests_err: 1,
              last_waiting: {
                request_id: 'req-4',
                reason: 'queued',
                node_id: 'workr00000000002',
                queue_position: 1,
                elapsed_ms: 120,
              },
            },
          ],
          agents: [
            {
              agent_id: 'opencode',
              label: 'OpenCode IDE',
              requests_total: 5,
              requests_err: 0,
              last_seen_unix_ms: 1766800004000,
            },
          ],
          recent_activity: [
            {
              timestamp_unix_ms: 1766800004000,
              agent_id: 'opencode',
              node_id: 'workr00000000002',
              model: 'qwen3-8b',
              ttft_ms: 140.0,
              tokens_per_sec: 43.2,
              status: 'ok',
            },
          ],
        });
      }
      if (url === '/api/v1/bench-net/history') {
        return jsonResp({
          read_only: false,
          read_only_notice: null,
          nodes: [
            {
              node_id: 'workr00000000002',
              samples: [
                {
                  measured_at_unix_ms: 1766800000000,
                  rtt_p50_ms: 0.9,
                  rtt_p95_ms: 1.7,
                  jitter_ms: 0.3,
                  bandwidth_mbps: 930,
                  verdict: 'green',
                  reason: 'optimal_lan',
                  phase2_eligible: true,
                },
              ],
            },
          ],
        });
      }
      if (url === '/api/v1/doctor' && method === 'POST') {
        return jsonResp({
          network_version: '0.1.0',
          mdns_enabled: true,
          desktop_detected: true,
          desktop_hw_profile_loaded: true,
          desktop_warnings: [],
          engines: [
            {
              engine: 'llama_cpp',
              host: '127.0.0.1',
              port: 8080,
              port_source: 'desktop',
              status: 'ok',
              state: 'ready',
              models_count: 1,
              model_ids: ['qwen3-8b'],
            },
            {
              engine: 'ollama',
              host: '127.0.0.1',
              port: 11434,
              port_source: 'default',
              status: 'warning',
              state: 'offline',
              models_count: 0,
              model_ids: [],
            },
          ],
          lan_interfaces: { preferred_interface: null, selected: [], excluded: [] },
          peer_check: {
            target: '192.168.1.40:4668',
            status: 'ok',
            reachable: true,
            connect_ms: 3,
            detail: 'TCP connection succeeded.',
            firewall_hint: null,
          },
          recommendations: ['Ensure private network firewall rules stay enabled.'],
        });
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

    // 1. Built-in aliases visible; create a custom fallback-chain alias.
    expect(await screen.findByText('speedia/fast')).toBeInTheDocument();
    expect(screen.getByText('speedia/heavy')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Nuevo alias' }));
    const aliasDialog = await screen.findByRole('dialog');
    await user.type(within(aliasDialog).getByLabelText('Nombre del alias'), 'mi-codigo');
    await user.click(within(aliasDialog).getByRole('button', { name: 'Añadir destino' }));
    const modelInputs = within(aliasDialog).getAllByLabelText('Modelo');
    await user.clear(modelInputs[0]);
    await user.type(modelInputs[0], 'qwen3-8b');
    await user.clear(modelInputs[1]);
    await user.type(modelInputs[1], 'llama3.2-3b');
    await user.click(within(aliasDialog).getByRole('button', { name: 'Guardar alias' }));
    expect(await screen.findByText('mi-codigo')).toBeInTheDocument();
    expect(screen.getByText('Soporta tools')).toBeInTheDocument();

    // 2. Create agent key with max_tokens cap and view one-time secret.
    await user.click(screen.getByRole('button', { name: 'Añadir App / Agente' }));
    const createDialog = await screen.findByRole('dialog');
    await user.type(within(createDialog).getByLabelText('Identificador (slug)'), 'opencode');
    await user.type(within(createDialog).getByLabelText('Nombre visible'), 'OpenCode IDE');
    await user.click(within(createDialog).getByRole('button', { name: 'Crear clave' }));
    expect(
      await screen.findByText('spdr-opencode-0123456789abcdef0123456789abcdef'),
    ).toBeInTheDocument();

    // 3. Copyable recipes across OpenCode, Continue, and Open WebUI.
    await user.click(screen.getByRole('button', { name: 'Copiar configuración' }));
    const recipeDialog = await screen.findByRole('dialog');
    expect(within(recipeDialog).getByText(/"output": 1024/)).toBeInTheDocument();
    await user.click(within(recipeDialog).getByRole('button', { name: 'VS Code + Continue' }));
    expect(within(recipeDialog).getByText(/maxTokens: 1024/)).toBeInTheDocument();
    await user.click(within(recipeDialog).getByRole('button', { name: 'Open WebUI' }));
    expect(within(recipeDialog).getByText(/OPENAI_API_BASE_URL=http:\/\/127\.0\.0\.1:4667\/v1/)).toBeInTheDocument();
    await user.click(within(recipeDialog).getByRole('button', { name: 'Copiar receta' }));
    await waitFor(() => expect(writeText).toHaveBeenCalled());
    await user.click(within(recipeDialog).getAllByRole('button', { name: 'Cerrar' })[0]);

    // 4. Revoke & delete agent with confirmation.
    const agentsFrame = document.getElementById('advanced-agents')!;
    await user.click(within(agentsFrame).getByRole('button', { name: 'Revocar' }));
    const revokeDialog = await screen.findByRole('dialog');
    await user.click(within(revokeDialog).getByRole('button', { name: 'Revocar' }));
    expect(await within(agentsFrame).findByText('Revocada')).toBeInTheDocument();

    await user.click(within(agentsFrame).getByRole('button', { name: 'Borrar' }));
    const deleteDialog = await screen.findByRole('dialog');
    await user.click(within(deleteDialog).getByRole('button', { name: 'Borrar' }));
    expect(await within(agentsFrame).findByText('Aún no hay claves de aplicaciones creadas.')).toBeInTheDocument();

    // 5. Load control, LAN interface, portable desktop_config_dir, refresh inventory, hourly bench toggle & history table.
    const netFrame = document.getElementById('advanced-network')!;
    expect(within(netFrame).getByText('930 Mbps')).toBeInTheDocument();
    expect(within(netFrame).getByText(/vEthernet \(WSL\)/)).toBeInTheDocument();
    const desktopDirInput = within(netFrame).getByLabelText(/SpeedIA Desktop Portable/i);
    await user.type(desktopDirInput, 'C:\\SpeedIA\\data\\config');
    const hourlySwitch = within(netFrame).getByRole('switch', {
      name: 'Medición automática de red cada hora',
    });
    expect(hourlySwitch).toHaveAttribute('aria-checked', 'false');
    await user.click(hourlySwitch);
    await user.click(within(netFrame).getByRole('button', { name: 'Guardar ajustes' }));
    expect(await within(netFrame).findByText('Ajustes de red y colas guardados.')).toBeInTheDocument();
    expect(fetchMock).toHaveBeenCalledWith(
      '/api/v1/config/network',
      expect.objectContaining({
        method: 'POST',
        body: expect.stringContaining('"desktop_config_dir":"C:\\\\SpeedIA\\\\data\\\\config"'),
      }),
    );
    await user.click(within(netFrame).getByRole('button', { name: 'Refrescar inventario' }));
    expect(await within(netFrame).findByText('Inventario de nodos actualizado.')).toBeInTheDocument();
    expect(await screen.findByText('Enlazado con SpeedIA Desktop')).toBeInTheDocument();

    // 6. Live observability table.
    const obsFrame = document.getElementById('advanced-observability')!;
    expect(within(obsFrame).getByText('145,5 ms')).toBeInTheDocument();
    expect(within(obsFrame).getByText('42,5 tok/s')).toBeInTheDocument();
    expect(within(obsFrame).getByText('En cola')).toBeInTheDocument();

    // 7. Doctor diagnostics.
    const docFrame = document.getElementById('advanced-doctor')!;
    await user.click(within(docFrame).getByRole('button', { name: 'GPU Desktop' }));
    await user.click(within(docFrame).getByRole('button', { name: 'Ejecutar diagnóstico' }));
    expect(await within(docFrame).findByText('Alcanzable')).toBeInTheDocument();
    expect(within(docFrame).getByText(/llama-server \(127\.0\.0\.1:8080\)/)).toBeInTheDocument();

    // Zero inline style attributes anywhere in Advanced Mode.
    expect(container.querySelectorAll('[style]').length).toBe(0);
  });
});
