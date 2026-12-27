import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import en from './locales/en.json';
import es from './locales/es.json';

export type SupportedLang = 'es' | 'en';

const LANG_STORAGE_KEY = 'speedia-router-lang';

function readInitialLang(): SupportedLang {
  try {
    const saved = window.localStorage.getItem(LANG_STORAGE_KEY);
    if (saved === 'es' || saved === 'en') {
      return saved;
    }
  } catch {
    // Ignore blocked storage.
  }
  return 'es';
}

export function setAppLanguage(lang: SupportedLang): Promise<void> {
  document.documentElement.lang = lang;
  try {
    window.localStorage.setItem(LANG_STORAGE_KEY, lang);
  } catch {
    // Ignore blocked storage.
  }
  return i18n.changeLanguage(lang).then(() => undefined);
}

const initialLang = readInitialLang();
document.documentElement.lang = initialLang;

void i18n.use(initReactI18next).init({
  resources: {
    es: { translation: es },
    en: { translation: en },
  },
  lng: initialLang,
  fallbackLng: 'es',
  interpolation: {
    escapeValue: false,
  },
});

export { en, es };
export default i18n;
