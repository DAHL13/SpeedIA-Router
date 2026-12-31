import { RefreshCw, Save, ShieldAlert } from 'lucide-react';
import { useEffect, useId, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Alert } from '@/components/ui/Alert';
import { Badge, TrafficLightBadge, type TrafficTone } from '@/components/ui/Badge';
import { Button } from '@/components/ui/Button';
import { Frame, FrameDescription, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/Frame';
import { Switch } from '@/components/ui/Switch';
import type {
  LanInterfaceSelection,
  NetBenchHistoryResponse,
  NetVerdict,
  RouterConfigV1,
} from '@/lib/api';
import { formatMbps, formatMs, formatTimestamp } from '@/lib/format';

export interface LoadAndNetworkPanelProps {
  config: RouterConfigV1;
  lanInterfaces: LanInterfaceSelection;
  benchHistory: NetBenchHistoryResponse;
  onSaveNetworkConfig: (payload: {
    max_in_flight_per_worker: number;
    max_queue_depth: number;
    preferred_lan_interface: string | null;
    mdns_enabled: boolean;
    hourly_net_bench: boolean;
    desktop_config_dir?: string | null;
  }) => Promise<{ restartRequired?: boolean } | void>;
  onRefreshInventory?: () => Promise<void>;
}

function verdictTone(verdict: NetVerdict): TrafficTone {
  switch (verdict) {
    case 'green':
      return 'success';
    case 'yellow':
      return 'warning';
    case 'red':
      return 'error';
  }
}

export function LoadAndNetworkPanel({
  config,
  lanInterfaces,
  benchHistory,
  onSaveNetworkConfig,
  onRefreshInventory,
}: LoadAndNetworkPanelProps) {
  const { t, i18n } = useTranslation();
  const maxInFlightId = useId();
  const maxQueueId = useId();
  const ifaceSelectId = useId();
  const desktopDirId = useId();
  const historyFilterId = useId();

  const [maxInFlight, setMaxInFlight] = useState(String(config.max_in_flight_per_worker));
  const [maxQueue, setMaxQueue] = useState(String(config.max_queue_depth));
  const [preferredIface, setPreferredIface] = useState(config.preferred_lan_interface ?? '');
  const [desktopConfigDir, setDesktopConfigDir] = useState(config.desktop_config_dir ?? '');
  const [mdnsEnabled, setMdnsEnabled] = useState(config.mdns_enabled);
  const [hourlyBench, setHourlyBench] = useState(config.hourly_net_bench);
  const [historyNodeFilter, setHistoryNodeFilter] = useState('all');
  const [saving, setSaving] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [refreshedNotice, setRefreshedNotice] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [savedNotice, setSavedNotice] = useState(false);
  const [restartRequiredNotice, setRestartRequiredNotice] = useState(false);

  useEffect(() => {
    setMaxInFlight(String(config.max_in_flight_per_worker));
    setMaxQueue(String(config.max_queue_depth));
    setPreferredIface(config.preferred_lan_interface ?? '');
    setDesktopConfigDir(config.desktop_config_dir ?? '');
    setMdnsEnabled(config.mdns_enabled);
    setHourlyBench(config.hourly_net_bench);
  }, [config]);

  const handleRefresh = async () => {
    if (!onRefreshInventory) {
      return;
    }
    setRefreshing(true);
    setError(null);
    setRefreshedNotice(false);
    try {
      await onRefreshInventory();
      setRefreshedNotice(true);
    } catch (err) {
      setError(err instanceof Error ? err.message : t('app.genericError'));
    } finally {
      setRefreshing(false);
    }
  };

  const handleSave = async () => {
    const parsedInFlight = Number.parseInt(maxInFlight, 10);
    const parsedQueue = Number.parseInt(maxQueue, 10);
    if (!Number.isFinite(parsedInFlight) || parsedInFlight < 1 || parsedInFlight > 64) {
      setError(t('advanced.network.errorInFlightRange'));
      return;
    }
    if (!Number.isFinite(parsedQueue) || parsedQueue < 0 || parsedQueue > 256) {
      setError(t('advanced.network.errorQueueRange'));
      return;
    }
    setSaving(true);
    setError(null);
    setSavedNotice(false);
    setRestartRequiredNotice(false);
    try {
      const result = await onSaveNetworkConfig({
        max_in_flight_per_worker: parsedInFlight,
        max_queue_depth: parsedQueue,
        preferred_lan_interface: preferredIface.trim() || null,
        mdns_enabled: mdnsEnabled,
        hourly_net_bench: hourlyBench,
        desktop_config_dir: desktopConfigDir.trim() || null,
      });
      setSavedNotice(true);
      setRestartRequiredNotice(Boolean(result && result.restartRequired));
    } catch (err) {
      setError(err instanceof Error ? err.message : t('app.genericError'));
    } finally {
      setSaving(false);
    }
  };

  const historyRows = useMemo(() => {
    const rows = benchHistory.nodes
      .filter((node) => historyNodeFilter === 'all' || node.node_id === historyNodeFilter)
      .flatMap((node) =>
        node.samples.map((sample, idx) => ({
          key: `${node.node_id}-${sample.measured_at_unix_ms}-${idx}`,
          nodeId: node.node_id,
          sample,
        })),
      );
    rows.sort((a, b) => b.sample.measured_at_unix_ms - a.sample.measured_at_unix_ms);
    return rows;
  }, [benchHistory.nodes, historyNodeFilter]);

  return (
    <Frame id="advanced-network">
      <FrameHeader className="flex-row flex-wrap items-center justify-between gap-3">
        <div className="space-y-1">
          <FrameTitle>{t('advanced.network.title')}</FrameTitle>
          <FrameDescription>{t('advanced.network.description')}</FrameDescription>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {onRefreshInventory ? (
            <Button
              variant="outline"
              size="sm"
              loading={refreshing}
              onClick={() => {
                void handleRefresh();
              }}
            >
              <RefreshCw aria-hidden="true" focusable="false" />
              <span>
                {refreshing
                  ? t('advanced.network.refreshingInventory')
                  : t('advanced.network.refreshInventoryBtn')}
              </span>
            </Button>
          ) : null}
          <Button
            variant="default"
            size="sm"
            loading={saving}
            onClick={() => {
              void handleSave();
            }}
          >
            <Save aria-hidden="true" focusable="false" />
            <span>{t('advanced.network.saveBtn')}</span>
          </Button>
        </div>
      </FrameHeader>
      <FramePanel className="space-y-5">
        {error ? (
          <Alert variant="error">
            <ShieldAlert aria-hidden="true" focusable="false" />
            <span>{error}</span>
          </Alert>
        ) : null}
        {savedNotice ? (
          <Alert variant="success">
            <span>{t('advanced.network.saved')}</span>
          </Alert>
        ) : null}
        {refreshedNotice ? (
          <Alert variant="success">
            <span>{t('advanced.network.inventoryRefreshed')}</span>
          </Alert>
        ) : null}
        {restartRequiredNotice ? (
          <Alert variant="warning">
            <ShieldAlert aria-hidden="true" focusable="false" />
            <span>{t('advanced.network.restartRequiredNotice')}</span>
          </Alert>
        ) : null}

        <div className="grid gap-4 md:grid-cols-3">
          <div className="space-y-1.5">
            <label htmlFor={maxInFlightId} className="text-ink block text-sm font-medium">
              {t('advanced.network.maxInFlightLabel')}
            </label>
            <input
              id={maxInFlightId}
              type="number"
              min={1}
              max={64}
              value={maxInFlight}
              onChange={(e) => setMaxInFlight(e.target.value)}
              className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm"
            />
            <p className="text-ink-secondary text-xs leading-relaxed">
              {t('advanced.network.maxInFlightHelp')}
            </p>
          </div>

          <div className="space-y-1.5">
            <label htmlFor={maxQueueId} className="text-ink block text-sm font-medium">
              {t('advanced.network.maxQueueLabel')}
            </label>
            <input
              id={maxQueueId}
              type="number"
              min={0}
              max={256}
              value={maxQueue}
              onChange={(e) => setMaxQueue(e.target.value)}
              className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm"
            />
            <p className="text-ink-secondary text-xs leading-relaxed">
              {t('advanced.network.maxQueueHelp')}
            </p>
          </div>

          <div className="space-y-1.5">
            <label htmlFor={ifaceSelectId} className="text-ink block text-sm font-medium">
              {t('advanced.network.interfaceLabel')}
            </label>
            <select
              id={ifaceSelectId}
              value={preferredIface}
              onChange={(e) => setPreferredIface(e.target.value)}
              className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full cursor-pointer rounded-lg border px-3 py-2 text-sm"
            >
              <option value="">{t('advanced.network.interfaceAuto')}</option>
              {lanInterfaces.selected.map((iface) => (
                <option key={`${iface.name}-${iface.ip}`} value={iface.name}>
                  {iface.name} — {iface.ip}
                </option>
              ))}
            </select>
          </div>
        </div>

        <div className="space-y-1.5">
          <label htmlFor={desktopDirId} className="text-ink block text-sm font-medium">
            {t('advanced.network.desktopConfigDirLabel')}
          </label>
          <input
            id={desktopDirId}
            type="text"
            value={desktopConfigDir}
            onChange={(e) => setDesktopConfigDir(e.target.value)}
            placeholder={t('advanced.network.desktopConfigDirPlaceholder')}
            spellCheck={false}
            className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm"
          />
          <p className="text-ink-secondary text-xs leading-relaxed">
            {t('advanced.network.desktopConfigDirHelp')}
          </p>
        </div>

        <div className="border-border-subtle flex flex-col gap-3 border-t pt-4">
          <Switch
            id="mdns-enabled-switch"
            checked={mdnsEnabled}
            onChange={setMdnsEnabled}
            label={t('advanced.network.mdnsLabel')}
          />
          <div className="space-y-1">
            <Switch
              id="hourly-bench-switch"
              checked={hourlyBench}
              onChange={setHourlyBench}
              label={t('advanced.network.hourlyBenchLabel')}
            />
            <p className="text-ink-secondary text-xs leading-relaxed">
              {t('advanced.network.hourlyBenchHelp')}
            </p>
          </div>
        </div>

        {lanInterfaces.excluded.length > 0 ? (
          <details className="border-border bg-surface-subtle rounded-xl border">
            <summary className="disclosure-summary text-ink px-4 py-3 text-xs font-semibold">
              <span>
                {t('advanced.network.excludedAdaptersTitle', {
                  count: lanInterfaces.excluded.length,
                })}
              </span>
            </summary>
            <div className="border-border-subtle divide-border-subtle divide-y border-t px-4 py-2">
              {lanInterfaces.excluded.map((iface, idx) => (
                <div
                  key={`${iface.name}-${iface.ip}-${idx}`}
                  className="flex flex-wrap items-center justify-between gap-2 py-2 text-xs"
                >
                  <div className="min-w-0">
                    <span className="text-ink font-medium">{iface.name}</span>{' '}
                    <code className="text-ink-secondary font-mono">{iface.ip}</code>
                  </div>
                  <Badge variant="secondary" size="sm">
                    {t(
                      `advanced.network.exclusionReason.${iface.exclusion_reason ?? 'virtual_adapter'}`,
                    )}
                  </Badge>
                </div>
              ))}
            </div>
          </details>
        ) : null}

        <div className="border-border-subtle space-y-3 border-t pt-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <h3 className="text-ink text-sm font-semibold">
              {t('advanced.network.historyTitle')}
            </h3>
            {benchHistory.nodes.length > 1 ? (
              <div className="flex items-center gap-2">
                <label htmlFor={historyFilterId} className="text-ink-secondary text-xs font-medium">
                  {t('advanced.network.historyFilterLabel')}
                </label>
                <select
                  id={historyFilterId}
                  value={historyNodeFilter}
                  onChange={(e) => setHistoryNodeFilter(e.target.value)}
                  className="coss-control border-border-strong bg-surface-elevated text-ink min-h-8 rounded-md border px-2 text-xs"
                >
                  <option value="all">{t('advanced.network.historyAllNodes')}</option>
                  {benchHistory.nodes.map((n) => (
                    <option key={n.node_id} value={n.node_id}>
                      {n.node_id}
                    </option>
                  ))}
                </select>
              </div>
            ) : null}
          </div>

          {benchHistory.read_only ? (
            <Alert variant="warning">
              <span>{benchHistory.read_only_notice ?? t('advanced.network.historyReadOnly')}</span>
            </Alert>
          ) : null}

          {historyRows.length === 0 ? (
            <p className="text-ink-secondary text-sm">{t('advanced.network.historyEmpty')}</p>
          ) : (
            <div className="border-border overflow-x-auto rounded-xl border">
              <table className="w-full text-left text-xs">
                <caption className="sr-only">{t('advanced.network.historyCaption')}</caption>
                <thead className="border-border bg-surface-subtle border-b font-semibold">
                  <tr>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.network.colTime')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.network.colNode')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.network.colVerdict')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('bench.metrics.rttP50')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('bench.metrics.rttP95')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('bench.metrics.jitter')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('bench.metrics.bandwidth')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.network.colReason')}
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-border-subtle divide-y">
                  {historyRows.map(({ key, nodeId, sample }) => (
                    <tr key={key} className="hover:bg-surface-subtle/70 align-middle transition-colors">
                      <th scope="row" className="px-3 py-2.5 font-mono font-normal whitespace-nowrap">
                        {formatTimestamp(sample.measured_at_unix_ms, i18n.language)}
                      </th>
                      <td className="px-3 py-2.5 font-mono">{nodeId}</td>
                      <td className="px-3 py-2.5">
                        <TrafficLightBadge
                          size="sm"
                          tone={verdictTone(sample.verdict)}
                          label={t(`bench.verdict.${sample.verdict}`)}
                        />
                      </td>
                      <td className="px-3 py-2.5 font-mono whitespace-nowrap">
                        {formatMs(sample.rtt_p50_ms, i18n.language)}
                      </td>
                      <td className="px-3 py-2.5 font-mono whitespace-nowrap">
                        {formatMs(sample.rtt_p95_ms, i18n.language)}
                      </td>
                      <td className="px-3 py-2.5 font-mono whitespace-nowrap">
                        {formatMs(sample.jitter_ms, i18n.language)}
                      </td>
                      <td className="px-3 py-2.5 font-mono whitespace-nowrap">
                        {formatMbps(sample.bandwidth_mbps, i18n.language)}
                      </td>
                      <td className="text-ink-secondary px-3 py-2.5">
                        {t(`advanced.network.benchReason.${sample.reason}`)}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </FramePanel>
    </Frame>
  );
}
