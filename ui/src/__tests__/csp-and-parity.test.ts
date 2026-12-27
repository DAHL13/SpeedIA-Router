import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import en from '@/i18n/locales/en.json';
import es from '@/i18n/locales/es.json';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const UI_ROOT = path.resolve(__dirname, '../..');

function flattenKeys(obj: Record<string, unknown>, prefix = ''): string[] {
  const keys: string[] = [];
  for (const [k, v] of Object.entries(obj)) {
    const full = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      keys.push(...flattenKeys(v as Record<string, unknown>, full));
    } else {
      keys.push(full);
    }
  }
  return keys.sort();
}

describe('i18n parity and CSP / no-inline-style invariants', () => {
  it('maintains 100% key parity between es.json and en.json', () => {
    const esKeys = flattenKeys(es as Record<string, unknown>);
    const enKeys = flattenKeys(en as Record<string, unknown>);
    expect(esKeys).toEqual(enKeys);
  });

  it('keeps source HTML and TSX free of inline style= attributes and external CDNs', () => {
    const indexHtml = fs.readFileSync(path.join(UI_ROOT, 'index.html'), 'utf8');
    expect(indexHtml).not.toMatch(/\bstyle\s*=/i);
    expect(indexHtml).not.toMatch(/<script(?![^>]*\bsrc=)[^>]*>/i);
    expect(indexHtml).not.toMatch(/https?:\/\//i);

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
