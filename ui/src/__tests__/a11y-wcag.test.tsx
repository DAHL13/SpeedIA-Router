import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import axe from 'axe-core';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App from '@/App';
import { setAppLanguage } from '@/i18n';
import { setCsrfToken } from '@/lib/api';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const GLOBAL_CSS_PATH = path.resolve(__dirname, '../styles/global.css');

function parseCssVars(block: string): Record<string, string> {
  const vars: Record<string, string> = {};
  const regex = /(--[a-z0-9-]+)\s*:\s*([^;]+);/gi;
  let match: RegExpExecArray | null;
  while ((match = regex.exec(block)) !== null) {
    vars[match[1]] = match[2].trim();
  }
  return vars;
}

function resolveColorVar(vars: Record<string, string>, name: string): string {
  let val = vars[name];
  let guard = 0;
  while (val && val.startsWith('var(') && guard < 5) {
    const inner = val.slice(4, -1).trim();
    val = vars[inner];
    guard += 1;
  }
  return val;
}

function relativeLuminance(hex: string): number {
  const clean = hex.replace('#', '');
  const r = Number.parseInt(clean.slice(0, 2), 16) / 255;
  const g = Number.parseInt(clean.slice(2, 4), 16) / 255;
  const b = Number.parseInt(clean.slice(4, 6), 16) / 255;
  const linear = (c: number) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
  return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
}

function contrastRatio(fgHex: string, bgHex: string): number {
  const l1 = relativeLuminance(fgHex);
  const l2 = relativeLuminance(bgHex);
  const lighter = Math.max(l1, l2);
  const darker = Math.min(l1, l2);
  return (lighter + 0.05) / (darker + 0.05);
}

function jsonResp(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

function installMockApi(advancedMode: boolean) {
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : input.toString();
      if (url === '/api/v1/session') {
        return jsonResp({ authenticated: true, scope: 'administration', csrf_token: 'csrf-a11y' });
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
          advanced_mode: advancedMode,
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
              requests_ok: 4,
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
              in_flight: 0,
              queued: 0,
              rtt_ms: 1.2,
              requests_ok: 9,
              requests_err: 0,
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
            advanced_mode: advancedMode,
            require_agent_key: true,
            preferred_lan_interface: null,
            mdns_enabled: true,
            hourly_net_bench: false,
            max_in_flight_per_worker: 1,
            max_queue_depth: 16,
            local_engines: {
              llama_server_port: 8080,
              ollama_port: 11434,
              read_desktop_metadata: true,
            },
            model_aliases: [
              {
                alias: 'coding',
                fallback_chain: [{ node_id: 'coord00000000001', model: 'qwen3-8b' }],
              },
            ],
          },
          builtin_aliases: [
            { alias: 'auto', kind: 'preset' },
            { alias: 'speedia/fast', kind: 'fastest' },
            { alias: 'speedia/heavy', kind: 'heavy' },
          ],
          lan_interfaces: {
            preferred_interface: null,
            selected: [
              {
                name: 'Ethernet',
                ip: '192.168.1.10',
                selected: true,
                is_default_route: true,
                is_preferred: false,
                is_virtual: false,
              },
            ],
            excluded: [],
          },
        });
      }
      if (url === '/api/v1/agents') {
        return jsonResp({
          agents: [
            {
              id: 'opencode',
              label: 'OpenCode IDE',
              key_prefix: 'spdr-opencode-a1b2',
              status: 'active',
              pinned_model: 'auto',
              max_tokens_cap: 1024,
              requests_total: 4,
              requests_err: 0,
              created_at_unix_ms: 1766800000000,
              last_seen_unix_ms: 1766800001000,
            },
          ],
        });
      }
      if (url === '/api/v1/metrics') {
        return jsonResp({
          captured_at_unix_ms: 1766800005000,
          queued_requests: 0,
          nodes: [
            {
              node_id: 'coord00000000001',
              display_name: 'Main PC',
              is_local: true,
              state: 'ready',
              rtt_ms: 0.1,
              ttft_ms: 110.2,
              tokens_per_sec: 39.4,
              in_flight: 0,
              queued: 0,
              requests_ok: 4,
              requests_err: 0,
            },
          ],
          agents: [
            {
              agent_id: 'opencode',
              label: 'OpenCode IDE',
              requests_total: 4,
              requests_err: 0,
              last_seen_unix_ms: 1766800001000,
            },
          ],
          recent_activity: [],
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
                  rtt_p95_ms: 1.6,
                  jitter_ms: 0.3,
                  bandwidth_mbps: 940,
                  verdict: 'green',
                  reason: 'optimal_lan',
                  phase2_eligible: true,
                },
              ],
            },
          ],
        });
      }
      if (url === '/api/v1/pairing/start') {
        return jsonResp({
          mdns_enabled: true,
          discovered: [],
          firewall_port: 4668,
          firewall_hint_en: 'Allow TCP 4668 on Private Networks only.',
          firewall_hint_es: 'Permite TCP 4668 solo en Red Privada.',
        });
      }
      return jsonResp({}, 200);
    }),
  );
}

