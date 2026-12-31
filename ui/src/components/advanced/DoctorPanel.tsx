import { ShieldAlert, Stethoscope } from 'lucide-react';
import { useId, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Alert } from '@/components/ui/Alert';
import { Badge, TrafficLightBadge, type TrafficTone } from '@/components/ui/Badge';
import { Button } from '@/components/ui/Button';
import { Frame, FrameDescription, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/Frame';
import type { CheckStatus, DoctorReport, NodeCardView } from '@/lib/api';
import { formatMs } from '@/lib/format';

export interface DoctorPanelProps {
  nodes: NodeCardView[];
  report: DoctorReport | null;
  running: boolean;
  onRunDoctor: (peer?: string) => Promise<void>;
}

function checkTone(status: CheckStatus): TrafficTone {
  switch (status) {
    case 'ok':
      return 'success';
    case 'warning':
    case 'skipped':
      return 'warning';
    case 'error':
      return 'error';
  }
}

export function DoctorPanel({ nodes, report, running, onRunDoctor }: DoctorPanelProps) {
  const { t, i18n } = useTranslation();
  const peerInputId = useId();
  const [peerAddr, setPeerAddr] = useState('');
  const [error, setError] = useState<string | null>(null);

  const remoteNodes = nodes.filter(
    (n) => !n.is_local && n.peer_status !== 'revoked' && n.last_lan_addr,
  );

  const handleRun = async () => {
    setError(null);
    try {
      await onRunDoctor(peerAddr.trim() || undefined);
    } catch (err) {
      setError(err instanceof Error ? err.message : t('app.genericError'));
    }
  };

  return (
    <Frame id="advanced-doctor">
      <FrameHeader className="flex-row flex-wrap items-center justify-between gap-3">
        <div className="space-y-1">
          <FrameTitle>{t('advanced.doctor.title')}</FrameTitle>
          <FrameDescription>{t('advanced.doctor.description')}</FrameDescription>
        </div>
        <Button
          variant="outline"
          size="sm"
          loading={running}
          onClick={() => {
            void handleRun();
          }}
        >
          <Stethoscope aria-hidden="true" focusable="false" />
          <span>{running ? t('advanced.doctor.running') : t('advanced.doctor.runBtn')}</span>
        </Button>
      </FrameHeader>
      <FramePanel className="space-y-4">
        {error ? (
          <Alert variant="error">
            <ShieldAlert aria-hidden="true" focusable="false" />
            <span>{error}</span>
          </Alert>
        ) : null}

        <div className="space-y-2">
          <label htmlFor={peerInputId} className="text-ink block text-sm font-medium">
            {t('advanced.doctor.peerLabel')}
          </label>
          <div className="flex flex-col gap-2 sm:flex-row">
            <input
              id={peerInputId}
              type="text"
              value={peerAddr}
              onChange={(e) => setPeerAddr(e.target.value)}
              placeholder="192.168.1.40:4668"
              spellCheck={false}
              className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm sm:max-w-xs"
            />
            {remoteNodes.length > 0 ? (
              <div className="flex flex-wrap items-center gap-1.5">
                {remoteNodes.map((n) => (
                  <Button
                    key={n.node_id}
                    variant="secondary"
                    size="xs"
                    onClick={() => setPeerAddr(n.last_lan_addr ?? '')}
                  >
                    {n.display_name}
                  </Button>
                ))}
              </div>
            ) : null}
          </div>
          <p className="text-ink-secondary text-xs leading-relaxed">
            {t('advanced.doctor.peerHelp')}
          </p>
        </div>

        {report ? (
          <div className="border-border-subtle space-y-4 border-t pt-4">
            <div className="flex flex-wrap items-center gap-2">
              <Badge variant={report.desktop_detected ? 'success' : 'secondary'} size="sm">
                {report.desktop_detected
                  ? t('advanced.doctor.desktopDetected')
                  : t('advanced.doctor.desktopNotDetected')}
              </Badge>
              <Badge
                variant={report.desktop_engine_session_active ? 'success' : 'secondary'}
                size="sm"
              >
                {report.desktop_engine_session_active
                  ? t('advanced.doctor.desktopBridgeActive')
                  : t('advanced.doctor.desktopBridgeInactive')}
              </Badge>
              <Badge variant={report.mdns_enabled ? 'info' : 'secondary'} size="sm">
                {report.mdns_enabled
                  ? t('advanced.doctor.mdnsOn')
                  : t('advanced.doctor.mdnsOff')}
              </Badge>
            </div>

            <div className="grid gap-3 md:grid-cols-2">
              {report.engines.map((eng) => (
                <div
                  key={`${eng.engine}-${eng.port}`}
                  className="border-border bg-surface-subtle space-y-2 rounded-xl border p-3.5"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-ink font-mono text-xs font-semibold">
                      {eng.engine === 'llama_cpp' ? 'llama-server' : 'ollama serve'} ({eng.host}:
                      {eng.port})
                    </span>
                    <TrafficLightBadge
                      size="sm"
                      tone={eng.auth_required ? 'warning' : checkTone(eng.status)}
                      label={
                        eng.auth_required
                          ? t('advanced.doctor.engineAuthRequired')
                          : t(`advanced.doctor.checkStatus.${eng.status}`)
                      }
                    />
                  </div>
                  <p className="text-ink-secondary text-xs">
                    {t('advanced.doctor.engineModels', {
                      count: eng.models_count,
                      source: eng.port_source,
                    })}
                  </p>
                  {eng.error ? (
                    <p className="text-no-fit-text text-xs break-all">{eng.error}</p>
                  ) : null}
                </div>
              ))}
            </div>

            {report.peer_check ? (
              <Alert variant={report.peer_check.reachable ? 'success' : 'warning'}>
                <div className="space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <TrafficLightBadge
                      size="sm"
                      tone={checkTone(report.peer_check.status)}
                      label={
                        report.peer_check.reachable
                          ? t('advanced.doctor.peerReachable')
                          : t('advanced.doctor.peerUnreachable')
                      }
                    />
                    <code className="font-mono text-xs">{report.peer_check.target}</code>
                    {report.peer_check.connect_ms !== null &&
                    report.peer_check.connect_ms !== undefined ? (
                      <span className="font-mono text-xs">
                        {formatMs(report.peer_check.connect_ms, i18n.language)}
                      </span>
                    ) : null}
                  </div>
                  <p className="text-xs leading-relaxed">{report.peer_check.detail}</p>
                  {report.peer_check.firewall_hint ? (
                    <p className="text-xs font-medium leading-relaxed">
                      {report.peer_check.firewall_hint}
                    </p>
                  ) : null}
                </div>
              </Alert>
            ) : null}

            {report.recommendations.length > 0 ? (
              <div className="space-y-1.5">
                <h3 className="text-ink text-xs font-semibold tracking-wide uppercase">
                  {t('advanced.doctor.recommendationsTitle')}
                </h3>
                <ul className="text-ink-secondary list-disc space-y-1 pl-5 text-xs leading-relaxed">
                  {report.recommendations.map((rec, idx) => (
                    <li key={idx}>{rec}</li>
                  ))}
                </ul>
              </div>
            ) : null}
          </div>
        ) : (
          <p className="text-ink-secondary text-sm">{t('advanced.doctor.empty')}</p>
        )}
      </FramePanel>
    </Frame>
  );
}
