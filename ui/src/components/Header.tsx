import lockupDark from '@brand/speedia-router-lockup-dark.svg';
import lockupLight from '@brand/speedia-router-lockup-light.svg';
import { Moon, ShieldCheck, Sun } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Badge } from '@/components/ui/Badge';
import { Button } from '@/components/ui/Button';
import { SegmentedControl } from '@/components/ui/SegmentedControl';
import { Switch } from '@/components/ui/Switch';
import { setAppLanguage, type SupportedLang } from '@/i18n';
import { applyTheme, resolveActiveTheme } from '@/lib/theme';

export interface HeaderProps {
  advancedMode: boolean;
  onToggleAdvancedMode: (enabled: boolean) => void;
  savingAdvancedMode?: boolean;
}

export function Header({
  advancedMode,
  onToggleAdvancedMode,
  savingAdvancedMode = false,
}: HeaderProps) {
  const { t, i18n } = useTranslation();
  const [themeAnnouncement, setThemeAnnouncement] = useState('');
  const currentLang: SupportedLang = i18n.language.startsWith('en') ? 'en' : 'es';

  const handleToggleTheme = () => {
    const next = resolveActiveTheme() === 'dark' ? 'light' : 'dark';
    applyTheme(next);
    setThemeAnnouncement(
      next === 'dark' ? t('app.themeAnnounceDark') : t('app.themeAnnounceLight'),
    );
  };

  return (
    <header className="border-border bg-surface-elevated/85 sticky top-0 z-40 border-b backdrop-blur-md">
      <div className="mx-auto flex max-w-5xl flex-wrap items-center justify-between gap-3 px-4 py-2.5 sm:px-6">
        <div className="flex min-w-0 items-center gap-3">
          <span className="inline-flex shrink-0 items-center" data-theme-when="light">
            <img src={lockupLight} alt={t('app.brandAlt')} className="h-9 w-auto" />
          </span>
          <span className="inline-flex shrink-0 items-center" data-theme-when="dark">
            <img src={lockupDark} alt={t('app.brandAlt')} className="h-9 w-auto" />
          </span>
          <Badge variant="info" size="sm" className="hidden sm:inline-flex">
            <ShieldCheck aria-hidden="true" focusable="false" />
            <span>{t('app.serviceLocal')}</span>
          </Badge>
        </div>

        <div className="flex flex-wrap items-center gap-2 sm:gap-3">
          <Switch
            id="advanced-mode-switch"
            checked={advancedMode}
            onChange={onToggleAdvancedMode}
            disabled={savingAdvancedMode}
            label={t('app.advancedMode')}
          />

          <SegmentedControl<SupportedLang>
            compact
            value={currentLang}
            onChange={(lang) => {
              void setAppLanguage(lang);
            }}
            ariaLabel={t('app.langLabel')}
            options={[
              { value: 'es', label: 'ES' },
              { value: 'en', label: 'EN' },
            ]}
          />

          <Button
            variant="outline"
            size="icon-sm"
            onClick={handleToggleTheme}
            aria-label={t('app.themeLabel')}
          >
            <span data-theme-when="light" className="items-center justify-center">
              <Moon className="size-4" aria-hidden="true" focusable="false" />
            </span>
            <span data-theme-when="dark" className="items-center justify-center">
              <Sun className="size-4" aria-hidden="true" focusable="false" />
            </span>
          </Button>
        </div>
      </div>
      <div className="sr-only" aria-live="polite">
        {themeAnnouncement}
      </div>
    </header>
  );
}
