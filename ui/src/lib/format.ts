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

export function formatTokPerSec(value: number | undefined | null, lang: string): string {
  if (value === undefined || value === null || !Number.isFinite(value)) {
    return '—';
  }
  return `${formatDecimal(value, lang, 1)} tok/s`;
}

export function formatApprox(formattedValue: string, lang: string): string {
  const suffix = lang.startsWith('es') ? 'aprox.' : 'approx.';
  return `~${formattedValue} (${suffix})`;
}

export function formatTimestamp(unixMs: number | undefined | null, _lang: string): string {
  if (unixMs === undefined || unixMs === null || !Number.isFinite(unixMs) || unixMs <= 0) {
    return '—';
  }
  const d = new Date(unixMs);
  if (Number.isNaN(d.getTime())) {
    return '—';
  }
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}
