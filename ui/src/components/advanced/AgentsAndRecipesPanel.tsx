import { Check, Code2, Copy, KeyRound, Pencil, Plus, ShieldAlert, Trash2 } from 'lucide-react';
import { useEffect, useId, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { AgentFormDialog } from '@/components/advanced/AgentFormDialog';
import {
  AgentRecipesDialog,
  copyTextWithFallback,
  type CopyState,
} from '@/components/advanced/AgentRecipesDialog';
import { Alert } from '@/components/ui/Alert';
import { Badge, TrafficLightBadge } from '@/components/ui/Badge';
import { Button } from '@/components/ui/Button';
import { Dialog } from '@/components/ui/Dialog';
import { Frame, FrameDescription, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/Frame';
import type { AgentSummary, ModelAliasRule, NodeCardView } from '@/lib/api';

export interface AgentsAndRecipesPanelProps {
  endpointUrl: string;
  agents: AgentSummary[];
  nodes: NodeCardView[];
  modelAliases: ModelAliasRule[];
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
}

type ConfirmAction = { kind: 'revoke' | 'delete'; agent: AgentSummary };

export function AgentsAndRecipesPanel({
  endpointUrl,
  agents,
  nodes,
  modelAliases,
  onCreateAgent,
  onUpdateAgent,
  onRevokeAgent,
  onDeleteAgent,
}: AgentsAndRecipesPanelProps) {
  const { t } = useTranslation();
  const modelListId = useId();

  const [createOpen, setCreateOpen] = useState(false);
  const [editTarget, setEditTarget] = useState<AgentSummary | null>(null);
  const [recipeAgent, setRecipeAgent] = useState<AgentSummary | null>(null);
  const [confirmAction, setConfirmAction] = useState<ConfirmAction | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionBusy, setActionBusy] = useState(false);

  const [oneTimeSecret, setOneTimeSecret] = useState<{ agentId: string; apiKey: string } | null>(
    null,
  );
  const [secretCopyState, setSecretCopyState] = useState<CopyState>('idle');
  const secretCodeRef = useRef<HTMLElement | null>(null);
  const secretTimerRef = useRef<number | null>(null);
  const [announcement, setAnnouncement] = useState('');

  useEffect(() => {
    return () => {
      if (secretTimerRef.current !== null) {
        window.clearTimeout(secretTimerRef.current);
      }
    };
  }, []);

  const modelSuggestions = useMemo(() => {
    const items = new Set<string>(['auto', 'speedia/fast', 'speedia/heavy']);
    for (const alias of modelAliases) {
      items.add(alias.alias);
    }
    for (const node of nodes) {
      for (const m of node.models) {
        items.add(m.id);
      }
    }
    return Array.from(items).sort();
  }, [modelAliases, nodes]);

  const closeConfirm = () => {
    setActionError(null);
    setConfirmAction(null);
  };

  const handleConfirmSubmit = () => {
    if (!confirmAction) {
      return;
    }
    const { kind, agent } = confirmAction;
    setActionBusy(true);
    setActionError(null);
    void (async () => {
      try {
        if (kind === 'revoke') {
          await onRevokeAgent(agent.id);
        } else {
          await onDeleteAgent(agent.id);
        }
        setOneTimeSecret((prev) => (prev?.agentId === agent.id ? null : prev));
        setConfirmAction(null);
      } catch (err) {
        setActionError(err instanceof Error ? err.message : t('app.genericError'));
      } finally {
        setActionBusy(false);
      }
    })();
  };

  return (
    <>
      <datalist id={modelListId}>
        {modelSuggestions.map((m) => (
          <option key={m} value={m} />
        ))}
      </datalist>

      <Frame id="advanced-agents">
        <FrameHeader className="flex-row flex-wrap items-center justify-between gap-3">
          <div className="space-y-1">
            <FrameTitle>{t('advanced.agents.title')}</FrameTitle>
            <FrameDescription>{t('advanced.agents.description')}</FrameDescription>
          </div>
          <Button variant="default" size="sm" onClick={() => setCreateOpen(true)}>
            <Plus aria-hidden="true" focusable="false" />
            <span>{t('advanced.agents.addBtn')}</span>
          </Button>
        </FrameHeader>
        <FramePanel className="space-y-4">
          {oneTimeSecret ? (
            <Alert variant="warning" className="space-y-2">
              <ShieldAlert aria-hidden="true" focusable="false" />
              <div className="space-y-2">
                <p className="font-semibold">
                  {t('advanced.agents.oneTimeTitle', { id: oneTimeSecret.agentId })}
                </p>
                <p className="text-xs leading-relaxed">{t('advanced.agents.oneTimeBody')}</p>
                <div className="border-tight-border bg-surface-elevated flex flex-col gap-2 rounded-lg border p-3 sm:flex-row sm:items-center sm:justify-between">
                  <code
                    ref={secretCodeRef}
                    className="text-ink min-w-0 font-mono text-xs font-semibold break-all select-all"
                  >
                    {oneTimeSecret.apiKey}
                  </code>
                  <div className="flex shrink-0 flex-wrap items-center gap-2">
                    <Button
                      variant="outline"
                      size="xs"
                      data-copy-state={secretCopyState}
                      onClick={() => {
                        void copyTextWithFallback(
                          oneTimeSecret.apiKey,
                          secretCodeRef.current,
                          setSecretCopyState,
                          secretTimerRef,
                          setAnnouncement,
                          t('advanced.agents.copiedAnnounce'),
                          t('advanced.agents.copyFailedAnnounce'),
                        );
                      }}
                    >
                      {secretCopyState === 'copied' ? (
                        <Check aria-hidden="true" focusable="false" />
                      ) : (
                        <Copy aria-hidden="true" focusable="false" />
                      )}
                      <span>
                        {secretCopyState === 'copied'
                          ? t('endpoint.copied')
                          : secretCopyState === 'failed'
                            ? t('endpoint.copyFailed')
                            : t('advanced.agents.copyKeyBtn')}
                      </span>
                    </Button>
                    <Button
                      variant="ghost"
                      size="xs"
                      onClick={() => setOneTimeSecret(null)}
                    >
                      {t('advanced.agents.dismissSecretBtn')}
                    </Button>
                  </div>
                </div>
              </div>
            </Alert>
          ) : null}

          {agents.length === 0 ? (
            <p className="text-ink-secondary text-sm">{t('advanced.agents.empty')}</p>
          ) : (
            <div className="divide-border-subtle divide-y">
              {agents.map((agent) => (
                <div
                  key={agent.id}
                  className="flex flex-col gap-3 py-3.5 first:pt-0 last:pb-0 sm:flex-row sm:items-start sm:justify-between"
                >
                  <div className="min-w-0 space-y-1.5">
                    <div className="flex flex-wrap items-center gap-2">
                      <KeyRound className="text-accent size-4 shrink-0" aria-hidden="true" focusable="false" />
                      <h3 className="text-ink text-sm font-semibold">{agent.label}</h3>
                      <TrafficLightBadge
                        size="sm"
                        tone={agent.status === 'active' ? 'success' : 'error'}
                        label={t(`advanced.agents.status.${agent.status}`)}
                      />
                    </div>
                    <div className="text-ink-secondary flex flex-wrap items-center gap-2 text-xs">
                      <code className="font-mono break-all select-all">{agent.key_prefix}</code>
                      <span>·</span>
                      <span>
                        {t('advanced.agents.maxTokensBadge', {
                          value: agent.max_tokens_cap ?? t('advanced.agents.unlimited'),
                        })}
                      </span>
                      {agent.pinned_model ? (
                        <>
                          <span>·</span>
                          <Badge variant="outline" size="sm" className="font-mono">
                            {agent.pinned_model}
                          </Badge>
                        </>
                      ) : null}
                      <span>·</span>
                      <span>
                        {t('advanced.agents.requestsSummary', {
                          total: agent.requests_total,
                          errors: agent.requests_err,
                        })}
                      </span>
                    </div>
                  </div>

                  <div className="flex shrink-0 flex-wrap items-center gap-2">
                    <Button
                      variant="outline"
                      size="xs"
                      onClick={() => setRecipeAgent(agent)}
                    >
                      <Code2 aria-hidden="true" focusable="false" />
                      <span>{t('advanced.agents.copyConfigBtn')}</span>
                    </Button>
                    <Button variant="outline" size="xs" onClick={() => setEditTarget(agent)}>
                      <Pencil aria-hidden="true" focusable="false" />
                      <span>{t('advanced.agents.editBtn')}</span>
                    </Button>
                    {agent.status === 'active' ? (
                      <Button
                        variant="danger"
                        size="xs"
                        onClick={() => {
                          setActionError(null);
                          setConfirmAction({ kind: 'revoke', agent });
                        }}
                      >
                        {t('advanced.agents.revokeBtn')}
                      </Button>
                    ) : null}
                    <Button
                      variant="ghost"
                      size="xs"
                      onClick={() => {
                        setActionError(null);
                        setConfirmAction({ kind: 'delete', agent });
                      }}
                    >
                      <Trash2 aria-hidden="true" focusable="false" />
                      <span>{t('advanced.agents.deleteBtn')}</span>
                    </Button>
                  </div>
                </div>
              ))}
            </div>
          )}

          <div className="sr-only" aria-live="polite">
            {announcement}
          </div>
        </FramePanel>
      </Frame>

      <AgentFormDialog
        mode="create"
        open={createOpen}
        modelListId={modelListId}
        onClose={() => setCreateOpen(false)}
        onSubmit={async (payload) => {
          const apiKey = await onCreateAgent(payload);
          setOneTimeSecret({ agentId: payload.id, apiKey });
          setSecretCopyState('idle');
        }}
      />

      <AgentFormDialog
        mode="edit"
        agent={editTarget}
        modelListId={modelListId}
        onClose={() => setEditTarget(null)}
        onSubmit={onUpdateAgent}
      />

      <AgentRecipesDialog
        agent={recipeAgent}
        endpointUrl={endpointUrl}
        oneTimeSecret={oneTimeSecret}
        onClose={() => setRecipeAgent(null)}
        onAnnounce={setAnnouncement}
      />

      <Dialog
        open={confirmAction !== null}
        onClose={closeConfirm}
        title={
          confirmAction?.kind === 'revoke'
            ? t('advanced.agents.revokeConfirmTitle')
            : t('advanced.agents.deleteConfirmTitle')
        }
        closeLabel={t('pairing.close')}
        footer={
          <>
            <Button variant="outline" onClick={closeConfirm}>
              {t('nodes.revokeDialog.cancel')}
            </Button>
            <Button variant="danger" loading={actionBusy} onClick={handleConfirmSubmit}>
              {confirmAction?.kind === 'revoke'
                ? t('advanced.agents.revokeBtn')
                : t('advanced.agents.deleteBtn')}
            </Button>
          </>
        }
      >
        <div className="space-y-3">
          {actionError ? (
            <Alert variant="error">
              <ShieldAlert aria-hidden="true" focusable="false" />
              <span>{actionError}</span>
            </Alert>
          ) : null}
          <p className="text-ink-secondary text-sm leading-relaxed">
            {confirmAction
              ? t(
                  confirmAction.kind === 'revoke'
                    ? 'advanced.agents.revokeConfirmBody'
                    : 'advanced.agents.deleteConfirmBody',
                  {
                    label: confirmAction.agent.label,
                    id: confirmAction.agent.id,
                  },
                )
              : null}
          </p>
        </div>
      </Dialog>
    </>
  );
}
