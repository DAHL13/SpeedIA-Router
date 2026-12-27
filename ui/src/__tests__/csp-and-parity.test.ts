import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { setAppLanguage } from '@/i18n';
import en from '@/i18n/locales/en.json';
import es from '@/i18n/locales/es.json';
import { formatApprox, formatMbps, formatMs, formatTokPerSec } from '@/lib/format';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const UI_ROOT = path.resolve(__dirname, '../..');

function flattenEntries(obj: Record<string, unknown>, prefix = ''): Array<[string, string]> {
  const entries: Array<[string, string]> = [];
  for (const [k, v] of Object.entries(obj)) {
    const full = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      entries.push(...flattenEntries(v as Record<string, unknown>, full));
    } else {
      entries.push([full, String(v ?? '')]);
    }
  }
  return entries.sort((a, b) => a[0].localeCompare(b[0]));
}

function collectSourceFiles(dir: string): string[] {
  const out: string[] = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === '__tests__' || entry.name === 'node_modules') {
        continue;
      }
      out.push(...collectSourceFiles(full));
    } else if (entry.name.endsWith('.tsx') || entry.name.endsWith('.ts')) {
      out.push(full);
    }
  }
  return out;
}

describe('i18n parity, deterministic formatting, and CSP / no-inline-style invariants', () => {
  it('maintains 100% key parity and non-empty strings between es.json and en.json', () => {
    const esEntries = flattenEntries(es as Record<string, unknown>);
    const enEntries = flattenEntries(en as Record<string, unknown>);
    expect(esEntries.map(([k]) => k)).toEqual(enEntries.map(([k]) => k));
    for (const [k, v] of esEntries) {
      expect(v.trim().length, `empty es key: ${k}`).toBeGreaterThan(0);
    }
    for (const [k, v] of enEntries) {
      expect(v.trim().length, `empty en key: ${k}`).toBeGreaterThan(0);
    }
  });

  it('synchronizes document.documentElement.lang and formats numbers deterministically', async () => {
    await setAppLanguage('es');
    expect(document.documentElement.lang).toBe('es');
    expect(formatMs(16.5, 'es')).toBe('16,5 ms');
    expect(formatMbps(850, 'es')).toBe('850 Mbps');
    expect(formatTokPerSec(42.5, 'es')).toBe('42,5 tok/s');
    expect(formatApprox(formatMs(16.5, 'es'), 'es')).toBe('~16,5 ms (aprox.)');

    await setAppLanguage('en');
    expect(document.documentElement.lang).toBe('en');
    expect(formatMs(16.5, 'en')).toBe('16.5 ms');
    expect(formatMbps(850, 'en')).toBe('850 Mbps');
    expect(formatTokPerSec(42.5, 'en')).toBe('42.5 tok/s');
    expect(formatApprox(formatMs(16.5, 'en'), 'en')).toBe('~16.5 ms (approx.)');
  });

  it('keeps source HTML, TSX, and built dist free of inline styles, inline scripts, and external CDNs', () => {
    const indexHtml = fs.readFileSync(path.join(UI_ROOT, 'index.html'), 'utf8');
    expect(indexHtml).not.toMatch(/\bstyle\s*=/i);
    expect(indexHtml).not.toMatch(/<script(?![^>]*\bsrc=)[^>]*>/i);
    expect(indexHtml).not.toMatch(/https?:\/\//i);

    for (const srcFile of collectSourceFiles(path.join(UI_ROOT, 'src'))) {
      const content = fs.readFileSync(srcFile, 'utf8');
      if (srcFile.endsWith('.tsx')) {
        expect(content, `inline style found in ${srcFile}`).not.toMatch(/\bstyle\s*=\s*\{/);
      }
      expect(content, `external CDN found in ${srcFile}`).not.toMatch(
        /fonts\.googleapis\.com|cdn\.jsdelivr\.net|unpkg\.com/i,
      );
    }

    const distDir = path.join(UI_ROOT, 'dist');
    if (fs.existsSync(distDir)) {
      const distHtml = fs.readFileSync(path.join(distDir, 'index.html'), 'utf8');
      expect(distHtml).not.toMatch(/\bstyle\s*=/i);
      expect(distHtml).not.toMatch(/<script(?![^>]*\bsrc=)[^>]*>/i);
      expect(distHtml).not.toMatch(/https?:\/\//i);

      const assetsDir = path.join(distDir, 'assets');
      if (fs.existsSync(assetsDir)) {
        for (const entry of fs.readdirSync(assetsDir)) {
          if (entry.endsWith('.css')) {
            const css = fs.readFileSync(path.join(assetsDir, entry), 'utf8');
            expect(css).not.toMatch(/fonts\.googleapis\.com|cdn\.jsdelivr\.net|unpkg\.com/i);
          }
        }
      }
    }
  });
});
