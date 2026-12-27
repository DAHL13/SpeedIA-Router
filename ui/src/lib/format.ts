export function formatDecimal(value: number, lang: string, digits = 1): string {
  if (!Number.isFinite(value)) {
    return '—';
  }
  const fixed = value.toFixed(digits);
  const trimmed = digits > 0 && fixed.includes('.') ? fixed.replace(/\.?0+$/, '') : fixed;
  return lang.startsWith('es') ? trimmed.replace('.', ',') : trimmed;
}

export function formatMs(value: number | undefined | null, lang: string): string {
  if (value === undefined || value === null || !Number.isFinite(value)) {
    return '—';
  }
  return `${formatDecimal(value, lang, 1)} ms`;
}

export function formatMbps(value: number | undefined | null, lang: string): string {
  if (value === undefined || value === null || !Number.isFinite(value)) {
    return '—';
  }
  return `${formatDecimal(value, lang, 0)} Mbps`;
}
