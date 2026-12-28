import { Check, Copy } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Alert } from '@/components/ui/Alert';
import { Badge } from '@/components/ui/Badge';
import { Button } from '@/components/ui/Button';
import { Dialog } from '@/components/ui/Dialog';
import { SegmentedControl } from '@/components/ui/SegmentedControl';
import type { AgentSummary } from '@/lib/api';
import { generateAgentRecipe, SAFE_8GB_GPU_MAX_TOKENS, type RecipeTarget } from '@/lib/recipes';

export type CopyState = 'idle' | 'copying' | 'copied' | 'failed';

export async function copyTextWithFallback(
  text: string,
  codeEl: HTMLElement | null,
  setState: (s: CopyState) => void,
  timerRef: { current: number | null },
  onAnnounce: (msg: string) => void,
  copiedMessage: string,
  failedMessage: string,
): Promise<void> {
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
    onAnnounce(copiedMessage);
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
    onAnnounce(failedMessage);
  }
  timerRef.current = window.setTimeout(() => setState('idle'), 2400);
}

const RECIPE_TARGETS: RecipeTarget[] = ['opencode', 'continue', 'cline', 'open_webui', 'generic'];

export interface AgentRecipesDialogProps {
  agent: AgentSummary | null;
  endpointUrl: string;
  oneTimeSecret: { agentId: string; apiKey: string } | null;
  onClose: () => void;
  onAnnounce: (msg: string) => void;
}

export function AgentRecipesDialog({
  agent,
  endpointUrl,
  oneTimeSecret,
  onClose,
  onAnnounce,
}: AgentRecipesDialogProps) {
  const { t } = useTranslation();
  const agentId = agent?.id ?? null;
  const [prevAgentId, setPrevAgentId] = useState<string | null>(agentId);
  const [recipeTab, setRecipeTab] = useState<RecipeTarget>('opencode');
  const [recipeCopyState, setRecipeCopyState] = useState<CopyState>('idle');
  const recipeCodeRef = useRef<HTMLElement | null>(null);
  const recipeTimerRef = useRef<number | null>(null);

  if (agentId !== prevAgentId) {
    setPrevAgentId(agentId);
    if (agentId !== null) {
      setRecipeTab('opencode');
      setRecipeCopyState('idle');
    }
  }

  useEffect(() => {
    return () => {
      if (recipeTimerRef.current !== null) {
        window.clearTimeout(recipeTimerRef.current);
      }
    };
  }, []);

  const activeRecipe = useMemo(() => {
    if (!agent) {
      return null;
    }
    const knownKey =
      oneTimeSecret && oneTimeSecret.agentId === agent.id
        ? oneTimeSecret.apiKey
        : `${agent.key_prefix}…`;
    return generateAgentRecipe(recipeTab, {
      endpointUrl,
      apiKey: knownKey,
      model: agent.pinned_model || 'auto',
      maxTokens: agent.max_tokens_cap ?? SAFE_8GB_GPU_MAX_TOKENS,
    });
  }, [agent, endpointUrl, oneTimeSecret, recipeTab]);

  return (
    <Dialog
      open={agent !== null}
      onClose={onClose}
      title={t('advanced.recipes.title')}
      description={
        agent ? t('advanced.recipes.description', { label: agent.label }) : undefined
      }
      closeLabel={t('pairing.close')}
      footer={
        <Button variant="outline" onClick={onClose}>
          {t('pairing.close')}
        </Button>
      }
    >
      {agent && activeRecipe ? (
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
                    onAnnounce,
                    t('advanced.agents.copiedAnnounce'),
                    t('advanced.agents.copyFailedAnnounce'),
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
  );
}
