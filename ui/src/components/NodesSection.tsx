import { Clock, Link2, Pause, Play, Plus, Server, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Alert } from '@/components/ui/Alert';
import { Badge, TrafficLightBadge, type TrafficTone } from '@/components/ui/Badge';
import { Button } from '@/components/ui/Button';
import { Dialog } from '@/components/ui/Dialog';
import { Empty } from '@/components/ui/Empty';
import { Frame, FrameDescription, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/Frame';
import type { NetVerdict, NodeCardView, NodeRuntimeState } from '@/lib/api';
import { formatMs } from '@/lib/format';

export interface NodesSectionProps {
  nodes: NodeCardView[];
  busyNodeId: string | null;
  onAddPc: () => void;
  onPauseToggle: (node: NodeCardView) => void;
  onRevoke: (node: NodeCardView) => void;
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

export function NodesSection({
  nodes,
  busyNodeId,
  onAddPc,
  onPauseToggle,
  onRevoke,
}: NodesSectionProps) {
  const { t, i18n } = useTranslation();
  const [confirmRevoke, setConfirmRevoke] = useState<NodeCardView | null>(null);

  const visibleNodes = nodes.filter((n) => n.peer_status !== 'revoked');
  const hasRemoteNodes = visibleNodes.some((n) => !n.is_local);

  return (
    <>
      <Frame>
        <FrameHeader className="flex-row flex-wrap items-center justify-between gap-3">
          <div className="space-y-1">
            <FrameTitle>{t('nodes.title')}</FrameTitle>
            <FrameDescription>{t('nodes.description')}</FrameDescription>
          </div>
          <Button variant="default" size="sm" onClick={onAddPc}>
            <Plus aria-hidden="true" focusable="false" />
            <span>{t('nodes.addPc')}</span>
          </Button>
        </FrameHeader>
        <FramePanel className="space-y-4">
          {visibleNodes.length > 0 ? (
            <div className="grid gap-4 md:grid-cols-2">
              {visibleNodes.map((node) => {
                const isPaused = node.state === 'paused';
                const isBusy = busyNodeId === node.node_id;
                const rtt = node.rtt_passive_ms ?? node.rtt_ms;

                return (
                  <article
                    key={node.node_id}
                    className="coss-card flex min-w-0 flex-col gap-3 p-4"
                  >
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="min-w-0 space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <Server className="text-accent size-4 shrink-0" aria-hidden="true" focusable="false" />
                          <h3 className="text-ink truncate text-sm font-semibold">{node.display_name}</h3>
                        </div>
                        <p className="text-ink-secondary font-mono text-xs break-all select-all">
                          {node.node_id}
                          {node.last_lan_addr ? ` · ${node.last_lan_addr}` : ''}
                        </p>
                      </div>

                      <div className="flex flex-wrap items-center gap-1.5">
                        <Badge variant={node.is_local ? 'info' : 'secondary'} size="sm">
                          {node.is_local ? t('nodes.localBadge') : t('nodes.remoteBadge')}
                        </Badge>
                        {node.is_local &&
                        node.state !== 'paused' &&
                        node.state !== 'loading' &&
                        node.local_engine_hint === 'no_engine_running' ? (
                          <Badge variant="info" size="sm">
                            <Clock aria-hidden="true" focusable="false" />
                            <span>{t('nodes.localHint.standbyBadge')}</span>
                          </Badge>
                        ) : node.is_local &&
                          node.state !== 'paused' &&
                          node.state !== 'loading' &&
                          node.local_engine_hint === 'desktop_auth_required' ? (
                          <TrafficLightBadge
                            size="sm"
                            tone="warning"
                            label={t('nodes.localHint.authRequiredBadge')}
                          />
                        ) : node.is_local &&
                          node.state !== 'paused' &&
                          node.state !== 'loading' &&
                          node.local_engine_hint === 'desktop_bridge_ready' ? (
                          <>
                            <TrafficLightBadge
                              size="sm"
                              tone="success"
                              label={t('nodes.state.ready')}
                            />
                            <Badge variant="secondary" size="sm">
                              <Link2 aria-hidden="true" focusable="false" />
                              <span>{t('nodes.localHint.desktopBridgeBadge')}</span>
                            </Badge>
                          </>
                        ) : node.is_local &&
                          node.state !== 'paused' &&
                          node.state !== 'loading' &&
                          node.local_engine_hint === 'ready' ? (
                          <TrafficLightBadge
                            size="sm"
                            tone="success"
                            label={t('nodes.state.ready')}
                          />
                        ) : (
                          <TrafficLightBadge
                            size="sm"
                            tone={stateTone(node.state)}
                            label={t(`nodes.state.${node.state}`)}
                          />
                        )}
                      </div>
                    </div>

                    <div className="border-border-subtle grid grid-cols-2 gap-3 border-y py-3 text-xs">
                      <div className="space-y-0.5">
                        <span className="text-ink-secondary block">{t('nodes.rttLabel')}</span>
                        <span className="text-ink font-mono font-semibold">
                          {formatMs(rtt, i18n.language)}
                        </span>
                      </div>
                      <div className="space-y-0.5">
                        <span className="text-ink-secondary block">{t('nodes.inFlightLabel')}</span>
                        <span className="text-ink font-mono font-semibold">{node.in_flight}</span>
                      </div>
                    </div>

                    {node.last_bench ? (
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        {node.last_bench.reason === 'skipped_busy' ? (
                          <TrafficLightBadge
                            size="sm"
                            tone="warning"
                            label={t('nodes.benchSkippedBusy')}
                          />
                        ) : (
                          <TrafficLightBadge
                            size="sm"
                            tone={verdictTone(node.last_bench.verdict)}
                            label={t(`bench.verdict.${node.last_bench.verdict}`)}
                          />
                        )}
                      </div>
                    ) : null}

                    <div className="space-y-1.5">
                      <span className="text-ink-secondary block text-xs font-medium">
                        {t('nodes.modelsLabel')}
                      </span>
                      {node.models.length > 0 ? (
                        <div className="flex flex-wrap gap-1.5">
                          {node.models.map((m) => (
                            <Badge key={`${m.engine}-${m.id}`} variant="outline" size="sm" className="font-mono">
                              {m.id}
                            </Badge>
                          ))}
                        </div>
                      ) : node.is_local &&
                        node.state !== 'paused' &&
                        node.local_engine_hint === 'desktop_auth_required' ? (
                        <Alert variant="warning">
                          <span>{t('nodes.localHint.authRequiredMessage')}</span>
                        </Alert>
                      ) : node.is_local &&
                        node.state !== 'paused' &&
                        node.local_engine_hint === 'no_engine_running' ? (
                        <p className="text-ink-secondary text-xs leading-relaxed">
                          {t('nodes.localHint.noEngineMessage')}
                        </p>
                      ) : (
                        <p className="text-ink-secondary text-xs">{t('nodes.noModels')}</p>
                      )}
                    </div>

                    <div className="mt-auto flex flex-wrap items-center gap-2 pt-2">
                      <Button
                        variant="outline"
                        size="sm"
                        loading={isBusy}
                        disabled={!node.connected}
                        onClick={() => onPauseToggle(node)}
                      >
                        {isPaused ? (
                          <Play aria-hidden="true" focusable="false" />
                        ) : (
                          <Pause aria-hidden="true" focusable="false" />
                        )}
                        <span>{isPaused ? t('nodes.resume') : t('nodes.pause')}</span>
                      </Button>

                      {!node.is_local ? (
                        <Button
                          variant="danger"
                          size="sm"
                          disabled={isBusy}
                          onClick={() => setConfirmRevoke(node)}
                        >
                          <Trash2 aria-hidden="true" focusable="false" />
                          <span>{t('nodes.revoke')}</span>
                        </Button>
                      ) : null}
                    </div>
                  </article>
                );
              })}
            </div>
          ) : null}

          {!hasRemoteNodes ? (
            <Empty
              title={t('nodes.empty.title')}
              description={t('nodes.empty.description')}
              action={
                <Button variant="outline" size="sm" onClick={onAddPc}>
                  <Plus aria-hidden="true" focusable="false" />
                  <span>{t('nodes.addPc')}</span>
                </Button>
              }
            />
          ) : null}
        </FramePanel>
      </Frame>

      <Dialog
        open={confirmRevoke !== null}
        onClose={() => setConfirmRevoke(null)}
        title={t('nodes.revokeDialog.title')}
        closeLabel={t('pairing.close')}
        footer={
          <>
            <Button variant="outline" onClick={() => setConfirmRevoke(null)}>
              {t('nodes.revokeDialog.cancel')}
            </Button>
            <Button
              variant="danger"
              onClick={() => {
                if (confirmRevoke) {
                  onRevoke(confirmRevoke);
                }
                setConfirmRevoke(null);
              }}
            >
              {t('nodes.revokeDialog.confirm')}
            </Button>
          </>
        }
      >
        <p className="text-ink-secondary text-sm leading-relaxed">
          {confirmRevoke
            ? t('nodes.revokeDialog.body', {
                name: confirmRevoke.display_name,
                id: confirmRevoke.node_id,
              })
            : null}
        </p>
      </Dialog>
    </>
  );
}
