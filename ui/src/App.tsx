import { Info, ShieldAlert } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { AddPcDialog } from '@/components/AddPcDialog';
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
  const [loading, setLoading] = useState(true);
  const [authError, setAuthError] = useState(false);
  const [banner, setBanner] = useState<{ tone: 'error' | 'success'; text: string } | null>(null);
  const [savingPreset, setSavingPreset] = useState(false);
  const [savingAdvanced, setSavingAdvanced] = useState(false);
  const [busyNodeId, setBusyNodeId] = useState<string | null>(null);
  const [runningBench, setRunningBench] = useState(false);
  const [addPcOpen, setAddPcOpen] = useState(false);

  const loadSnapshot = useCallback(async () => {
    try {
      await api.fetchSession();
      const [nextStatus, nextNodes] = await Promise.all([api.fetchStatus(), api.fetchNodes()]);
      setStatus(nextStatus);
      setNodes(nextNodes);
      setAuthError(false);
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
  }, [t]);

  useEffect(() => {
    void loadSnapshot();
  }, [loadSnapshot]);

  useEffect(() => {
    if (!status) {
      return;
    }
    return subscribeLocalEvents(() => {
      void Promise.all([api.fetchStatus(), api.fetchNodes()])
        .then(([nextStatus, nextNodes]) => {
          setStatus(nextStatus);
          setNodes(nextNodes);
        })
        .catch(() => {
          // Ignore transient SSE refresh errors.
        });
    });
  }, [status !== null]);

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
    } catch (err) {
      setBanner({
        tone: 'error',
        text: err instanceof Error ? err.message : t('app.genericError'),
      });
    } finally {
      setRunningBench(false);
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
              <Frame id="advanced-mode-anchor">
                <FrameHeader>
                  <FrameTitle>{t('app.advancedModeStage6Title')}</FrameTitle>
                </FrameHeader>
                <FramePanel>
                  <p className="text-ink-secondary text-sm leading-relaxed">
                    {t('app.advancedModeStage6Body')}
                  </p>
                </FramePanel>
              </Frame>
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
