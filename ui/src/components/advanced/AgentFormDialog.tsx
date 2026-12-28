import { useId, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Alert } from '@/components/ui/Alert';
import { Button } from '@/components/ui/Button';
import { Dialog } from '@/components/ui/Dialog';
import type { AgentSummary } from '@/lib/api';
import { SAFE_8GB_GPU_MAX_TOKENS } from '@/lib/recipes';

export type AgentFormDialogProps =
  | {
      mode: 'create';
      open: boolean;
      modelListId: string;
      onClose: () => void;
      onSubmit: (payload: {
        id: string;
        label?: string;
        pinned_model?: string | null;
        max_tokens_cap?: number | null;
      }) => Promise<void>;
    }
  | {
      mode: 'edit';
      agent: AgentSummary | null;
      modelListId: string;
      onClose: () => void;
      onSubmit: (
        id: string,
        patch: { label?: string; pinned_model?: string | null; max_tokens_cap?: number | null },
      ) => Promise<void>;
    };

function parseMaxTokensCap(raw: string): { ok: true; value: number | null } | { ok: false } {
  if (raw.trim() === '') {
    return { ok: true, value: null };
  }
  const parsed = Number.parseInt(raw.trim(), 10);
  if (!Number.isFinite(parsed) || parsed < 1 || parsed > 1_048_576) {
    return { ok: false };
  }
  return { ok: true, value: parsed };
}

export function AgentFormDialog(props: AgentFormDialogProps) {
  const { t } = useTranslation();
  const idInputId = useId();
  const labelInputId = useId();
  const maxTokensInputId = useId();
  const modelInputId = useId();

  const isOpen = props.mode === 'create' ? props.open : props.agent !== null;
  const openKey =
    props.mode === 'create'
      ? props.open
        ? 'create-open'
        : 'closed'
      : props.agent
        ? `edit:${props.agent.id}`
        : 'closed';

  const [prevOpenKey, setPrevOpenKey] = useState(openKey);
  const [slugInput, setSlugInput] = useState('');
  const [labelInput, setLabelInput] = useState('');
  const [maxTokensInput, setMaxTokensInput] = useState(
    props.mode === 'create' ? String(SAFE_8GB_GPU_MAX_TOKENS) : '',
  );
  const [pinnedModelInput, setPinnedModelInput] = useState('');
  const [formError, setFormError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  if (openKey !== prevOpenKey) {
    setPrevOpenKey(openKey);
    if (openKey !== 'closed') {
      if (props.mode === 'create') {
        setSlugInput('');
        setLabelInput('');
        setMaxTokensInput(String(SAFE_8GB_GPU_MAX_TOKENS));
        setPinnedModelInput('');
      } else if (props.agent) {
        setLabelInput(props.agent.label);
        setMaxTokensInput(props.agent.max_tokens_cap ? String(props.agent.max_tokens_cap) : '');
        setPinnedModelInput(props.agent.pinned_model ?? '');
      }
      setFormError(null);
    }
  }

  const handleSubmit = async () => {
    const capResult = parseMaxTokensCap(maxTokensInput);
    if (!capResult.ok) {
      setFormError(t('advanced.agents.errorInvalidMaxTokens'));
      return;
    }

    if (props.mode === 'create') {
      const slug = slugInput.trim().toLowerCase();
      if (!/^[a-z0-9][a-z0-9_-]{0,63}$/.test(slug)) {
        setFormError(t('advanced.agents.errorInvalidSlug'));
        return;
      }
      setBusy(true);
      setFormError(null);
      try {
        await props.onSubmit({
          id: slug,
          label: labelInput.trim() || slug,
          pinned_model: pinnedModelInput.trim() || null,
          max_tokens_cap: capResult.value,
        });
        props.onClose();
      } catch (err) {
        setFormError(err instanceof Error ? err.message : t('app.genericError'));
      } finally {
        setBusy(false);
      }
      return;
    }

    if (!props.agent) {
      return;
    }
    if (!labelInput.trim()) {
      setFormError(t('advanced.agents.errorEmptyLabel'));
      return;
    }
    setBusy(true);
    setFormError(null);
    try {
      await props.onSubmit(props.agent.id, {
        label: labelInput.trim(),
        pinned_model: pinnedModelInput.trim() || null,
        max_tokens_cap: capResult.value,
      });
      props.onClose();
    } catch (err) {
      setFormError(err instanceof Error ? err.message : t('app.genericError'));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog
      open={isOpen}
      onClose={props.onClose}
      title={
        props.mode === 'create'
          ? t('advanced.agents.createTitle')
          : t('advanced.agents.editTitle')
      }
      description={
        props.mode === 'create' ? t('advanced.agents.createDescription') : undefined
      }
      closeLabel={t('pairing.close')}
      footer={
        <>
          <Button variant="outline" onClick={props.onClose}>
            {t('nodes.revokeDialog.cancel')}
          </Button>
          <Button
            variant="default"
            loading={busy}
            onClick={() => {
              void handleSubmit();
            }}
          >
            {props.mode === 'create'
              ? t('advanced.agents.createSubmitBtn')
              : t('advanced.agents.saveEditBtn')}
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

        {props.mode === 'create' ? (
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="space-y-1.5">
              <label htmlFor={idInputId} className="text-ink block text-sm font-medium">
                {t('advanced.agents.idLabel')}
              </label>
              <input
                id={idInputId}
                type="text"
                value={slugInput}
                onChange={(e) => setSlugInput(e.target.value)}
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
                value={labelInput}
                onChange={(e) => setLabelInput(e.target.value)}
                placeholder="OpenCode CLI"
                className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 text-sm"
              />
            </div>
          </div>
        ) : (
          <div className="space-y-1.5">
            <label htmlFor={labelInputId} className="text-ink block text-sm font-medium">
              {t('advanced.agents.labelLabel')}
            </label>
            <input
              id={labelInputId}
              type="text"
              value={labelInput}
              onChange={(e) => setLabelInput(e.target.value)}
              className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 text-sm"
            />
          </div>
        )}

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
              value={maxTokensInput}
              onChange={(e) => setMaxTokensInput(e.target.value)}
              placeholder="1024"
              className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm"
            />
            {props.mode === 'create' ? (
              <p className="text-ink-secondary text-xs leading-relaxed">
                {t('advanced.agents.maxTokensHelp')}
              </p>
            ) : null}
          </div>
          <div className="space-y-1.5">
            <label htmlFor={modelInputId} className="text-ink block text-sm font-medium">
              {t('advanced.agents.pinnedModelLabel')}
            </label>
            <input
              id={modelInputId}
              type="text"
              list={props.modelListId}
              value={pinnedModelInput}
              onChange={(e) => setPinnedModelInput(e.target.value)}
              placeholder="auto"
              spellCheck={false}
              className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm"
            />
          </div>
        </div>
      </div>
    </Dialog>
  );
}
