import { Check, Copy, KeyRound, Shield } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Badge } from '@/components/ui/Badge';
import { Button } from '@/components/ui/Button';
import { Frame, FrameDescription, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/Frame';

type CopyState = 'idle' | 'copying' | 'copied' | 'failed';

export interface LocalEndpointCardProps {
  endpointUrl: string;
  requireAgentKey: boolean;
}

export function LocalEndpointCard({ endpointUrl, requireAgentKey }: LocalEndpointCardProps) {
  const { t } = useTranslation();
  const [copyState, setCopyState] = useState<CopyState>('idle');
  const [announcement, setAnnouncement] = useState('');
  const codeRef = useRef<HTMLElement | null>(null);
  const timerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    };
  }, []);

  const selectCodeElement = () => {
    const node = codeRef.current;
    if (!node || typeof window.getSelection !== 'function') {
      return;
    }
    const selection = window.getSelection();
    if (!selection) {
      return;
    }
    const range = document.createRange();
    range.selectNodeContents(node);
    selection.removeAllRanges();
    selection.addRange(range);
  };

  const handleCopy = async () => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
    }
    setCopyState('copying');
    try {
      if (!navigator.clipboard || typeof navigator.clipboard.writeText !== 'function') {
        throw new Error('Clipboard API unavailable');
      }
      await navigator.clipboard.writeText(endpointUrl);
      setCopyState('copied');
      setAnnouncement(t('endpoint.copiedAnnounce'));
    } catch {
      selectCodeElement();
      setCopyState('failed');
      setAnnouncement(t('endpoint.copyFailedAnnounce'));
    }
    timerRef.current = window.setTimeout(() => {
      setCopyState('idle');
    }, 2400);
  };

  return (
    <Frame>
      <FrameHeader className="sm:flex-row sm:items-center sm:justify-between">
        <div className="space-y-1">
          <FrameTitle>{t('endpoint.title')}</FrameTitle>
          <FrameDescription>{t('endpoint.description')}</FrameDescription>
        </div>
        <Badge variant={requireAgentKey ? 'info' : 'warning'} className="self-start sm:self-center">
          {requireAgentKey ? (
            <KeyRound aria-hidden="true" focusable="false" />
          ) : (
            <Shield aria-hidden="true" focusable="false" />
          )}
          <span>{requireAgentKey ? t('endpoint.authRequired') : t('endpoint.authOptional')}</span>
        </Badge>
      </FrameHeader>
      <FramePanel>
        <div className="border-border bg-surface-subtle flex flex-col gap-3 rounded-lg border p-3.5 sm:flex-row sm:items-center sm:justify-between">
          <code
            ref={codeRef}
            className="text-ink min-w-0 font-mono text-sm font-semibold break-all select-all"
          >
            {endpointUrl}
          </code>
          <Button
            variant="outline"
            size="sm"
            data-copy-text={endpointUrl}
            data-copy-state={copyState}
            onClick={() => {
              void handleCopy();
            }}
          >
            {copyState === 'copied' ? (
              <Check aria-hidden="true" focusable="false" />
            ) : (
              <Copy aria-hidden="true" focusable="false" />
            )}
            <span>
              {copyState === 'copied'
                ? t('endpoint.copied')
                : copyState === 'failed'
                  ? t('endpoint.copyFailed')
                  : t('endpoint.copy')}
            </span>
          </Button>
        </div>
        <div className="sr-only" aria-live="polite">
          {announcement}
        </div>
      </FramePanel>
    </Frame>
  );
}
