import { useTranslation } from 'react-i18next';
import { AgentsAndRecipesPanel } from '@/components/advanced/AgentsAndRecipesPanel';
import { AliasesPanel } from '@/components/advanced/AliasesPanel';
import { DoctorPanel } from '@/components/advanced/DoctorPanel';
import { LiveObservabilityPanel } from '@/components/advanced/LiveObservabilityPanel';
import { LoadAndNetworkPanel } from '@/components/advanced/LoadAndNetworkPanel';
import { Badge } from '@/components/ui/Badge';
import type {
  AgentSummary,
  ConfigSnapshot,
  DoctorReport,
  LiveMetricsSnapshot,
  ModelAliasRule,
  NetBenchHistoryResponse,
  NodeCardView,
} from '@/lib/api';

export interface AdvancedModePanelProps {
  endpointUrl: string;
  nodes: NodeCardView[];
  configSnapshot: ConfigSnapshot | null;
  agents: AgentSummary[];
  metrics: LiveMetricsSnapshot | null;
  benchHistory: NetBenchHistoryResponse | null;
  doctorReport: DoctorReport | null;
  runningDoctor: boolean;
  onSaveAliases: (rules: ModelAliasRule[]) => Promise<void>;
  onSaveNetworkConfig: (payload: {
    max_in_flight_per_worker: number;
    max_queue_depth: number;
    preferred_lan_interface: string | null;
    mdns_enabled: boolean;
    hourly_net_bench: boolean;
    desktop_config_dir?: string | null;
  }) => Promise<{ restartRequired?: boolean } | void>;
  onRefreshInventory?: () => Promise<void>;
  onCreateAgent: (payload: {
    id: string;
    label?: string;
    pinned_model?: string | null;
    max_tokens_cap?: number | null;
  }) => Promise<string>;
  onUpdateAgent: (
    id: string,
    patch: { label?: string; pinned_model?: string | null; max_tokens_cap?: number | null },
  ) => Promise<void>;
  onRevokeAgent: (id: string) => Promise<void>;
  onDeleteAgent: (id: string) => Promise<void>;
  onRunDoctor: (peer?: string) => Promise<void>;
}

export function AdvancedModePanel({
  endpointUrl,
  nodes,
  configSnapshot,
  agents,
  metrics,
  benchHistory,
  doctorReport,
  runningDoctor,
  onSaveAliases,
  onSaveNetworkConfig,
  onRefreshInventory,
  onCreateAgent,
  onUpdateAgent,
  onRevokeAgent,
  onDeleteAgent,
  onRunDoctor,
}: AdvancedModePanelProps) {
  const { t } = useTranslation();

  return (
    <section id="advanced-mode-anchor" aria-label={t('advanced.sectionTitle')} className="space-y-6 pt-2">
      <div className="border-border-subtle flex flex-wrap items-center justify-between gap-2 border-t pt-6">
        <div className="space-y-0.5">
          <h2 className="text-ink text-xl font-bold tracking-tight">
            {t('advanced.sectionTitle')}
          </h2>
          <p className="text-ink-secondary text-sm">{t('advanced.sectionDescription')}</p>
        </div>
        <Badge variant="info">{t('advanced.badge')}</Badge>
      </div>

      {configSnapshot ? (
        <AliasesPanel
          builtinAliases={configSnapshot.builtin_aliases}
          modelAliases={configSnapshot.config.model_aliases}
          nodes={nodes}
          onSaveAliases={onSaveAliases}
        />
      ) : null}

      <AgentsAndRecipesPanel
        endpointUrl={endpointUrl}
        agents={agents}
        nodes={nodes}
        modelAliases={configSnapshot?.config.model_aliases ?? []}
        onCreateAgent={onCreateAgent}
        onUpdateAgent={onUpdateAgent}
        onRevokeAgent={onRevokeAgent}
        onDeleteAgent={onDeleteAgent}
      />

      {configSnapshot && benchHistory ? (
        <LoadAndNetworkPanel
          config={configSnapshot.config}
          lanInterfaces={configSnapshot.lan_interfaces}
          benchHistory={benchHistory}
          onSaveNetworkConfig={onSaveNetworkConfig}
          onRefreshInventory={onRefreshInventory}
        />
      ) : null}

      {metrics ? <LiveObservabilityPanel metrics={metrics} /> : null}

      <DoctorPanel
        nodes={nodes}
        report={doctorReport}
        running={runningDoctor}
        onRunDoctor={onRunDoctor}
      />
    </section>
  );
}
