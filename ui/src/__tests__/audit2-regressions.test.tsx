import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import axe from 'axe-core';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { AddPcDialog } from '@/components/AddPcDialog';
import App from '@/App';
import { setAppLanguage } from '@/i18n';
import { setCsrfToken } from '@/lib/api';
import { generateAgentRecipe } from '@/lib/recipes';

function jsonResp(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

describe('Audit 2 regressions (Stage 6A: R2, R4, R6, O3, O4)', () => {
  beforeEach(async () => {
    await setAppLanguage('es');
    setCsrfToken(null);
    vi.restoreAllMocks();
  });

  it('R6: escapes quotes, backslashes, single quotes, and strips CRLF in copyable recipes', () => {
    const nastyModel = 'evil"model\\name\'1\r\nINJECTED=1';
    const nastyKey = "spdr-key'test\r\nX-Evil: 1";
    const nastyEndpoint = 'http://127.0.0.1:4667/v1\r\nEXTRA=1';

    const generic = generateAgentRecipe('generic', {
      endpointUrl: nastyEndpoint,
      apiKey: nastyKey,
      model: nastyModel,
      maxTokens: 512,
    });
    const match = generic.content.match(/-d '((?:[^']|'\\'')*)'/);
    expect(match).not.toBeNull();
    const unescapedShellJson = match![1].replace(/'\\''/g, "'");
    const parsed = JSON.parse(unescapedShellJson) as { model: string; max_tokens: number };
    expect(parsed.model).toBe('evil"model\\name\'1INJECTED=1');
    expect(parsed.max_tokens).toBe(512);
    expect(generic.content).not.toContain('INJECTED=1\n');

    const openWebUi = generateAgentRecipe('open_webui', {
      endpointUrl: nastyEndpoint,
      apiKey: nastyKey,
      model: nastyModel,
      maxTokens: 1024,
    });
    const lines = openWebUi.content.split('\n');
    expect(lines).toHaveLength(5);
    expect(openWebUi.content).not.toContain('\r');

    const cont = generateAgentRecipe('continue', {
      endpointUrl: nastyEndpoint,
      apiKey: nastyKey,
      model: nastyModel,
      maxTokens: 1024,
    });
    expect(cont.content).not.toContain('\r');
    expect(cont.content).toContain("model: 'evil\"model\\name''1INJECTED=1'");
  });

  it('R2: cancels pending SAS confirmation on Escape close and unmount, but not after approving', async () => {
    const user = userEvent.setup();
    const confirmCalls: Array<{ pairing_session_id: string; approved: boolean }> = [];

    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === 'string' ? input : input.toString();
        if (url === '/api/v1/pairing/start') {
          return jsonResp({
            mdns_enabled: true,
            discovered: [],
            firewall_port: 4668,
            firewall_hint_en: 'Allow TCP 4668',
            firewall_hint_es: 'Permite TCP 4668',
          });
        }
        if (url === '/api/v1/pairing/join') {
          return jsonResp({
            status: 'awaiting_sas',
            pairing_session_id: 'sas-cancel-1',
            sas_code: 'DEADBEEF',
            peer_display_name: 'Mini PC',
            peer_addr: '192.168.1.90:4668',
          });
        }
        if (url === '/api/v1/pairing/confirm') {
          const parsed = JSON.parse(String(init?.body)) as {
            pairing_session_id: string;
            approved: boolean;
          };
          confirmCalls.push(parsed);
          return jsonResp({
            status: parsed.approved ? 'paired' : 'rejected',
            peer: parsed.approved ? { node_id: 'workr01', display_name: 'Mini PC' } : undefined,
          });
        }
        return jsonResp({}, 200);
      }),
    );

    const onClose = vi.fn();
    const { rerender, unmount } = render(
      <AddPcDialog open lanPort={4668} onClose={onClose} onPaired={vi.fn()} />,
    );

    await user.type(await screen.findByLabelText(/IP:puerto/i), '192.168.1.90:4668');
    await user.type(screen.getByLabelText(/Código de 8 caracteres/i), 'K7P4-M9X2');
    await user.click(screen.getByRole('button', { name: 'Iniciar emparejamiento' }));
    expect(await screen.findByText('DEADBEEF')).toBeInTheDocument();

    // Closing via Escape must send approved: false.
    await user.keyboard('{Escape}');
    await waitFor(() =>
      expect(confirmCalls).toEqual([{ pairing_session_id: 'sas-cancel-1', approved: false }]),
    );

    // Unmounting while SAS is pending must also send approved: false.
    confirmCalls.length = 0;
    rerender(<AddPcDialog open lanPort={4668} onClose={onClose} onPaired={vi.fn()} />);
    await user.type(await screen.findByLabelText(/IP:puerto/i), '192.168.1.90:4668');
    await user.type(screen.getByLabelText(/Código de 8 caracteres/i), 'K7P4-M9X2');
    await user.click(screen.getByRole('button', { name: 'Iniciar emparejamiento' }));
    expect(await screen.findByText('DEADBEEF')).toBeInTheDocument();
    unmount();
    await waitFor(() =>
      expect(confirmCalls).toEqual([{ pairing_session_id: 'sas-cancel-1', approved: false }]),
    );

    // Approving must NOT trigger a trailing approved: false call.
    confirmCalls.length = 0;
    const approveRender = render(
      <AddPcDialog open lanPort={4668} onClose={onClose} onPaired={vi.fn()} />,
    );
    await user.type(await screen.findByLabelText(/IP:puerto/i), '192.168.1.90:4668');
    await user.type(screen.getByLabelText(/Código de 8 caracteres/i), 'K7P4-M9X2');
    await user.click(screen.getByRole('button', { name: 'Iniciar emparejamiento' }));
    expect(await screen.findByText('DEADBEEF')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Sí coincide, vincular' }));
    await waitFor(() =>
      expect(confirmCalls).toEqual([{ pairing_session_id: 'sas-cancel-1', approved: true }]),
    );
    approveRender.unmount();
    expect(confirmCalls).toHaveLength(1);
  });

  it('O3, R4, and O4: shows errors on failed revoke/delete, restart warning, skipped_busy badge, and 0 axe violations', async () => {
    const user = userEvent.setup();

    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === 'string' ? input : input.toString();
        const method = (init?.method ?? 'GET').toUpperCase();

        if (url === '/api/v1/session') {
          return jsonResp({ authenticated: true, scope: 'administration', csrf_token: 'csrf-a2' });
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
            mdns_enabled: false,
            hourly_net_bench: false,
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
                rtt_ms: 1.2,
                requests_ok: 5,
                requests_err: 0,
                last_bench: {
                  measured_at_unix_ms: 1766800000000,
                  rtt_p50_ms: 0,
                  rtt_p95_ms: 0,
                  jitter_ms: 0,
                  bandwidth_mbps: 0,
                  verdict: 'yellow',
                  reason: 'skipped_busy',
                  phase2_eligible: false,
                },
                models: [],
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
              preset: 'balanced',
              preferred_node_id: null,
              advanced_mode: true,
              require_agent_key: true,
              preferred_lan_interface: null,
              mdns_enabled: false,
              hourly_net_bench: false,
              max_in_flight_per_worker: 1,
              max_queue_depth: 16,
              local_engines: { llama_server_port: 8080, ollama_port: 11434, read_desktop_metadata: true },
              model_aliases: [
                { alias: 'coding', fallback_chain: [{ node_id: null, model: 'qwen3-8b' }] },
              ],
            },
            builtin_aliases: [{ alias: 'auto', kind: 'preset' }],
            lan_interfaces: { preferred_interface: null, selected: [], excluded: [] },
          });
        }
        if (url === '/api/v1/config/aliases' && method === 'POST') {
          return jsonResp({ error: { code: 'conflict', message: 'Alias store locked' } }, 409);
        }
        if (url === '/api/v1/config/network' && method === 'POST') {
          return jsonResp({
            config: {
              schema: 'speedia.router_config.v1',
              mode: 'both',
              openai_api_port: 4667,
              lan_port: 4668,
              web_panel_port: 4669,
              preset: 'balanced',
              preferred_node_id: null,
              advanced_mode: true,
              require_agent_key: true,
              preferred_lan_interface: null,
              mdns_enabled: true,
              hourly_net_bench: false,
              max_in_flight_per_worker: 1,
              max_queue_depth: 16,
              local_engines: { llama_server_port: 8080, ollama_port: 11434, read_desktop_metadata: true },
              model_aliases: [],
            },
            lan_interfaces: { preferred_interface: null, selected: [], excluded: [] },
            restart_required: true,
          });
        }
        if (url === '/api/v1/agents' && method === 'GET') {
          return jsonResp({
            agents: [
              {
                id: 'opencode',
                label: 'OpenCode IDE',
                key_prefix: 'spdr-opencode-a1b2',
                status: 'active',
                pinned_model: null,
                max_tokens_cap: 1024,
                requests_total: 1,
                requests_err: 0,
                created_at_unix_ms: 1766800000000,
              },
            ],
          });
        }
        if (url === '/api/v1/agents/opencode/revoke' && method === 'POST') {
          return jsonResp({ error: { code: 'fail', message: 'Revoke failed cleanly' } }, 500);
        }
        if (url === '/api/v1/agents/opencode' && method === 'DELETE') {
          return jsonResp({ error: { code: 'fail', message: 'Delete failed cleanly' } }, 500);
        }
        if (url === '/api/v1/metrics') {
          return jsonResp({
            captured_at_unix_ms: 1766800005000,
            queued_requests: 0,
            nodes: [],
            agents: [],
            recent_activity: [],
          });
        }
        if (url === '/api/v1/bench-net/history') {
          return jsonResp({ read_only: false, read_only_notice: null, nodes: [] });
        }
        return jsonResp({}, 200);
      }),
    );

    const { container } = render(<App />);

    // O4: skipped_busy badge in Spanish & English.
    expect(await screen.findByText('Prueba omitida · Inferencia activa')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'EN' }));
    expect(await screen.findByText('Bench skipped · Active inference')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'ES' }));
    expect(await screen.findByText('Prueba omitida · Inferencia activa')).toBeInTheDocument();

    // O3: Failed revoke agent keeps dialog open with alert.
    const agentsFrame = document.getElementById('advanced-agents')!;
    await user.click(within(agentsFrame).getByRole('button', { name: 'Revocar' }));
    const revokeDialog = await screen.findByRole('dialog');
    await user.click(within(revokeDialog).getByRole('button', { name: 'Revocar' }));
    expect(await within(revokeDialog).findByRole('alert')).toHaveTextContent('Revoke failed cleanly');
    await user.keyboard('{Escape}');

    // O3: Failed delete agent keeps dialog open with alert.
    await user.click(within(agentsFrame).getByRole('button', { name: 'Borrar' }));
    const delDialog = await screen.findByRole('dialog');
    await user.click(within(delDialog).getByRole('button', { name: 'Borrar' }));
    expect(await within(delDialog).findByRole('alert')).toHaveTextContent('Delete failed cleanly');
    await user.keyboard('{Escape}');

    // O3: Failed alias delete keeps dialog open with alert.
    const aliasesFrame = document.getElementById('advanced-aliases')!;
    await user.click(within(aliasesFrame).getByRole('button', { name: 'Borrar' }));
    const delAliasDialog = await screen.findByRole('dialog');
    await user.click(within(delAliasDialog).getByRole('button', { name: 'Borrar' }));
    expect(await within(delAliasDialog).findByRole('alert')).toHaveTextContent('Alias store locked');
    await user.keyboard('{Escape}');

    // R4: restart_required warning shown after saving network config.
    const netFrame = document.getElementById('advanced-network')!;
    await user.click(within(netFrame).getByRole('button', { name: 'Guardar ajustes' }));
    expect(
      await within(netFrame).findByText(/requiere reiniciar SpeedIA Router/i),
    ).toBeInTheDocument();

    // Zero inline styles + 0 axe-core WCAG 2.1 AA violations.
    expect(container.querySelectorAll('[style]').length).toBe(0);
    const results = await axe.run(container, {
      runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'] },
      rules: { 'color-contrast': { enabled: false } },
    });
    expect(results.violations, JSON.stringify(results.violations, null, 2)).toHaveLength(0);
  });
});