async function runAxe(container: HTMLElement) {
  const results = await axe.run(container, {
    runOnly: {
      type: 'tag',
      values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'],
    },
    rules: {
      // jsdom does not compute visual stylesheets/colors; contrast is checked mathematically below.
      'color-contrast': { enabled: false },
    },
  });
  expect(results.violations, JSON.stringify(results.violations, null, 2)).toHaveLength(0);
}

describe('WCAG 2.1 AA accessibility & mathematical CSS token contrast (Stage 6)', () => {
  beforeEach(async () => {
    await setAppLanguage('es');
    setCsrfToken(null);
    vi.restoreAllMocks();
  });

  it('verifies mathematical WCAG 2.1 AA contrast ratios in light and dark CSS tokens', () => {
    const css = fs.readFileSync(GLOBAL_CSS_PATH, 'utf8');
    const lightBlock = css.match(/:root\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    const darkBlock = css.match(/:root\[data-theme='dark'\]\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';

    const light = parseCssVars(lightBlock);
    const dark = parseCssVars(darkBlock);

    for (const [label, tokens] of [
      ['light', light],
      ['dark', dark],
    ] as const) {
      const surface = resolveColorVar(tokens, '--color-surface');
      const elevated = resolveColorVar(tokens, '--color-surface-elevated');
      const subtle = resolveColorVar(tokens, '--color-surface-subtle');
      const text = resolveColorVar(tokens, '--color-text');
      const textSec = resolveColorVar(tokens, '--color-text-secondary');
      const accent = resolveColorVar(tokens, '--color-accent');
      const accentContrast = resolveColorVar(tokens, '--color-accent-contrast');
      const accentSoft = resolveColorVar(tokens, '--color-accent-soft');
      const accentSoftText = resolveColorVar(tokens, '--color-accent-soft-text');
      const borderStrong = resolveColorVar(tokens, '--color-border-strong');

      expect(contrastRatio(text, surface), `${label} text/surface`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(text, elevated), `${label} text/elevated`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(textSec, elevated), `${label} textSec/elevated`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(textSec, subtle), `${label} textSec/subtle`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(accent, elevated), `${label} accent/elevated`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(accentContrast, accent), `${label} accentContrast/accent`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(accentSoftText, accentSoft), `${label} accentSoftText/accentSoft`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(borderStrong, elevated), `${label} borderStrong/elevated`).toBeGreaterThanOrEqual(3.0);

      for (const sem of ['comfortable', 'tight', 'no-fit'] as const) {
        const bg = resolveColorVar(tokens, `--color-${sem}-bg`);
        const fg = resolveColorVar(tokens, `--color-${sem}-text`);
        expect(contrastRatio(fg, bg), `${label} ${sem} fg/bg`).toBeGreaterThanOrEqual(4.5);
      }
    }
  });

  it('passes axe-core with 0 violations in Simple View (light & dark) and announces theme changes', async () => {
    const user = userEvent.setup();
    installMockApi(false);
    document.documentElement.dataset.theme = 'light';

    const { container } = render(<App />);
    expect(await screen.findByText('http://127.0.0.1:4667/v1')).toBeInTheDocument();
    await runAxe(container);

    // Switch to dark theme and confirm aria-live announcement + 0 axe violations.
    await user.click(screen.getByRole('button', { name: 'Cambiar tema' }));
    expect(document.documentElement.dataset.theme).toBe('dark');
    expect(await screen.findByText('Tema oscuro activado')).toBeInTheDocument();
    await runAxe(container);
    expect(container.querySelectorAll('[style]').length).toBe(0);
  });

  it('passes axe-core with 0 violations in Advanced Mode (light & dark) and dialogs with Escape focus restore', async () => {
    const user = userEvent.setup();
    installMockApi(true);
    document.documentElement.dataset.theme = 'light';

    const { container } = render(<App />);
    expect(await screen.findByRole('heading', { name: 'Controles avanzados' })).toBeInTheDocument();
    await runAxe(container);

    document.documentElement.dataset.theme = 'dark';
    await runAxe(container);

    // Add PC dialog: open -> axe -> Escape restores focus to trigger button.
    const addPcBtn = screen.getAllByRole('button', { name: 'Añadir otra PC' })[0];
    await user.click(addPcBtn);
    expect(await screen.findByRole('dialog')).toBeInTheDocument();
    await runAxe(container);
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(addPcBtn).toHaveFocus();

    // Create Agent Key dialog: open -> axe -> Escape restores focus.
    const addAgentBtn = screen.getByRole('button', { name: 'Añadir App / Agente' });
    await user.click(addAgentBtn);
    expect(await screen.findByRole('dialog')).toBeInTheDocument();
    await runAxe(container);
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(addAgentBtn).toHaveFocus();

    // Copy Recipe dialog: open -> axe -> Escape restores focus.
    const agentsFrame = document.getElementById('advanced-agents')!;
    const recipeBtn = within(agentsFrame).getByRole('button', { name: 'Copiar configuración' });
    await user.click(recipeBtn);
    expect(await screen.findByRole('dialog')).toBeInTheDocument();
    await runAxe(container);
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(recipeBtn).toHaveFocus();
  });

  it('passes axe-core with 0 violations for local engine hint states in light and dark themes', async () => {
    for (const hint of ['no_engine_running', 'desktop_auth_required', 'desktop_bridge_ready'] as const) {
      vi.stubGlobal(
        'fetch',
        vi.fn(async (input: RequestInfo | URL) => {
          const url = typeof input === 'string' ? input : input.toString();
          if (url === '/api/v1/session') {
            return jsonResp({ authenticated: true, scope: 'administration', csrf_token: 'csrf-a11y-h' });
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
              workers_count: 1,
              active_workers_count: hint === 'desktop_bridge_ready' ? 1 : 0,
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
                  state: hint === 'desktop_bridge_ready' ? 'ready' : 'degraded',
                  local_engine_hint: hint,
                  in_flight: 0,
                  queued: 0,
                  rtt_ms: 0.1,
                  requests_ok: 0,
                  requests_err: 0,
                  models:
                    hint === 'desktop_bridge_ready'
                      ? [
                          {
                            id: 'qwen3-8b',
                            engine: 'llama_cpp',
                            supports_tools: true,
                            supports_embeddings: false,
                            loaded: true,
                          },
                        ]
                      : [],
                },
              ],
            });
          }
          return jsonResp({}, 200);
        }),
      );

      for (const theme of ['light', 'dark'] as const) {
        document.documentElement.dataset.theme = theme;
        const { container, unmount } = render(<App />);
        expect(await screen.findByRole('heading', { name: 'Main PC' })).toBeInTheDocument();
        await runAxe(container);
        expect(container.querySelectorAll('[style]').length).toBe(0);
        unmount();
      }
    }
  });
});
