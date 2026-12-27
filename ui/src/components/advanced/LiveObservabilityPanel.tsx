import { ShieldCheck } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Badge, TrafficLightBadge, type TrafficTone } from '@/components/ui/Badge';
import { Frame, FrameDescription, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/Frame';
import type { LiveMetricsSnapshot, NodeRuntimeState } from '@/lib/api';
import { formatMs, formatTimestamp, formatTokPerSec } from '@/lib/format';

export interface LiveObservabilityPanelProps {
  metrics: LiveMetricsSnapshot;
}

function stateTone(state: NodeRuntimeState): TrafficTone {
  switch (state) {
    case 'ready':
      return 'success';
    case 'loading':
    case 'paused':
    case 'degraded':
      return 'warning';
    case 'offline':
      return 'error';
  }
}

export function LiveObservabilityPanel({ metrics }: LiveObservabilityPanelProps) {
  const { t, i18n } = useTranslation();

  return (
    <Frame id="advanced-observability">
      <FrameHeader className="sm:flex-row sm:items-center sm:justify-between">
        <div className="space-y-1">
          <FrameTitle>{t('advanced.observability.title')}</FrameTitle>
          <FrameDescription>{t('advanced.observability.description')}</FrameDescription>
        </div>
        <Badge variant="info" className="self-start sm:self-center">
          <ShieldCheck aria-hidden="true" focusable="false" />
          <span>{t('advanced.observability.privacyBadge')}</span>
        </Badge>
      </FrameHeader>
      <FramePanel className="space-y-5">
        <div className="space-y-2">
          <h3 className="text-ink text-xs font-semibold tracking-wide uppercase">
            {t('advanced.observability.nodesHeading')}
          </h3>
          {metrics.nodes.length === 0 ? (
            <p className="text-ink-secondary text-sm">{t('advanced.observability.noNodes')}</p>
          ) : (
            <div className="border-border overflow-x-auto rounded-xl border">
              <table className="w-full text-left text-xs">
                <caption className="sr-only">{t('advanced.observability.nodesCaption')}</caption>
                <thead className="border-border bg-surface-subtle border-b font-semibold">
                  <tr>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.observability.colNode')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.observability.colState')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.observability.colRtt')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.observability.colTtft')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.observability.colTps')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.observability.colQueue')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.observability.colWaiting')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.observability.colCounts')}
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-border-subtle divide-y">
                  {metrics.nodes.map((node) => {
                    const rtt = node.rtt_passive_ms ?? node.rtt_ms;
                    const waitLabel = node.last_waiting
                      ? t(`advanced.observability.waitingReason.${node.last_waiting.reason}`)
                      : '—';
                    return (
                      <tr
                        key={node.node_id}
                        className="hover:bg-surface-subtle/70 align-middle transition-colors"
                      >
                        <th scope="row" className="px-3 py-2.5 font-medium">
                          <span className="text-ink block">{node.display_name}</span>
                          <span className="text-ink-secondary font-mono text-xs font-normal">
                            {node.node_id}
                          </span>
                        </th>
                        <td className="px-3 py-2.5">
                          <TrafficLightBadge
                            size="sm"
                            tone={stateTone(node.state)}
                            label={t(`nodes.state.${node.state}`)}
                          />
                        </td>
                        <td className="px-3 py-2.5 font-mono whitespace-nowrap">
                          {formatMs(rtt, i18n.language)}
                        </td>
                        <td className="px-3 py-2.5 font-mono whitespace-nowrap">
                          {formatMs(node.ttft_ms, i18n.language)}
                        </td>
                        <td className="px-3 py-2.5 font-mono whitespace-nowrap">
                          {formatTokPerSec(node.tokens_per_sec, i18n.language)}
                        </td>
                        <td className="px-3 py-2.5 font-mono whitespace-nowrap">
                          {node.in_flight} / {node.queued}
                        </td>
                        <td className="text-ink-secondary px-3 py-2.5">{waitLabel}</td>
                        <td className="px-3 py-2.5 font-mono whitespace-nowrap">
                          {node.requests_ok} / {node.requests_err}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>

        <div className="border-border-subtle space-y-2 border-t pt-4">
          <h3 className="text-ink text-xs font-semibold tracking-wide uppercase">
            {t('advanced.observability.agentsHeading')}
          </h3>
          {metrics.agents.length === 0 ? (
            <p className="text-ink-secondary text-sm">{t('advanced.observability.noAgents')}</p>
          ) : (
            <div className="border-border overflow-x-auto rounded-xl border">
              <table className="w-full text-left text-xs">
                <caption className="sr-only">{t('advanced.observability.agentsCaption')}</caption>
                <thead className="border-border bg-surface-subtle border-b font-semibold">
                  <tr>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.observability.colAgent')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.observability.colTotal')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.observability.colErrors')}
                    </th>
                    <th scope="col" className="px-3 py-2.5">
                      {t('advanced.observability.colLastSeen')}
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-border-subtle divide-y">
                  {metrics.agents.map((ag) => (
                    <tr key={ag.agent_id} className="hover:bg-surface-subtle/70 align-middle">
                      <th scope="row" className="px-3 py-2.5 font-medium">
                        <span className="text-ink">{ag.label}</span>{' '}
                        <code className="text-ink-secondary font-mono font-normal">
                          ({ag.agent_id})
                        </code>
                      </th>
                      <td className="px-3 py-2.5 font-mono">{ag.requests_total}</td>
                      <td className="px-3 py-2.5 font-mono">{ag.requests_err}</td>
                      <td className="px-3 py-2.5 font-mono whitespace-nowrap">
                        {formatTimestamp(ag.last_seen_unix_ms, i18n.language)}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>

        {metrics.recent_activity.length > 0 ? (
          <details className="border-border bg-surface-subtle rounded-xl border">
            <summary className="disclosure-summary text-ink px-4 py-3 text-xs font-semibold">
              <span>
                {t('advanced.observability.recentActivityTitle', {
                  count: metrics.recent_activity.length,
                })}
              </span>
            </summary>
            <div className="border-border overflow-x-auto border-t bg-surface-elevated">
              <table className="w-full text-left text-xs">
                <caption className="sr-only">
                  {t('advanced.observability.recentActivityCaption')}
                </caption>
                <thead className="border-border bg-surface-subtle border-b font-semibold">
                  <tr>
                    <th scope="col" className="px-3 py-2">
                      {t('advanced.network.colTime')}
                    </th>
                    <th scope="col" className="px-3 py-2">
                      {t('advanced.observability.colNode')}
                    </th>
                    <th scope="col" className="px-3 py-2">
                      {t('advanced.observability.colModel')}
                    </th>
                    <th scope="col" className="px-3 py-2">
                      {t('advanced.observability.colTtft')}
                    </th>
                    <th scope="col" className="px-3 py-2">
                      {t('advanced.observability.colTps')}
                    </th>
                    <th scope="col" className="px-3 py-2">
                      {t('advanced.observability.colState')}
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-border-subtle divide-y">
                  {metrics.recent_activity.slice(-15).reverse().map((act, idx) => (
                    <tr key={`${act.timestamp_unix_ms}-${act.node_id}-${idx}`}>
                      <th scope="row" className="px-3 py-2 font-mono font-normal whitespace-nowrap">
                        {formatTimestamp(act.timestamp_unix_ms, i18n.language)}
                      </th>
                      <td className="px-3 py-2 font-mono">{act.node_id}</td>
                      <td className="px-3 py-2 font-mono">{act.model}</td>
                      <td className="px-3 py-2 font-mono whitespace-nowrap">
                        {formatMs(act.ttft_ms, i18n.language)}
                      </td>
                      <td className="px-3 py-2 font-mono whitespace-nowrap">
                        {formatTokPerSec(act.tokens_per_sec, i18n.language)}
                      </td>
                      <td className="px-3 py-2">
                        <Badge
                          size="sm"
                          variant={
                            act.status === 'ok'
                              ? 'success'
                              : act.status === 'cancelled'
                                ? 'warning'
                                : 'error'
                          }
                        >
                          {t(`advanced.observability.outcome.${act.status}`)}
                        </Badge>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </details>
        ) : null}
      </FramePanel>
    </Frame>
  );
}
