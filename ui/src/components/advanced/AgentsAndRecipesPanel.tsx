import { Check, Code2, Copy, KeyRound, Pencil, Plus, ShieldAlert, Trash2 } from 'lucide-react';
import { useEffect, useId, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Alert } from '@/components/ui/Alert';
import { Badge, TrafficLightBadge } from '@/components/ui/Badge';
import { Button } from '@/components/ui/Button';
import { Dialog } from '@/components/ui/Dialog';
import { Frame, FrameDescription, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/Frame';
import { SegmentedControl } from '@/components/ui/SegmentedControl';
import type { AgentSummary, ModelAliasRule, NodeCardView } from '@/lib/api';
import { generateAgentRecipe, SAFE_8GB_GPU_MAX_TOKENS, type RecipeTarget } from '@/lib/recipes';

type CopyState = 'idle' | 'copying' | 'copied' | 'failed';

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

const RECIPE_TARGETS: RecipeTarget[] = ['opencode', 'continue', 'cline', 'open_webui', 'generic'];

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
  const idInputId = useId();
  const labelInputId = useId();
  const maxTokensInputId = useId();
  const modelInputId = useId();
  const editLabelId = useId();
  const editMaxTokensId = useId();
  const editModelId = useId();
  const modelListId = useId();

  const [createOpen, setCreateOpen] = useState(false);
  const [newId, setNewId] = useState('');
  const [newLabel, setNewLabel] = useState('');
  const [newMaxTokens, setNewMaxTokens] = useState(String(SAFE_8GB_GPU_MAX_TOKENS));
  const [newPinnedModel, setNewPinnedModel] = useState('');
  const [formError, setFormError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const [oneTimeSecret, setOneTimeSecret] = useState<{ agentId: string; apiKey: string } | null>(
    null,
  );
  const [secretCopyState, setSecretCopyState] = useState<CopyState>('idle');
  const secretCodeRef = useRef<HTMLElement | null>(null);

  const [editTarget, setEditTarget] = useState<AgentSummary | null>(null);
  const [editLabel, setEditLabel] = useState('');
  const [editMaxTokens, setEditMaxTokens] = useState('');
  const [editPinnedModel, setEditPinnedModel] = useState('');

  const [revokeTarget, setRevokeTarget] = useState<AgentSummary | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<AgentSummary | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const [recipeAgent, setRecipeAgent] = useState<AgentSummary | null>(null);
  const [recipeTab, setRecipeTab] = useState<RecipeTarget>('opencode');
  const [recipeCopyState, setRecipeCopyState] = useState<CopyState>('idle');
  const recipeCodeRef = useRef<HTMLElement | null>(null);

  const [announcement, setAnnouncement] = useState('');
  const secretTimerRef = useRef<number | null>(null);
  const recipeTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (secretTimerRef.current !== null) {
        window.clearTimeout(secretTimerRef.current);
      }
      if (recipeTimerRef.current !== null) {
        window.clearTimeout(recipeTimerRef.current);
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

  const copyTextWithFallback = async (
    text: string,
    codeEl: HTMLElement | null,
    setState: (s: CopyState) => void,
    timerRef: { current: number | null },
  ) => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
    }
    setState('copying');
    try {
      if (!navigator.clipboard || typeof navigator.clipboard.writeText !== 'function') {
        throw new Error('Clipboard unavailable');
      }
      await navigator.clipboard.writeText(text);
      setState('copied');
      setAnnouncement(t('advanced.agents.copiedAnnounce'));
    } catch {
      if (codeEl && typeof window.getSelection === 'function') {
        const sel = window.getSelection();
        if (sel) {
          const range = document.createRange();
          range.selectNodeContents(codeEl);
          sel.removeAllRanges();
          sel.addRange(range);
        }
      }
      setState('failed');
      setAnnouncement(t('advanced.agents.copyFailedAnnounce'));
    }
    timerRef.current = window.setTimeout(() => setState('idle'), 2400);
  };

  const openCreate = () => {
    setNewId('');
    setNewLabel('');
    setNewMaxTokens(String(SAFE_8GB_GPU_MAX_TOKENS));
    setNewPinnedModel('');
    setFormError(null);
    setCreateOpen(true);
  };

  const handleCreate = async () => {
    const slug = newId.trim().toLowerCase();
    if (!/^[a-z0-9][a-z0-9_-]{0,63}$/.test(slug)) {
      setFormError(t('advanced.agents.errorInvalidSlug'));
      return;
    }
    let cap: number | null = null;
    if (newMaxTokens.trim() !== '') {
      const parsed = Number.parseInt(newMaxTokens.trim(), 10);
      if (!Number.isFinite(parsed) || parsed < 1 || parsed > 1_048_576) {
        setFormError(t('advanced.agents.errorInvalidMaxTokens'));
        return;
      }
      cap = parsed;
    }
    setBusy(true);
    setFormError(null);
    try {
      const apiKey = await onCreateAgent({
        id: slug,
        label: newLabel.trim() || slug,
        pinned_model: newPinnedModel.trim() || null,
        max_tokens_cap: cap,
      });
      setOneTimeSecret({ agentId: slug, apiKey });
      setSecretCopyState('idle');
      setCreateOpen(false);
    } catch (err) {
      setFormError(err instanceof Error ? err.message : t('app.genericError'));
    } finally {
      setBusy(false);
    }
  };

  const openEdit = (agent: AgentSummary) => {
    setEditTarget(agent);
    setEditLabel(agent.label);
    setEditMaxTokens(agent.max_tokens_cap ? String(agent.max_tokens_cap) : '');
    setEditPinnedModel(agent.pinned_model ?? '');
    setFormError(null);
  };

  const handleSaveEdit = async () => {
    if (!editTarget) {
      return;
    }
    if (!editLabel.trim()) {
      setFormError(t('advanced.agents.errorEmptyLabel'));
      return;
    }
    let cap: number | null = null;
    if (editMaxTokens.trim() !== '') {
      const parsed = Number.parseInt(editMaxTokens.trim(), 10);
      if (!Number.isFinite(parsed) || parsed < 1 || parsed > 1_048_576) {
        setFormError(t('advanced.agents.errorInvalidMaxTokens'));
        return;
      }
      cap = parsed;
    }
    setBusy(true);
    setFormError(null);
    try {
      await onUpdateAgent(editTarget.id, {
        label: editLabel.trim(),
        pinned_model: editPinnedModel.trim() || null,
        max_tokens_cap: cap,
      });
      setEditTarget(null);
    } catch (err) {
      setFormError(err instanceof Error ? err.message : t('app.genericError'));
    } finally {
      setBusy(false);
    }
  };

  const activeRecipe = useMemo(() => {
    if (!recipeAgent) {
      return null;
    }
    const knownKey =
      oneTimeSecret && oneTimeSecret.agentId === recipeAgent.id
        ? oneTimeSecret.apiKey
        : `${recipeAgent.key_prefix}…`;
    return generateAgentRecipe(recipeTab, {
      endpointUrl,
      apiKey: knownKey,
      model: recipeAgent.pinned_model || 'auto',
      maxTokens: recipeAgent.max_tokens_cap ?? SAFE_8GB_GPU_MAX_TOKENS,
    });
  }, [endpointUrl, oneTimeSecret, recipeAgent, recipeTab]);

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
          <Button variant="default" size="sm" onClick={openCreate}>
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
                      onClick={() => {
                        setRecipeAgent(agent);
                        setRecipeTab('opencode');
                        setRecipeCopyState('idle');
                      }}
                    >
                      <Code2 aria-hidden="true" focusable="false" />
                      <span>{t('advanced.agents.copyConfigBtn')}</span>
                    </Button>
                    <Button variant="outline" size="xs" onClick={() => openEdit(agent)}>
                      <Pencil aria-hidden="true" focusable="false" />
                      <span>{t('advanced.agents.editBtn')}</span>
                    </Button>
                    {agent.status === 'active' ? (
                      <Button
                        variant="danger"
                        size="xs"
                        onClick={() => {
                          setActionError(null);
                          setRevokeTarget(agent);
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
                        setDeleteTarget(agent);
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

      {/* Create Agent Dialog */}
      <Dialog
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        title={t('advanced.agents.createTitle')}
        description={t('advanced.agents.createDescription')}
        closeLabel={t('pairing.close')}
        footer={
          <>
            <Button variant="outline" onClick={() => setCreateOpen(false)}>
              {t('nodes.revokeDialog.cancel')}
            </Button>
            <Button
              variant="default"
              loading={busy}
              onClick={() => {
                void handleCreate();
              }}
            >
              {t('advanced.agents.createSubmitBtn')}
            </Button>
          </>
        }
      >
        <div className="space-y-4">
          {formError ? (
            <Alert variant="error">
              <span>{formError}</span>
            </Alert>
          ) : null}
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="space-y-1.5">
              <label htmlFor={idInputId} className="text-ink block text-sm font-medium">
                {t('advanced.agents.idLabel')}
              </label>
              <input
                id={idInputId}
                type="text"
                value={newId}
                onChange={(e) => setNewId(e.target.value)}
                placeholder="opencode"
                spellCheck={false}
                className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm"
              />
            </div>
            <div className="space-y-1.5">
              <label htmlFor={labelInputId} className="text-ink block text-sm font-medium">
                {t('advanced.agents.labelLabel')}
              </label>
              <input
                id={labelInputId}
                type="text"
                value={newLabel}
                onChange={(e) => setNewLabel(e.target.value)}
                placeholder="OpenCode CLI"
                className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 text-sm"
              />
            </div>
          </div>
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="space-y-1.5">
              <label htmlFor={maxTokensInputId} className="text-ink block text-sm font-medium">
                {t('advanced.agents.maxTokensLabel')}
              </label>
              <input
                id={maxTokensInputId}
                type="number"
                min={1}
                max={1048576}
                value={newMaxTokens}
                onChange={(e) => setNewMaxTokens(e.target.value)}
                placeholder="1024"
                className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm"
              />
              <p className="text-ink-secondary text-xs leading-relaxed">
                {t('advanced.agents.maxTokensHelp')}
              </p>
            </div>
            <div className="space-y-1.5">
              <label htmlFor={modelInputId} className="text-ink block text-sm font-medium">
                {t('advanced.agents.pinnedModelLabel')}
              </label>
              <input
                id={modelInputId}
                type="text"
                list={modelListId}
                value={newPinnedModel}
                onChange={(e) => setNewPinnedModel(e.target.value)}
                placeholder="auto"
                spellCheck={false}
                className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm"
              />
            </div>
          </div>
        </div>
      </Dialog>

      {/* Edit Agent Dialog */}
      <Dialog
        open={editTarget !== null}
        onClose={() => setEditTarget(null)}
        title={t('advanced.agents.editTitle')}
        closeLabel={t('pairing.close')}
        footer={
          <>
            <Button variant="outline" onClick={() => setEditTarget(null)}>
              {t('nodes.revokeDialog.cancel')}
            </Button>
            <Button
              variant="default"
              loading={busy}
              onClick={() => {
                void handleSaveEdit();
              }}
            >
              {t('advanced.agents.saveEditBtn')}
            </Button>
          </>
        }
      >
        <div className="space-y-4">
          {formError ? (
            <Alert variant="error">
              <span>{formError}</span>
            </Alert>
          ) : null}
          <div className="space-y-1.5">
            <label htmlFor={editLabelId} className="text-ink block text-sm font-medium">
              {t('advanced.agents.labelLabel')}
            </label>
            <input
              id={editLabelId}
              type="text"
              value={editLabel}
              onChange={(e) => setEditLabel(e.target.value)}
              className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 text-sm"
            />
          </div>
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="space-y-1.5">
              <label htmlFor={editMaxTokensId} className="text-ink block text-sm font-medium">
                {t('advanced.agents.maxTokensLabel')}
              </label>
              <input
                id={editMaxTokensId}
                type="number"
                min={1}
                max={1048576}
                value={editMaxTokens}
                onChange={(e) => setEditMaxTokens(e.target.value)}
                placeholder="1024"
                className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm"
              />
            </div>
            <div className="space-y-1.5">
              <label htmlFor={editModelId} className="text-ink block text-sm font-medium">
                {t('advanced.agents.pinnedModelLabel')}
              </label>
              <input
                id={editModelId}
                type="text"
                list={modelListId}
                value={editPinnedModel}
                onChange={(e) => setEditPinnedModel(e.target.value)}
                placeholder="auto"
                spellCheck={false}
                className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm"
              />
            </div>
          </div>
        </div>
      </Dialog>

      {/* Copyable Recipes Dialog */}
      <Dialog
        open={recipeAgent !== null}
        onClose={() => setRecipeAgent(null)}
        title={t('advanced.recipes.title')}
        description={
          recipeAgent
            ? t('advanced.recipes.description', { label: recipeAgent.label })
            : undefined
        }
        closeLabel={t('pairing.close')}
        footer={
          <Button variant="outline" onClick={() => setRecipeAgent(null)}>
            {t('pairing.close')}
          </Button>
        }
      >
        {recipeAgent && activeRecipe ? (
          <div className="space-y-4">
            <SegmentedControl<RecipeTarget>
              compact
              className="flex-wrap"
              value={recipeTab}
              onChange={(next) => {
                setRecipeTab(next);
                setRecipeCopyState('idle');
              }}
              ariaLabel={t('advanced.recipes.tabsLabel')}
              options={RECIPE_TARGETS.map((target) => ({
                value: target,
                label: t(`advanced.recipes.targets.${target}`),
              }))}
            />

            <Alert variant="info">
              <span className="text-xs leading-relaxed">
                {t('advanced.recipes.safe8gbNote', {
                  maxTokens: activeRecipe.effectiveMaxTokens,
                })}
              </span>
            </Alert>

            <div className="border-border bg-surface-subtle space-y-2 rounded-lg border p-3.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <Badge variant="outline" size="sm" className="font-mono uppercase">
                  {activeRecipe.format}
                </Badge>
                <Button
                  variant="outline"
                  size="xs"
                  data-copy-state={recipeCopyState}
                  onClick={() => {
                    void copyTextWithFallback(
                      activeRecipe.content,
                      recipeCodeRef.current,
                      setRecipeCopyState,
                      recipeTimerRef,
                    );
                  }}
                >
                  {recipeCopyState === 'copied' ? (
                    <Check aria-hidden="true" focusable="false" />
                  ) : (
                    <Copy aria-hidden="true" focusable="false" />
                  )}
                  <span>
                    {recipeCopyState === 'copied'
                      ? t('endpoint.copied')
                      : recipeCopyState === 'failed'
                        ? t('endpoint.copyFailed')
                        : t('advanced.recipes.copyBtn')}
                  </span>
                </Button>
              </div>
              <pre className="overflow-x-auto text-xs leading-relaxed">
                <code ref={recipeCodeRef} className="text-ink font-mono select-all">
                  {activeRecipe.content}
                </code>
              </pre>
            </div>
          </div>
        ) : null}
      </Dialog>

      {/* Revoke Agent Confirmation */}
      <Dialog
        open={revokeTarget !== null}
        onClose={() => {
          setActionError(null);
          setRevokeTarget(null);
        }}
        title={t('advanced.agents.revokeConfirmTitle')}
        closeLabel={t('pairing.close')}
        footer={
          <>
            <Button
              variant="outline"
              onClick={() => {
                setActionError(null);
                setRevokeTarget(null);
              }}
            >
              {t('nodes.revokeDialog.cancel')}
            </Button>
            <Button
              variant="danger"
              loading={busy}
              onClick={() => {
                if (!revokeTarget) {
                  return;
                }
                const targetId = revokeTarget.id;
                setBusy(true);
                setActionError(null);
                void (async () => {
                  try {
                    await onRevokeAgent(targetId);
                    setRevokeTarget(null);
                  } catch (err) {
                    setActionError(err instanceof Error ? err.message : t('app.genericError'));
                  } finally {
                    setBusy(false);
                  }
                })();
              }}
            >
              {t('advanced.agents.revokeBtn')}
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
            {revokeTarget
              ? t('advanced.agents.revokeConfirmBody', {
                  label: revokeTarget.label,
                  id: revokeTarget.id,
                })
              : null}
          </p>
        </div>
      </Dialog>

      {/* Delete Agent Confirmation */}
      <Dialog
        open={deleteTarget !== null}
        onClose={() => {
          setActionError(null);
          setDeleteTarget(null);
        }}
        title={t('advanced.agents.deleteConfirmTitle')}
        closeLabel={t('pairing.close')}
        footer={
          <>
            <Button
              variant="outline"
              onClick={() => {
                setActionError(null);
                setDeleteTarget(null);
              }}
            >
              {t('nodes.revokeDialog.cancel')}
            </Button>
            <Button
              variant="danger"
              loading={busy}
              onClick={() => {
                if (!deleteTarget) {
                  return;
                }
                const targetId = deleteTarget.id;
                setBusy(true);
                setActionError(null);
                void (async () => {
                  try {
                    await onDeleteAgent(targetId);
                    setDeleteTarget(null);
                  } catch (err) {
                    setActionError(err instanceof Error ? err.message : t('app.genericError'));
                  } finally {
                    setBusy(false);
                  }
                })();
              }}
            >
              {t('advanced.agents.deleteBtn')}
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
            {deleteTarget
              ? t('advanced.agents.deleteConfirmBody', {
                  label: deleteTarget.label,
                  id: deleteTarget.id,
                })
              : null}
          </p>
        </div>
      </Dialog>
    </>
  );
}
