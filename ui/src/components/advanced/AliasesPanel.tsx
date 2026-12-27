import { ArrowDown, ArrowUp, Pencil, Plus, ShieldAlert, Trash2, Wrench } from 'lucide-react';
import { useId, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Alert } from '@/components/ui/Alert';
import { Badge } from '@/components/ui/Badge';
import { Button } from '@/components/ui/Button';
import { Dialog } from '@/components/ui/Dialog';
import { Frame, FrameDescription, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/Frame';
import type { AliasTarget, BuiltinAlias, ModelAliasRule, NodeCardView } from '@/lib/api';

const RESERVED_ALIASES = new Set(['auto', 'speedia/fast', 'speedia/heavy']);

export interface AliasesPanelProps {
  builtinAliases: BuiltinAlias[];
  modelAliases: ModelAliasRule[];
  nodes: NodeCardView[];
  onSaveAliases: (rules: ModelAliasRule[]) => Promise<void>;
}

function targetSupportsTools(target: AliasTarget, nodes: NodeCardView[]): boolean {
  const matchingNodes = target.node_id
    ? nodes.filter((n) => n.node_id === target.node_id)
    : nodes;
  return matchingNodes.some((n) =>
    n.models.some((m) => m.id === target.model && m.supports_tools),
  );
}

export function AliasesPanel({
  builtinAliases,
  modelAliases,
  nodes,
  onSaveAliases,
}: AliasesPanelProps) {
  const { t } = useTranslation();
  const aliasInputId = useId();
  const datalistId = useId();

  const [editorOpen, setEditorOpen] = useState(false);
  const [editingIndex, setEditingIndex] = useState<number | null>(null);
  const [aliasName, setAliasName] = useState('');
  const [targets, setTargets] = useState<AliasTarget[]>([{ node_id: null, model: '' }]);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<number | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);

  const availableNodes = useMemo(
    () => nodes.filter((n) => n.peer_status !== 'revoked'),
    [nodes],
  );

  const knownModels = useMemo(() => {
    const set = new Set<string>();
    for (const node of availableNodes) {
      for (const m of node.models) {
        set.add(m.id);
      }
    }
    return Array.from(set).sort();
  }, [availableNodes]);

  const openCreate = () => {
    setEditingIndex(null);
    setAliasName('');
    setTargets([{ node_id: availableNodes[0]?.node_id ?? null, model: knownModels[0] ?? '' }]);
    setError(null);
    setEditorOpen(true);
  };

  const openEdit = (index: number) => {
    const rule = modelAliases[index];
    if (!rule) {
      return;
    }
    setEditingIndex(index);
    setAliasName(rule.alias);
    setTargets(rule.fallback_chain.map((item) => ({ ...item })));
    setError(null);
    setEditorOpen(true);
  };

  const moveTarget = (idx: number, delta: -1 | 1) => {
    setTargets((prev) => {
      const nextIdx = idx + delta;
      if (nextIdx < 0 || nextIdx >= prev.length) {
        return prev;
      }
      const copy = prev.slice();
      const tmp = copy[idx];
      copy[idx] = copy[nextIdx];
      copy[nextIdx] = tmp;
      return copy;
    });
  };

  const handleSaveEditor = async () => {
    const cleanAlias = aliasName.trim();
    if (!cleanAlias) {
      setError(t('advanced.aliases.errorEmptyAlias'));
      return;
    }
    if (RESERVED_ALIASES.has(cleanAlias.toLowerCase())) {
      setError(t('advanced.aliases.errorReserved'));
      return;
    }
    const cleanTargets: AliasTarget[] = targets
      .map((item) => ({
        node_id: item.node_id && item.node_id.trim() ? item.node_id.trim() : null,
        model: item.model.trim(),
      }))
      .filter((item) => item.model.length > 0);
    if (cleanTargets.length === 0) {
      setError(t('advanced.aliases.errorEmptyChain'));
      return;
    }
    const duplicateIdx = modelAliases.findIndex(
      (rule, idx) => idx !== editingIndex && rule.alias === cleanAlias,
    );
    if (duplicateIdx !== -1) {
      setError(t('advanced.aliases.errorDuplicate'));
      return;
    }

    const nextRules = modelAliases.slice();
    const newRule: ModelAliasRule = {
      alias: cleanAlias,
      fallback_chain: cleanTargets,
    };
    if (editingIndex === null) {
      nextRules.push(newRule);
    } else {
      nextRules[editingIndex] = newRule;
    }

    setSaving(true);
    setError(null);
    try {
      await onSaveAliases(nextRules);
      setEditorOpen(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : t('app.genericError'));
    } finally {
      setSaving(false);
    }
  };

  const handleConfirmDelete = async () => {
    if (deleteTarget === null) {
      return;
    }
    const nextRules = modelAliases.filter((_, idx) => idx !== deleteTarget);
    setSaving(true);
    setDeleteError(null);
    try {
      await onSaveAliases(nextRules);
      setDeleteTarget(null);
    } catch (err) {
      setDeleteError(err instanceof Error ? err.message : t('app.genericError'));
    } finally {
      setSaving(false);
    }
  };

  return (
    <>
      <Frame id="advanced-aliases">
        <FrameHeader className="flex-row flex-wrap items-center justify-between gap-3">
          <div className="space-y-1">
            <FrameTitle>{t('advanced.aliases.title')}</FrameTitle>
            <FrameDescription>{t('advanced.aliases.description')}</FrameDescription>
          </div>
          <Button variant="default" size="sm" onClick={openCreate}>
            <Plus aria-hidden="true" focusable="false" />
            <span>{t('advanced.aliases.addBtn')}</span>
          </Button>
        </FrameHeader>
        <FramePanel className="space-y-5">
          <div className="space-y-2.5">
            <h3 className="text-ink text-xs font-semibold tracking-wide uppercase">
              {t('advanced.aliases.builtinHeading')}
            </h3>
            <div className="grid gap-3 md:grid-cols-3">
              {builtinAliases.map((item) => (
                <div
                  key={item.alias}
                  className="border-border bg-surface-subtle space-y-1 rounded-xl border p-3.5"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <code className="text-ink font-mono text-xs font-semibold">{item.alias}</code>
                    <Badge variant="info" size="sm">
                      {t('advanced.aliases.builtinBadge')}
                    </Badge>
                  </div>
                  <p className="text-ink-secondary text-xs leading-relaxed">
                    {t(`advanced.aliases.builtinDesc.${item.kind}`)}
                  </p>
                </div>
              ))}
            </div>
          </div>

          <div className="border-border-subtle space-y-2.5 border-t pt-4">
            <h3 className="text-ink text-xs font-semibold tracking-wide uppercase">
              {t('advanced.aliases.customHeading')}
            </h3>
            {modelAliases.length === 0 ? (
              <p className="text-ink-secondary text-sm">{t('advanced.aliases.empty')}</p>
            ) : (
              <div className="divide-border-subtle divide-y">
                {modelAliases.map((rule, idx) => {
                  const hasTools = rule.fallback_chain.some((target) =>
                    targetSupportsTools(target, availableNodes),
                  );
                  return (
                    <div
                      key={rule.alias}
                      className="flex flex-col gap-3 py-3 first:pt-0 last:pb-0 sm:flex-row sm:items-start sm:justify-between"
                    >
                      <div className="min-w-0 space-y-2">
                        <div className="flex flex-wrap items-center gap-2">
                          <code className="text-ink font-mono text-sm font-semibold">
                            {rule.alias}
                          </code>
                          {hasTools ? (
                            <Badge variant="success" size="sm">
                              <Wrench aria-hidden="true" focusable="false" />
                              <span>{t('advanced.aliases.toolsSupported')}</span>
                            </Badge>
                          ) : (
                            <Badge variant="secondary" size="sm">
                              {t('advanced.aliases.toolsUnknown')}
                            </Badge>
                          )}
                        </div>
                        <ol className="flex flex-wrap items-center gap-1.5 text-xs">
                          {rule.fallback_chain.map((target, tIdx) => (
                            <li
                              key={`${rule.alias}-${tIdx}-${target.node_id ?? 'any'}-${target.model}`}
                              className="inline-flex items-center gap-1"
                            >
                              <Badge variant="outline" size="sm" className="font-mono">
                                {tIdx + 1}. {target.node_id ?? t('advanced.aliases.anyNode')}:
                                {target.model}
                              </Badge>
                            </li>
                          ))}
                        </ol>
                      </div>
                      <div className="flex shrink-0 flex-wrap items-center gap-2">
                        <Button variant="outline" size="xs" onClick={() => openEdit(idx)}>
                          <Pencil aria-hidden="true" focusable="false" />
                          <span>{t('advanced.aliases.editBtn')}</span>
                        </Button>
                        <Button
                          variant="danger"
                          size="xs"
                          onClick={() => {
                            setDeleteError(null);
                            setDeleteTarget(idx);
                          }}
                        >
                          <Trash2 aria-hidden="true" focusable="false" />
                          <span>{t('advanced.aliases.deleteBtn')}</span>
                        </Button>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </FramePanel>
      </Frame>

      <Dialog
        open={editorOpen}
        onClose={() => setEditorOpen(false)}
        title={
          editingIndex === null
            ? t('advanced.aliases.createTitle')
            : t('advanced.aliases.editTitle')
        }
        description={t('advanced.aliases.editorDescription')}
        closeLabel={t('pairing.close')}
        footer={
          <>
            <Button variant="outline" onClick={() => setEditorOpen(false)}>
              {t('nodes.revokeDialog.cancel')}
            </Button>
            <Button
              variant="default"
              loading={saving}
              onClick={() => {
                void handleSaveEditor();
              }}
            >
              {t('advanced.aliases.saveBtn')}
            </Button>
          </>
        }
      >
        <div className="space-y-4">
          {error ? (
            <Alert variant="error">
              <span>{error}</span>
            </Alert>
          ) : null}

          <div className="space-y-1.5">
            <label htmlFor={aliasInputId} className="text-ink block text-sm font-medium">
              {t('advanced.aliases.aliasLabel')}
            </label>
            <input
              id={aliasInputId}
              type="text"
              value={aliasName}
              onChange={(e) => setAliasName(e.target.value)}
              placeholder={t('advanced.aliases.aliasPlaceholder')}
              spellCheck={false}
              className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm"
            />
          </div>

          <div className="space-y-2.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-ink text-sm font-medium">
                {t('advanced.aliases.chainLabel')}
              </span>
              <Button
                variant="outline"
                size="xs"
                onClick={() =>
                  setTargets((prev) => [...prev, { node_id: null, model: knownModels[0] ?? '' }])
                }
              >
                <Plus aria-hidden="true" focusable="false" />
                <span>{t('advanced.aliases.addTargetBtn')}</span>
              </Button>
            </div>

            <datalist id={datalistId}>
              {knownModels.map((m) => (
                <option key={m} value={m} />
              ))}
            </datalist>

            <div className="space-y-2">
              {targets.map((target, idx) => (
                <div
                  key={`target-row-${idx}`}
                  className="border-border bg-surface-subtle grid gap-2 rounded-lg border p-3 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto]"
                >
                  <div className="space-y-1">
                    <label
                      htmlFor={`alias-node-${idx}`}
                      className="text-ink-secondary block text-xs font-medium"
                    >
                      {t('advanced.aliases.targetNodeLabel')}
                    </label>
                    <select
                      id={`alias-node-${idx}`}
                      value={target.node_id ?? ''}
                      onChange={(e) =>
                        setTargets((prev) =>
                          prev.map((item, i) =>
                            i === idx ? { ...item, node_id: e.target.value || null } : item,
                          ),
                        )
                      }
                      className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-9 w-full rounded-md border px-2 text-xs"
                    >
                      <option value="">{t('advanced.aliases.anyNode')}</option>
                      {availableNodes.map((n) => (
                        <option key={n.node_id} value={n.node_id}>
                          {n.display_name} ({n.node_id})
                        </option>
                      ))}
                    </select>
                  </div>

                  <div className="space-y-1">
                    <label
                      htmlFor={`alias-model-${idx}`}
                      className="text-ink-secondary block text-xs font-medium"
                    >
                      {t('advanced.aliases.targetModelLabel')}
                    </label>
                    <input
                      id={`alias-model-${idx}`}
                      type="text"
                      list={datalistId}
                      value={target.model}
                      onChange={(e) =>
                        setTargets((prev) =>
                          prev.map((item, i) =>
                            i === idx ? { ...item, model: e.target.value } : item,
                          ),
                        )
                      }
                      placeholder="qwen3-8b"
                      spellCheck={false}
                      className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-9 w-full rounded-md border px-2 font-mono text-xs"
                    />
                  </div>

                  <div className="flex items-end gap-1">
                    <Button
                      variant="outline"
                      size="icon-sm"
                      disabled={idx === 0}
                      aria-label={t('advanced.aliases.moveUp')}
                      onClick={() => moveTarget(idx, -1)}
                    >
                      <ArrowUp aria-hidden="true" focusable="false" />
                    </Button>
                    <Button
                      variant="outline"
                      size="icon-sm"
                      disabled={idx === targets.length - 1}
                      aria-label={t('advanced.aliases.moveDown')}
                      onClick={() => moveTarget(idx, 1)}
                    >
                      <ArrowDown aria-hidden="true" focusable="false" />
                    </Button>
                    <Button
                      variant="danger"
                      size="icon-sm"
                      disabled={targets.length <= 1}
                      aria-label={t('advanced.aliases.removeTarget')}
                      onClick={() =>
                        setTargets((prev) => prev.filter((_, i) => i !== idx))
                      }
                    >
                      <Trash2 aria-hidden="true" focusable="false" />
                    </Button>
                  </div>
                </div>
              ))}
            </div>
          </div>
        </div>
      </Dialog>

      <Dialog
        open={deleteTarget !== null}
        onClose={() => {
          setDeleteError(null);
          setDeleteTarget(null);
        }}
        title={t('advanced.aliases.deleteConfirmTitle')}
        closeLabel={t('pairing.close')}
        footer={
          <>
            <Button
              variant="outline"
              onClick={() => {
                setDeleteError(null);
                setDeleteTarget(null);
              }}
            >
              {t('nodes.revokeDialog.cancel')}
            </Button>
            <Button
              variant="danger"
              loading={saving}
              onClick={() => {
                void handleConfirmDelete();
              }}
            >
              {t('advanced.aliases.deleteBtn')}
            </Button>
          </>
        }
      >
        <div className="space-y-3">
          {deleteError ? (
            <Alert variant="error">
              <ShieldAlert aria-hidden="true" focusable="false" />
              <span>{deleteError}</span>
            </Alert>
          ) : null}
          <p className="text-ink-secondary text-sm leading-relaxed">
            {deleteTarget !== null && modelAliases[deleteTarget]
              ? t('advanced.aliases.deleteConfirmBody', { alias: modelAliases[deleteTarget].alias })
              : null}
          </p>
        </div>
      </Dialog>
    </>
  );
}
