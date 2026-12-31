import { Info, ShieldAlert } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { AddPcDialog } from '@/components/AddPcDialog';
import { AdvancedModePanel } from '@/components/advanced/AdvancedModePanel';
import { Header } from '@/components/Header';
import { LocalEndpointCard } from '@/components/LocalEndpointCard';
import { NetworkBenchCard } from '@/components/NetworkBenchCard';
import { NodesSection } from '@/components/NodesSection';
import { PresetSelector } from '@/components/PresetSelector';
import { Alert } from '@/components/ui/Alert';
import { Button } from '@/components/ui/Button';
import { Frame, FrameDescription, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/Frame';
import {
  api,
  ApiError,
  subscribeLocalEvents,
  type AgentSummary,
  type ConfigSnapshot,
  type DoctorReport,
  type LiveMetricsSnapshot,
  type ModelAliasRule,
  type NetBenchHistoryResponse,
  type NetBenchReport,
  type NodeCardView,
  type RouterStatus,
  type RoutingPreset,
} from '@/lib/api';

export function App() {
  const { t } = useTranslation();
  const [status, setStatus] = useState<RouterStatus | null>(null);
  const [nodes, setNodes] = useState<NodeCardView[]>([]);
  const [benchReports, setBenchReports] = useState<NetBenchReport[]>([]);
  const [configSnapshot, setConfigSnapshot] = useState<ConfigSnapshot | null>(null);
  const [agents, setAgents] = useState<AgentSummary[]>([]);
  const [metrics, setMetrics] = useState<LiveMetricsSnapshot | null>(null);
  const [benchHistory, setBenchHistory] = useState<NetBenchHistoryResponse | null>(null);
  const [doctorReport, setDoctorReport] = useState<DoctorReport | null>(null);
  const [loading, setLoading] = useState(true);
  const [authError, setAuthError] = useState(false);
  const [banner, setBanner] = useState<{ tone: 'error' | 'success'; text: string } | null>(null);
  const [savingPreset, setSavingPreset] = useState(false);
  const [savingAdvanced, setSavingAdvanced] = useState(false);
  const [busyNodeId, setBusyNodeId] = useState<string | null>(null);
  const [runningBench, setRunningBench] = useState(false);
  const [runningDoctor, setRunningDoctor] = useState(false);
  const [addPcOpen, setAddPcOpen] = useState(false);

  const loadAdvancedSnapshot = useCallback(async () => {
    try {
      const [nextConfig, nextAgents, nextMetrics, nextHistory] = await Promise.all([
        api.fetchConfig(),
        api.fetchAgents(),
        api.fetchMetrics(),
        api.fetchBenchHistory(),
      ]);
      setConfigSnapshot(nextConfig);
      setAgents(nextAgents);
      setMetrics(nextMetrics);
      setBenchHistory(nextHistory);
    } catch {
      // Observation-only sessions may receive 403 on GET /api/v1/agents; fetch read-only slices individually.
      const [cfgRes, metRes, histRes] = await Promise.allSettled([
        api.fetchConfig(),
        api.fetchMetrics(),
        api.fetchBenchHistory(),
      ]);
      if (cfgRes.status === 'fulfilled') {
        setConfigSnapshot(cfgRes.value);
      }
      if (metRes.status === 'fulfilled') {
        setMetrics(metRes.value);
      }
      if (histRes.status === 'fulfilled') {
        setBenchHistory(histRes.value);
      }
    }
  }, []);

  const loadSnapshot = useCallback(async () => {
    try {
      await api.fetchSession();
      const [nextStatus, nextNodes] = await Promise.all([api.fetchStatus(), api.fetchNodes()]);
      setStatus(nextStatus);
      setNodes(nextNodes);
      setAuthError(false);
      if (nextStatus.advanced_mode) {
        await loadAdvancedSnapshot();
      }
    } catch (err) {
      if (err instanceof ApiError && (err.status === 401 || err.status === 403)) {
        setAuthError(true);
      } else {
        setBanner({
          tone: 'error',
          text: err instanceof Error ? err.message : t('app.genericError'),
        });
      }
    } finally {
      setLoading(false);
    }
  }, [loadAdvancedSnapshot, t]);

  useEffect(() => {
    void loadSnapshot();
  }, [loadSnapshot]);

  const isLoaded = status !== null;
  const isAdvancedMode = status?.advanced_mode ?? false;

  useEffect(() => {
    if (!isLoaded) {
      return;
    }
    return subscribeLocalEvents(() => {
      void Promise.all([api.fetchStatus(), api.fetchNodes()])
        .then(([nextStatus, nextNodes]) => {
          setStatus(nextStatus);
          setNodes(nextNodes);
          if (nextStatus.advanced_mode) {
            void loadAdvancedSnapshot();
          }
        })
        .catch(() => {
          // Ignore transient SSE refresh errors.
        });
    });
  }, [isLoaded, loadAdvancedSnapshot]);

  useEffect(() => {
    if (isLoaded && isAdvancedMode) {
      void loadAdvancedSnapshot();
    }
  }, [isLoaded, isAdvancedMode, loadAdvancedSnapshot]);

  const handlePresetChange = async (preset: RoutingPreset, preferredNodeId: string | null) => {
    setSavingPreset(true);
    setBanner(null);
    try {
      const updated = await api.updatePreset(preset, preferredNodeId);
      setStatus((prev) =>
        prev
          ? {
              ...prev,
              preset: updated.preset,
              preferred_node_id: updated.preferred_node_id,
            }
          : prev,
      );
      setBanner({ tone: 'success', text: t('presets.saved') });
    } catch (err) {
      setBanner({
        tone: 'error',
        text: err instanceof Error ? err.message : t('app.genericError'),
      });
    } finally {
      setSavingPreset(false);
    }
  };

  const handleToggleAdvanced = async (enabled: boolean) => {
    setSavingAdvanced(true);
    setBanner(null);
    try {
      const res = await api.updateAdvancedMode(enabled);
      setStatus((prev) => (prev ? { ...prev, advanced_mode: res.advanced_mode } : prev));
      if (res.advanced_mode) {
        await loadAdvancedSnapshot();
      }
    } catch (err) {
      setBanner({
        tone: 'error',
        text: err instanceof Error ? err.message : t('app.genericError'),
      });
    } finally {
      setSavingAdvanced(false);
    }
  };

  const handlePauseToggle = async (node: NodeCardView) => {
    setBusyNodeId(node.node_id);
    setBanner(null);
    try {
      const res =
        node.state === 'paused'
          ? await api.resumeNode(node.node_id)
          : await api.pauseNode(node.node_id);
      setNodes((prev) =>
        prev.map((item) => (item.node_id === res.node_id ? { ...item, state: res.state } : item)),
      );
    } catch (err) {
      setBanner({
        tone: 'error',
        text: err instanceof Error ? err.message : t('app.genericError'),
      });
    } finally {
      setBusyNodeId(null);
    }
  };

  const handleRevoke = async (node: NodeCardView) => {
    setBusyNodeId(node.node_id);
    setBanner(null);
    try {
      await api.revokeNode(node.node_id);
      const nextNodes = await api.fetchNodes();
      setNodes(nextNodes);
    } catch (err) {
      setBanner({
        tone: 'error',
        text: err instanceof Error ? err.message : t('app.genericError'),
      });
    } finally {
      setBusyNodeId(null);
    }
  };

  const handleRunBench = async () => {
    setRunningBench(true);
    setBanner(null);
    try {
      const results = await api.runNetBench();
      setBenchReports(results);
      const nextNodes = await api.fetchNodes();
      setNodes(nextNodes);
      if (isAdvancedMode) {
        await loadAdvancedSnapshot();
      }
    } catch (err) {
      setBanner({
        tone: 'error',
        text: err instanceof Error ? err.message : t('app.genericError'),
      });
    } finally {
      setRunningBench(false);
    }
  };

  const handleSaveAliases = async (rules: ModelAliasRule[]) => {
    const res = await api.updateAliases(rules);
    setConfigSnapshot((prev) =>
      prev ? { ...prev, config: { ...prev.config, model_aliases: res.model_aliases } } : prev,
    );
    setStatus((prev) =>
      prev ? { ...prev, model_aliases_count: res.model_aliases.length } : prev,
    );
  };

  const handleSaveNetworkConfig = async (payload: {
    max_in_flight_per_worker: number;
    max_queue_depth: number;
    preferred_lan_interface: string | null;
    mdns_enabled: boolean;
    hourly_net_bench: boolean;
    desktop_config_dir?: string | null;
  }): Promise<{ restartRequired?: boolean }> => {
    const res = await api.updateNetworkConfig(payload);
    setConfigSnapshot((prev) =>
      prev ? { ...prev, config: res.config, lan_interfaces: res.lan_interfaces } : prev,
    );
    setStatus((prev) =>
      prev
        ? {
            ...prev,
            mdns_enabled: res.config.mdns_enabled,
            hourly_net_bench: res.config.hourly_net_bench,
            max_in_flight_per_worker: res.config.max_in_flight_per_worker,
            max_queue_depth: res.config.max_queue_depth,
            preferred_lan_interface: res.config.preferred_lan_interface,
          }
        : prev,
    );
    const nextNodes = await api.fetchNodes().catch(() => null);
    if (nextNodes) {
      setNodes(nextNodes);
    }
    return { restartRequired: Boolean(res.restart_required) };
  };

  const handleRefreshInventory = async () => {
    const nextNodes = await api.refreshNodes();
    setNodes(nextNodes);
  };

  const handleCreateAgent = async (payload: {
    id: string;
    label?: string;
    pinned_model?: string | null;
    max_tokens_cap?: number | null;
  }): Promise<string> => {
    const res = await api.createAgent(payload);
    setAgents((prev) => [...prev, res.agent]);
    const nextMetrics = await api.fetchMetrics().catch(() => null);
    if (nextMetrics) {
      setMetrics(nextMetrics);
    }
    return res.api_key;
  };

  const handleUpdateAgent = async (
    id: string,
    patch: { label?: string; pinned_model?: string | null; max_tokens_cap?: number | null },
  ) => {
    const updated = await api.updateAgent(id, patch);
    setAgents((prev) => prev.map((a) => (a.id === updated.id ? updated : a)));
  };

  const handleRevokeAgent = async (id: string) => {
    const updated = await api.revokeAgent(id);
    setAgents((prev) => prev.map((a) => (a.id === updated.id ? updated : a)));
  };

  const handleDeleteAgent = async (id: string) => {
    await api.deleteAgent(id);
    setAgents((prev) => prev.filter((a) => a.id !== id));
  };

  const handleRunDoctor = async (peer?: string) => {
    setRunningDoctor(true);
    try {
      const report = await api.runDoctor(peer);
      setDoctorReport(report);
    } finally {
      setRunningDoctor(false);
    }
  };

  const handlePaired = (peerName: string) => {
    setBanner({ tone: 'success', text: t('pairing.success', { name: peerName }) });
    void loadSnapshot();
  };

  return (
    <div className="bg-surface text-ink flex min-h-screen flex-col">
      <a
        href="#main-content"
        className="sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-50 focus:rounded-md focus:bg-accent focus:px-3 focus:py-2 focus:text-sm focus:font-semibold focus:text-accent-contrast"
      >
        {t('app.skipToContent')}
      </a>

      <Header
        advancedMode={status?.advanced_mode ?? false}
        onToggleAdvancedMode={(enabled) => {
          void handleToggleAdvanced(enabled);
        }}
        savingAdvancedMode={savingAdvanced}
      />

      <main
        id="main-content"
        tabIndex={-1}
        className="relative z-10 mx-auto w-full max-w-5xl flex-1 space-y-6 px-4 py-8 outline-none sm:px-6 sm:py-10"
      >
        <h1 className="sr-only">{t('app.brandAlt')}</h1>

        {status?.peers_fail_closed ? (
          <Alert variant="error">
            <ShieldAlert aria-hidden="true" focusable="false" />
            <span>{t('app.failClosedPeers')}</span>
          </Alert>
        ) : null}

        {status?.agents_fail_closed ? (
          <Alert variant="error">
            <ShieldAlert aria-hidden="true" focusable="false" />
            <span>{t('app.failClosedAgents')}</span>
          </Alert>
        ) : null}

        {banner ? (
          <Alert variant={banner.tone}>
            {banner.tone === 'error' ? (
              <ShieldAlert aria-hidden="true" focusable="false" />
            ) : (
              <Info aria-hidden="true" focusable="false" />
            )}
            <span>{banner.text}</span>
          </Alert>
        ) : null}

        {loading ? (
          <Frame>
            <FramePanel>
              <p className="text-ink-secondary text-sm">{t('app.loading')}</p>
            </FramePanel>
          </Frame>
        ) : authError ? (
          <Frame>
            <FrameHeader>
              <FrameTitle>{t('app.authErrorTitle')}</FrameTitle>
              <FrameDescription>{t('app.authErrorBody')}</FrameDescription>
            </FrameHeader>
            <FramePanel>
              <Button
                variant="outline"
                onClick={() => {
                  setLoading(true);
                  void loadSnapshot();
                }}
              >
                {t('app.retry')}
              </Button>
            </FramePanel>
          </Frame>
        ) : status ? (
          <>
            <LocalEndpointCard
              endpointUrl={status.openai_api_addr}
              requireAgentKey={status.require_agent_key}
            />

            <PresetSelector
              preset={status.preset}
              preferredNodeId={status.preferred_node_id ?? null}
              nodes={nodes}
              saving={savingPreset}
              onChange={(preset, pref) => {
                void handlePresetChange(preset, pref);
              }}
            />

            <NodesSection
              nodes={nodes}
              busyNodeId={busyNodeId}
              onAddPc={() => setAddPcOpen(true)}
              onPauseToggle={(node) => {
                void handlePauseToggle(node);
              }}
              onRevoke={(node) => {
                void handleRevoke(node);
              }}
            />

            <NetworkBenchCard
              reports={benchReports}
              running={runningBench}
              onRunBench={() => {
                void handleRunBench();
              }}
            />

            {status.advanced_mode ? (
              <AdvancedModePanel
                endpointUrl={status.openai_api_addr}
                nodes={nodes}
                configSnapshot={configSnapshot}
                agents={agents}
                metrics={metrics}
                benchHistory={benchHistory}
                doctorReport={doctorReport}
                runningDoctor={runningDoctor}
                onSaveAliases={handleSaveAliases}
                onSaveNetworkConfig={handleSaveNetworkConfig}
                onRefreshInventory={handleRefreshInventory}
                onCreateAgent={handleCreateAgent}
                onUpdateAgent={handleUpdateAgent}
                onRevokeAgent={handleRevokeAgent}
                onDeleteAgent={handleDeleteAgent}
                onRunDoctor={handleRunDoctor}
              />
            ) : null}

            <AddPcDialog
              open={addPcOpen}
              lanPort={status.lan_port}
              onClose={() => setAddPcOpen(false)}
              onPaired={handlePaired}
            />
          </>
        ) : null}
      </main>
    </div>
  );
}
export default App;
