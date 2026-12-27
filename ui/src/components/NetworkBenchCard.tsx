import { Activity } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { TrafficLightBadge, type TrafficTone } from '@/components/ui/Badge';
import { Button } from '@/components/ui/Button';
import { Frame, FrameDescription, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/Frame';
import type { NetBenchReport, NetVerdict } from '@/lib/api';
import { formatMbps, formatMs } from '@/lib/format';

export interface NetworkBenchCardProps {
  reports: NetBenchReport[];
  running: boolean;
  onRunBench: () => void;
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

export function NetworkBenchCard({ reports, running, onRunBench }: NetworkBenchCardProps) {
  const { t, i18n } = useTranslation();
  const isEs = i18n.language.startsWith('es');

  return (
    <Frame>
      <FrameHeader className="flex-row flex-wrap items-center justify-between gap-3">
        <div className="space-y-1">
          <FrameTitle>{t('bench.title')}</FrameTitle>
          <FrameDescription>{t('bench.description')}</FrameDescription>
        </div>
        <Button variant="outline" size="sm" loading={running} onClick={onRunBench}>
          <Activity aria-hidden="true" focusable="false" />
          <span>{running ? t('bench.running') : t('bench.runBtn')}</span>
        </Button>
      </FrameHeader>
      <FramePanel>
        {reports.length === 0 ? (
          <p className="text-ink-secondary text-sm">{t('bench.empty')}</p>
        ) : (
          <div className="divide-border-subtle divide-y">
            {reports.map((report) => {
              const skipped = report.sample.reason === 'skipped_busy';
              const summary = isEs ? report.explanation.summary_es : report.explanation.summary_en;
              const action = isEs ? report.explanation.action_es : report.explanation.action_en;

              return (
                <div key={report.node_id} className="space-y-3 py-3 first:pt-0 last:pb-0">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="min-w-0">
                      <h3 className="text-ink text-sm font-semibold">{report.display_name}</h3>
                      <p className="text-ink-secondary font-mono text-xs">{report.node_id}</p>
                    </div>
                    <TrafficLightBadge
                      tone={verdictTone(report.sample.verdict)}
                      label={t(`bench.verdict.${report.sample.verdict}`)}
                    />
                  </div>

                  {skipped ? (
                    <p className="text-ink-secondary text-sm">{t('bench.skippedBusy')}</p>
                  ) : (
                    <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
                      <div className="border-border bg-surface-subtle rounded-lg border p-2.5">
                        <span className="text-ink-secondary block text-xs">
                          {t('bench.metrics.rttP50')}
                        </span>
                        <span className="text-ink font-mono text-sm font-semibold">
                          {formatMs(report.sample.rtt_p50_ms, i18n.language)}
                        </span>
                      </div>
                      <div className="border-border bg-surface-subtle rounded-lg border p-2.5">
                        <span className="text-ink-secondary block text-xs">
                          {t('bench.metrics.rttP95')}
                        </span>
                        <span className="text-ink font-mono text-sm font-semibold">
                          {formatMs(report.sample.rtt_p95_ms, i18n.language)}
                        </span>
                      </div>
                      <div className="border-border bg-surface-subtle rounded-lg border p-2.5">
                        <span className="text-ink-secondary block text-xs">
                          {t('bench.metrics.jitter')}
                        </span>
                        <span className="text-ink font-mono text-sm font-semibold">
                          {formatMs(report.sample.jitter_ms, i18n.language)}
                        </span>
                      </div>
                      <div className="border-border bg-surface-subtle rounded-lg border p-2.5">
                        <span className="text-ink-secondary block text-xs">
                          {t('bench.metrics.bandwidth')}
                        </span>
                        <span className="text-ink font-mono text-sm font-semibold">
                          {formatMbps(report.sample.bandwidth_mbps, i18n.language)}
                        </span>
                      </div>
                    </div>
                  )}

                  <p className="text-ink-secondary text-xs leading-relaxed">
                    <span className="text-ink font-medium">{summary}</span> {action}
                  </p>
                </div>
              );
            })}
          </div>
        )}
      </FramePanel>
    </Frame>
  );
}
