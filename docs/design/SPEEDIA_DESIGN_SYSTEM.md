# SpeedIA Ecosystem — Design System & Agent Implementation Guide

> **Propósito de este documento:** Especificación completa y autocontenida del sistema de diseño oficial de **SpeedIA**, extraída directamente de **SpeedIA Web**. Está pensada para entregarse directamente a un agente de código (o equipo humano) para diseñar e implementar cualquier aplicación futura del ecosistema (**SpeedIA Desktop**, **SpeedIA Bench**, **SpeedIA Router**, portales web o utilidades asociadas) manteniendo una identidad visual, ergonómica y técnica 100 % coherente.

---

## 1. Instrucciones Directas para el Agente (Reglas Obligatorias)

Cuando apliques este diseño a una nueva aplicación del ecosistema SpeedIA, sigue estrictamente estas reglas:

### SÍ hacer (DO)

- **Usa exclusivamente los tokens semánticos CSS** definidos en la [Sección 2](#2-sistema-de-color-y-tokens-semánticos) (`--color-surface`, `--color-text`, `--color-accent`, etc.). Nunca codifiques colores hexadecimales sueltos dentro de componentes.
- **Aplica la arquitectura de paneles anidados estilo _coss ui_** (`Frame` / `FramePanel` — bandeja exterior tenue + panel interior elevado con bisel de `1px`) para tarjetas de contenido, formularios estructurados, tablas y paneles de estado.
- **Soporta tema claro y oscuro de forma nativa** con la paleta oficial **Petróleo & Cian** (`#0f5f73` en claro / `#5cc8d7` en oscuro), respetando `prefers-color-scheme` automáticamente (incluso sin JS) y permitiendo anulación manual mediante `[data-theme="light"|"dark"]` en `<html>`.
- **Usa la pila tipográfica del sistema** (`--font-sans` y `--font-mono`), sin cargar fuentes externas ni Google Fonts.
- **Combina color + icono geométrico + texto explícito** en todos los estados semáforo o de validación (WCAG 1.4.1).
- **Aplica _progressive disclosure_ («fácil primero, potente después»):** muestra explicaciones claras y acciones primarias por defecto; oculta detalles técnicos avanzados (hashes, flags, parámetros internos) detrás de `<details>` nativos o paneles colapsables.
- **Envuelve todos los efectos `:hover` en `@media (hover: hover)`** y desactiva transiciones/animaciones bajo `@media (prefers-reduced-motion: reduce)`.
- **Mantén cero estilos inline** (`style="..."` o `<style>` inyectado en runtime) para ser compatible con una CSP estricta `style-src 'self'`.

### NO hacer (DON'T)

- **No uses estética genérica de IA:** nada de gradientes morados/neón, fondos con glow saturado, glassmorphism excesivo ni sombras difusas gigantes. La estética de SpeedIA es técnica, serena, limpia y de precisión.
- **No cargues CDNs ni recursos externos:** cero Google Fonts, cero scripts de analítica, cero iconos por CDN.
- **No anides cajas dentro de cajas sin jerarquía:** dentro de un `FramePanel`, separa bloques con `Separator` (`1px`) o espaciado limpio antes de crear otra tarjeta completa.
- **No inventes métricas ni exageres el tono:** toda estimación se etiqueta explícitamente como aproximada; sin promesas vacías ni marketing ruidoso.
- **No uses `outline: none` sin un foco visible equivalente** (`2px solid var(--color-focus)` con `outline-offset: 2px` o anillo `focus-within:ring-2`).

---

## 2. Sistema de Color y Tokens Semánticos

### 2.1 Paleta Oficial: Petróleo & Cian sobre Lienzo Zinc Neutro

La interfaz se apoya en una escala neutra tipo **Zinc** (claro cálido-limpio `#fafafa` / oscuro profundo `#09090b`) acentuada únicamente por **Petróleo & Cian** y un sistema **semáforo** de alto contraste.

#### Ratios de Contraste WCAG 2.1 AA Verificados

- Texto primario, secundario y de acento sobre todas las superficies (ambos temas): **>= 6.9:1**
- Estados semáforo (`comfortable` / `tight` / `no-fit`) en ambos temas: **>= 5.0:1**
- Bordes de controles interactivos (`--color-border-strong`): **>= 3.07:1** (WCAG 1.4.11)

### 2.2 Tabla Completa de Tokens de Color

| Categoría      | Token CSS                    | Light Mode | Dark Mode | Utilidad Tailwind v4        | Uso                                                        |
| -------------- | ---------------------------- | ---------- | --------- | --------------------------- | ---------------------------------------------------------- |
| **Superficie** | `--color-surface`            | `#fafafa`  | `#09090b` | `bg-surface`                | Lienzo base de la ventana / `body`                         |
|                | `--color-surface-elevated`   | `#ffffff`  | `#111114` | `bg-surface-elevated`       | Paneles principales, `FramePanel`, `Card`, inputs, header  |
|                | `--color-surface-subtle`     | `#f1f2f4`  | `#18181b` | `bg-surface-subtle`         | Bandeja exterior `Frame`, cabeceras de tabla, chips, `pre` |
| **Bordes**     | `--color-border`             | `#e4e4e7`  | `#27272a` | `border-border`             | Bordes estructurales de tarjetas, paneles y separadores    |
|                | `--color-border-subtle`      | `#ededf0`  | `#1f1f23` | `border-border-subtle`      | Divisores internos suaves y borde exterior de `Frame`      |
|                | `--color-border-strong`      | `#8a9099`  | `#71717a` | `border-border-strong`      | Controles interactivos (inputs, selects, botones outline)  |
| **Texto**      | `--color-text`               | `#09090b`  | `#fafafa` | `text-ink`                  | Títulos, valores clave, etiquetas activas                  |
|                | `--color-text-secondary`     | `#52525b`  | `#a1a1aa` | `text-ink-secondary`        | Párrafos descriptivos, metadatos, placeholders             |
| **Acento**     | `--color-accent`             | `#0f5f73`  | `#5cc8d7` | `bg-accent` / `text-accent` | CTA primario, enlace destacado, borde hover de controles   |
|                | `--color-accent-hover`       | `#0b4a59`  | `#7ad4e3` | `hover:bg-accent-hover`     | Hover de botón primario y enlaces de acento                |
|                | `--color-accent-contrast`    | `#ffffff`  | `#062026` | `text-accent-contrast`      | Texto sobre fondo `--color-accent`                         |
|                | `--color-accent-soft`        | `#e6f2f5`  | `#102d36` | `bg-accent-soft`            | Nav activo, badges `info`, pills eyebrow, resumen activo   |
|                | `--color-accent-soft-text`   | `#0b4a59`  | `#8ae0ed` | `text-accent-soft-text`     | Texto sobre `--color-accent-soft`                          |
| **Marca SVG**  | `--color-brand-primary`      | `#0f5f73`  | `#5cc8d7` | _(CSS var)_                 | Cuerpo `S` principal y nodo primario del logo `Orbital-S`  |
|                | `--color-brand-secondary`    | `#1992ab`  | `#2da5b8` | _(CSS var)_                 | Parada media del gradiente y elementos secundarios         |
|                | `--color-brand-orbit`        | `#72cbd9`  | `#25798c` | _(CSS var)_                 | Órbita trasera / arco de dial inactivo                     |
|                | `--color-brand-orbit-front`  | `#22b8cf`  | `#86e5f2` | _(CSS var)_                 | Arco frontal de la órbita y arco activo de `Bench`         |
| **Foco**       | `--color-focus`              | `#0f5f73`  | `#5cc8d7` | `outline-focus`             | Anillo de foco por teclado (`:focus-visible`)              |
| **Éxito**      | `--color-comfortable-bg`     | `#dcfce7`  | `#052e16` | `bg-comfortable-bg`         | Estado holgado / válido / copiado con éxito                |
|                | `--color-comfortable-border` | `#86efac`  | `#166534` | `border-comfortable-border` | Borde de estado éxito                                      |
|                | `--color-comfortable-text`   | `#166534`  | `#86efac` | `text-comfortable-text`     | Texto/icono de estado éxito                                |
|                | `--color-comfortable-solid`  | `#15803d`  | `#4ade80` | `bg-comfortable-solid`      | Acento sólido de éxito                                     |
| **Aviso**      | `--color-tight-bg`           | `#fef3c7`  | `#451a03` | `bg-tight-bg`               | Estado justo / advertencia / pre-release / fallback copiar |
|                | `--color-tight-border`       | `#fcd34d`  | `#92400e` | `border-tight-border`       | Borde de estado advertencia                                |
|                | `--color-tight-text`         | `#92400e`  | `#fcd34d` | `text-tight-text`           | Texto/icono de estado advertencia                          |
|                | `--color-tight-solid`        | `#b45309`  | `#fbbf24` | `bg-tight-solid`            | Acento sólido de advertencia                               |
| **Error**      | `--color-no-fit-bg`          | `#fee2e2`  | `#450a0a` | `bg-no-fit-bg`              | Estado no cabe / error de validación / alerta crítica      |
|                | `--color-no-fit-border`      | `#fca5a5`  | `#991b1b` | `border-no-fit-border`      | Borde de estado error                                      |
|                | `--color-no-fit-text`        | `#991b1b`  | `#fca5a5` | `text-no-fit-text`          | Texto/icono de estado error                                |
|                | `--color-no-fit-solid`       | `#b91c1c`  | `#f87171` | `border-no-fit-solid`       | Borde de campo inválido (`aria-invalid="true"`)            |

### 2.3 Sombras y Biseles de 1px (Profundidad estilo coss ui)

La profundidad de SpeedIA **no** se basa en sombras pesadas, sino en un **bisel superior interno de `1px`** (`inset 0 1px 0 0`) combinado con una sombra corta y nítida:

| Token CSS                          | Light Mode                                                                                                            | Dark Mode                                                                                                      |
| ---------------------------------- | --------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| `--shadow-card`                    | `0 1px 2px 0 rgb(15 23 42 / 0.04), inset 0 1px 0 0 rgb(255 255 255 / 0.85)`                                           | `0 1px 2px 0 rgb(0 0 0 / 0.4), inset 0 1px 0 0 rgb(255 255 255 / 0.06)`                                        |
| `--shadow-card-hover`              | `0 8px 20px -6px rgb(15 23 42 / 0.1), 0 2px 6px -2px rgb(15 23 42 / 0.05), inset 0 1px 0 0 rgb(255 255 255 / 0.9)`    | `0 10px 24px -6px rgb(0 0 0 / 0.55), 0 2px 6px -2px rgb(0 0 0 / 0.35), inset 0 1px 0 0 rgb(255 255 255 / 0.1)` |
| `--coss-shadow-btn-primary`        | `0 1px 2px 0 rgb(15 95 115 / 0.28), inset 0 1px 0 0 rgb(255 255 255 / 0.2)`                                           | `0 1px 2px 0 rgb(0 0 0 / 0.4), inset 0 1px 0 0 rgb(255 255 255 / 0.22)`                                        |
| `--coss-shadow-btn-primary-active` | `inset 0 1px 2px 0 rgb(0 0 0 / 0.18)`                                                                                 | `inset 0 1px 2px 0 rgb(0 0 0 / 0.28)`                                                                          |
| `--coss-shadow-btn-outline`        | `0 1px 2px 0 rgb(15 23 42 / 0.04), inset 0 -1px 0 0 rgb(15 23 42 / 0.04)`                                             | `0 1px 2px 0 rgb(0 0 0 / 0.32), inset 0 1px 0 0 rgb(255 255 255 / 0.06)`                                       |
| `--coss-shadow-control`            | `0 1px 2px 0 rgb(15 23 42 / 0.04), inset 0 1px 0 0 rgb(255 255 255 / 0.8)`                                            | `0 1px 2px 0 rgb(0 0 0 / 0.25), inset 0 1px 0 0 rgb(255 255 255 / 0.05)`                                       |
| `--coss-shadow-dialog`             | `0 20px 44px -12px rgb(15 23 42 / 0.22), 0 4px 12px -4px rgb(15 23 42 / 0.1), inset 0 1px 0 0 rgb(255 255 255 / 0.8)` | `0 24px 48px -12px rgb(0 0 0 / 0.65), inset 0 1px 0 0 rgb(255 255 255 / 0.08)`                                 |

### 2.4 Bloque CSS Base Copiable (`global.css` — Tailwind CSS v4)

Este bloque es la fuente de verdad lista para copiar en cualquier proyecto Tailwind v4 (o para reutilizar sus `:root` custom properties en CSS plano / Electron / Tauri):

```css
@import 'tailwindcss';

:root {
  color-scheme: light;

  /* Surfaces */
  --color-surface: #fafafa;
  --color-surface-elevated: #ffffff;
  --color-surface-subtle: #f1f2f4;

  /* Borders */
  --color-border: #e4e4e7;
  --color-border-subtle: #ededf0;
  --color-border-strong: #8a9099;

  /* Typography */
  --color-text: #09090b;
  --color-text-secondary: #52525b;

  /* Primary accent (Petróleo & Cian) */
  --color-accent: #0f5f73;
  --color-accent-hover: #0b4a59;
  --color-accent-contrast: #ffffff;
  --color-accent-soft: #e6f2f5;
  --color-accent-soft-text: #0b4a59;

  /* Brand mark tokens (SpeedIA Orbital-S) */
  --color-brand-primary: var(--color-accent);
  --color-brand-secondary: #1992ab;
  --color-brand-orbit: #72cbd9;
  --color-brand-orbit-front: #22b8cf;

  /* Keyboard focus ring */
  --color-focus: #0f5f73;

  /* Traffic-light / semantic states */
  --color-comfortable-bg: #dcfce7;
  --color-comfortable-border: #86efac;
  --color-comfortable-text: #166534;
  --color-comfortable-solid: #15803d;

  --color-tight-bg: #fef3c7;
  --color-tight-border: #fcd34d;
  --color-tight-text: #92400e;
  --color-tight-solid: #b45309;

  --color-no-fit-bg: #fee2e2;
  --color-no-fit-border: #fca5a5;
  --color-no-fit-text: #991b1b;
  --color-no-fit-solid: #b91c1c;

  /* Elevation & 1px bevels */
  --shadow-card: 0 1px 2px 0 rgb(15 23 42 / 0.04), inset 0 1px 0 0 rgb(255 255 255 / 0.85);
  --shadow-card-hover:
    0 8px 20px -6px rgb(15 23 42 / 0.1), 0 2px 6px -2px rgb(15 23 42 / 0.05),
    inset 0 1px 0 0 rgb(255 255 255 / 0.9);
  --coss-shadow-btn-primary:
    0 1px 2px 0 rgb(15 95 115 / 0.28), inset 0 1px 0 0 rgb(255 255 255 / 0.2);
  --coss-shadow-btn-primary-active: inset 0 1px 2px 0 rgb(0 0 0 / 0.18);
  --coss-shadow-btn-outline:
    0 1px 2px 0 rgb(15 23 42 / 0.04), inset 0 -1px 0 0 rgb(15 23 42 / 0.04);
  --coss-shadow-control: 0 1px 2px 0 rgb(15 23 42 / 0.04), inset 0 1px 0 0 rgb(255 255 255 / 0.8);
  --coss-shadow-dialog:
    0 20px 44px -12px rgb(15 23 42 / 0.22), 0 4px 12px -4px rgb(15 23 42 / 0.1),
    inset 0 1px 0 0 rgb(255 255 255 / 0.8);
}

/* Dark tokens: automatic prefers-color-scheme fallback + manual [data-theme='dark'] override */
@media (prefers-color-scheme: dark) {
  :root:not([data-theme='light']) {
    color-scheme: dark;

    --color-surface: #09090b;
    --color-surface-elevated: #111114;
    --color-surface-subtle: #18181b;

    --color-border: #27272a;
    --color-border-subtle: #1f1f23;
    --color-border-strong: #71717a;

    --color-text: #fafafa;
    --color-text-secondary: #a1a1aa;

    --color-accent: #5cc8d7;
    --color-accent-hover: #7ad4e3;
    --color-accent-contrast: #062026;
    --color-accent-soft: #102d36;
    --color-accent-soft-text: #8ae0ed;

    --color-brand-primary: var(--color-accent);
    --color-brand-secondary: #2da5b8;
    --color-brand-orbit: #25798c;
    --color-brand-orbit-front: #86e5f2;

    --color-focus: #5cc8d7;

    --color-comfortable-bg: #052e16;
    --color-comfortable-border: #166534;
    --color-comfortable-text: #86efac;
    --color-comfortable-solid: #4ade80;

    --color-tight-bg: #451a03;
    --color-tight-border: #92400e;
    --color-tight-text: #fcd34d;
    --color-tight-solid: #fbbf24;

    --color-no-fit-bg: #450a0a;
    --color-no-fit-border: #991b1b;
    --color-no-fit-text: #fca5a5;
    --color-no-fit-solid: #f87171;

    --shadow-card: 0 1px 2px 0 rgb(0 0 0 / 0.4), inset 0 1px 0 0 rgb(255 255 255 / 0.06);
    --shadow-card-hover:
      0 10px 24px -6px rgb(0 0 0 / 0.55), 0 2px 6px -2px rgb(0 0 0 / 0.35),
      inset 0 1px 0 0 rgb(255 255 255 / 0.1);
    --coss-shadow-btn-primary:
      0 1px 2px 0 rgb(0 0 0 / 0.4), inset 0 1px 0 0 rgb(255 255 255 / 0.22);
    --coss-shadow-btn-primary-active: inset 0 1px 2px 0 rgb(0 0 0 / 0.28);
    --coss-shadow-btn-outline:
      0 1px 2px 0 rgb(0 0 0 / 0.32), inset 0 1px 0 0 rgb(255 255 255 / 0.06);
    --coss-shadow-control: 0 1px 2px 0 rgb(0 0 0 / 0.25), inset 0 1px 0 0 rgb(255 255 255 / 0.05);
    --coss-shadow-dialog:
      0 24px 48px -12px rgb(0 0 0 / 0.65), inset 0 1px 0 0 rgb(255 255 255 / 0.08);
  }
}

:root[data-theme='dark'] {
  color-scheme: dark;
  /* Replicar exactamente los mismos tokens del bloque @media dark anterior */
  --color-surface: #09090b;
  --color-surface-elevated: #111114;
  --color-surface-subtle: #18181b;
  --color-border: #27272a;
  --color-border-subtle: #1f1f23;
  --color-border-strong: #71717a;
  --color-text: #fafafa;
  --color-text-secondary: #a1a1aa;
  --color-accent: #5cc8d7;
  --color-accent-hover: #7ad4e3;
  --color-accent-contrast: #062026;
  --color-accent-soft: #102d36;
  --color-accent-soft-text: #8ae0ed;
  --color-brand-primary: var(--color-accent);
  --color-brand-secondary: #2da5b8;
  --color-brand-orbit: #25798c;
  --color-brand-orbit-front: #86e5f2;
  --color-focus: #5cc8d7;
  --color-comfortable-bg: #052e16;
  --color-comfortable-border: #166534;
  --color-comfortable-text: #86efac;
  --color-comfortable-solid: #4ade80;
  --color-tight-bg: #451a03;
  --color-tight-border: #92400e;
  --color-tight-text: #fcd34d;
  --color-tight-solid: #fbbf24;
  --color-no-fit-bg: #450a0a;
  --color-no-fit-border: #991b1b;
  --color-no-fit-text: #fca5a5;
  --color-no-fit-solid: #f87171;
  --shadow-card: 0 1px 2px 0 rgb(0 0 0 / 0.4), inset 0 1px 0 0 rgb(255 255 255 / 0.06);
  --shadow-card-hover:
    0 10px 24px -6px rgb(0 0 0 / 0.55), 0 2px 6px -2px rgb(0 0 0 / 0.35),
    inset 0 1px 0 0 rgb(255 255 255 / 0.1);
  --coss-shadow-btn-primary: 0 1px 2px 0 rgb(0 0 0 / 0.4), inset 0 1px 0 0 rgb(255 255 255 / 0.22);
  --coss-shadow-btn-primary-active: inset 0 1px 2px 0 rgb(0 0 0 / 0.28);
  --coss-shadow-btn-outline: 0 1px 2px 0 rgb(0 0 0 / 0.32), inset 0 1px 0 0 rgb(255 255 255 / 0.06);
  --coss-shadow-control: 0 1px 2px 0 rgb(0 0 0 / 0.25), inset 0 1px 0 0 rgb(255 255 255 / 0.05);
  --coss-shadow-dialog:
    0 24px 48px -12px rgb(0 0 0 / 0.65), inset 0 1px 0 0 rgb(255 255 255 / 0.08);
}

:root[data-theme='light'] {
  color-scheme: light;
}

@theme inline {
  --color-surface: var(--color-surface);
  --color-surface-elevated: var(--color-surface-elevated);
  --color-surface-subtle: var(--color-surface-subtle);
  --color-border: var(--color-border);
  --color-border-subtle: var(--color-border-subtle);
  --color-border-strong: var(--color-border-strong);
  --color-ink: var(--color-text);
  --color-ink-secondary: var(--color-text-secondary);
  --color-accent: var(--color-accent);
  --color-accent-hover: var(--color-accent-hover);
  --color-accent-contrast: var(--color-accent-contrast);
  --color-accent-soft: var(--color-accent-soft);
  --color-accent-soft-text: var(--color-accent-soft-text);
  --color-focus: var(--color-focus);

  --color-comfortable-bg: var(--color-comfortable-bg);
  --color-comfortable-border: var(--color-comfortable-border);
  --color-comfortable-text: var(--color-comfortable-text);
  --color-comfortable-solid: var(--color-comfortable-solid);

  --color-tight-bg: var(--color-tight-bg);
  --color-tight-border: var(--color-tight-border);
  --color-tight-text: var(--color-tight-text);
  --color-tight-solid: var(--color-tight-solid);

  --color-no-fit-bg: var(--color-no-fit-bg);
  --color-no-fit-border: var(--color-no-fit-border);
  --color-no-fit-text: var(--color-no-fit-text);
  --color-no-fit-solid: var(--color-no-fit-solid);

  --font-sans:
    system-ui, -apple-system, 'Segoe UI', Roboto, 'Helvetica Neue', Arial, 'Noto Sans', sans-serif;
  --font-mono:
    ui-monospace, 'SFMono-Regular', Menlo, Monaco, Consolas, 'Liberation Mono', monospace;
}

@layer base {
  html {
    font-family: var(--font-sans);
    background-color: var(--color-surface);
    color: var(--color-text);
    scroll-behavior: smooth;
  }

  @media (prefers-reduced-motion: reduce) {
    html {
      scroll-behavior: auto;
    }
  }

  body {
    background-color: var(--color-surface);
    color: var(--color-text);
  }

  :focus-visible {
    outline: 2px solid var(--color-focus);
    outline-offset: 2px;
  }
}
```

### 2.5 Gestión de Tema Anti-FOUC

- **Clave de almacenamiento:** `localStorage` clave `'speedia-theme'` con valores `'light'` o `'dark'` (solo se escribe si el usuario conmuta manualmente).
- **Aplicación síncrona antes del primer pintado:** cargar un script externo mínimo en `<head>` (`theme-init.js`, mismo origen para cumplir `script-src 'self'`) que lea `localStorage.getItem('speedia-theme')` dentro de un `try/catch` (por si `localStorage` lanza `SecurityError` en modo estricto) y asigne `document.documentElement.dataset.theme`.
- **Botón de cambio sin parpadeo:** usar dos `<span>` con `data-theme-when="light"` y `data-theme-when="dark"` cuya visibilidad (`inline-flex` vs `none`) se controla exclusivamente por CSS (`:root[data-theme=...]` y `@media (prefers-color-scheme: dark)`). Anunciar cada cambio mediante una región `aria-live="polite"`.

---

## 3. Tipografía y Escala Editorial

### 3.1 Familias

- **Sans (UI y prosa):** `system-ui, -apple-system, 'Segoe UI', Roboto, 'Helvetica Neue', Arial, 'Noto Sans', sans-serif`
- **Mono (datos técnicos):** `ui-monospace, 'SFMono-Regular', Menlo, Monaco, Consolas, 'Liberation Mono', monospace`
- **Renderizado:** aplicar `antialiased` en `body`.

### 3.2 Jerarquía Tipográfica

| Rol                           | Clases Tailwind exactas                                                                                                    | Notas de uso                                            |
| ----------------------------- | -------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------- |
| **Eyebrow / Ceja**            | `bg-accent-soft text-accent-soft-text inline-flex items-center rounded-full px-3 py-1 text-xs font-semibold tracking-wide` | Contexto breve arriba del `h1`                          |
| **H1 Hero (Portada/Landing)** | `text-ink text-3xl font-bold tracking-[-0.03em] text-balance sm:text-4xl lg:text-5xl lg:leading-[1.08]`                    | Título principal de impacto limpio                      |
| **H1 Página interna / App**   | `text-ink text-3xl font-bold tracking-[-0.03em] sm:text-4xl`                                                               | Catálogo, fichas, vistas principales de app             |
| **H2 Sección**                | `text-ink text-2xl font-bold tracking-tight sm:text-3xl`                                                                   | Secciones mayores                                       |
| **H2 Subsección / Dialog**    | `text-ink text-lg font-bold tracking-tight` / `text-xl leading-tight font-bold tracking-tight`                             | Bloques funcionales o título de modal                   |
| **Cabecera de `Frame`**       | `text-ink text-sm font-semibold tracking-[-0.01em]` (o `text-base sm:text-lg tracking-[-0.015em]`)                         | Siempre en la franja exterior del `Frame`               |
| **Lead / Subtítulo Hero**     | `text-ink-secondary max-w-2xl text-base leading-relaxed sm:text-lg` (o `max-w-3xl`)                                        | Limitar ancho para lectura cómoda                       |
| **Cuerpo estándar**           | `text-ink-secondary text-sm leading-relaxed`                                                                               | Descripciones de tarjetas, alertas, listas              |
| **Etiquetas de formulario**   | `text-ink block text-sm font-medium` (o `font-semibold` en modales)                                                        | Siempre asociadas con `htmlFor`                         |
| **Metadatos / Microcopy**     | `text-ink-secondary text-xs leading-relaxed`                                                                               | Ayudas bajo inputs, notas de privacidad, aclaraciones   |
| **Wordmark Marca**            | `text-ink text-lg font-semibold tracking-tight` + sufijo `text-ink-secondary ml-0.5 text-sm font-medium`                   | `SpeedIA Web`, `SpeedIA Desktop`, `SpeedIA Bench`, etc. |
| **Datos técnicos / Hashes**   | `font-mono text-xs font-semibold` (comandos principales: `text-sm font-semibold`) + `select-all`                           | Versiones, tags, GB, contexto (`32K`), SHA-256, CLI     |

### 3.3 Formato Determinista de Números Técnicos

Evitar discrepancias de espacios no separables (`Intl`) entre SSR y cliente:

- **Decimales:** coma en español (`16,5 GB`, `7,2B`), punto en inglés (`16.5 GB`, `7.2B`), recortando ceros sobrantes.
- **Unidades:** espacio estándar antes de `GB` y `%` (`85 %`, `~9,6 GB`), sin espacio antes de `B` y `K` (`8B`, `128K`).
- **Estimaciones:** anteponer `~` y etiqueta explícita `aprox.` / `approx.` siempre que un valor no haya sido medido directamente.

---

## 4. Layout, Rejilla, Espaciado y Geometría

### 4.1 Contenedor y Ritmo Vertical (Aplicaciones Web / Portales)

- **Ancho máximo del contenido:** `max-w-5xl` (`1024px`) centrado con `mx-auto px-4 sm:px-6`.
- **Padding del `<main>`:** `py-10 sm:py-14`, `flex-1`, `relative z-10`, `tabindex="-1"` (destino del skip-link).
- **Ritmo vertical entre secciones:**
  - Portada / Landing: `space-y-16 sm:space-y-20`
  - Páginas de detalle / guías: `space-y-10 sm:space-y-12` (o `space-y-12 sm:space-y-16`)
  - Vistas de herramienta interactiva (catálogo / calculadoras): `space-y-8 sm:space-y-10`

### 4.2 Adaptación a Aplicaciones de Escritorio (SpeedIA Desktop / Bench / Router)

Para apps de escritorio (Tauri / Electron / Webview) con ventana fija y alta densidad operativa:

- **Estructura de shell:**
  - Sidebar lateral izquierdo (220–260px) sobre `bg-surface-subtle` con `border-r border-border`.
  - Cabecera superior compacta (48–56px) sobre `bg-surface-elevated/85 backdrop-blur-md border-b border-border` con estado del runtime local (`127.0.0.1`), variante de `BrandLogo` y controles de tema/idioma.
  - Área de trabajo principal sobre `bg-surface` con `p-5 sm:p-6`, agrupando módulos en `Frame` + `FramePanel` (`gap-4` / `gap-5`).
- **Omisión opcional del fondo de partículas:** en vistas de telemetría local, consola o chat de alta densidad, desactiva `cursor-particles` para maximizar legibilidad y ahorrar CPU/GPU.

### 4.3 Capas `z-index`

| Capa   | Elemento                                                                |
| ------ | ----------------------------------------------------------------------- |
| `z-0`  | Canvas ambiental `cursor-particles-canvas` (`fixed inset-0`)            |
| `z-10` | `<main>` y `<footer>`                                                   |
| `z-40` | `<header>` sticky (`bg-surface-elevated/85 backdrop-blur-md`)           |
| `z-50` | Skip-link enfocado, popover de opciones (`details`), modales (`Dialog`) |

### 4.4 Escala de Radios de Borde (Border Radius)

| Radio          | Valor      | Uso exacto                                                                                             |
| -------------- | ---------- | ------------------------------------------------------------------------------------------------------ |
| `rounded-2xl`  | `1rem`     | Contenedores externos `Frame` (`coss-frame-shell`), `Card`, `DialogPopup`, `Empty`                     |
| `rounded-xl`   | `0.75rem`  | Paneles internos `FramePanel` (`coss-frame-panel`), `Alert`, KPI cards, `<details>` grandes            |
| `rounded-lg`   | `0.5rem`   | Botones estándar, inputs, selects, textareas, `SegmentedControl` shell, cajas de comandos              |
| `rounded-md`   | `0.375rem` | `Badge`, botones `xs`/`sm`/`icon-sm`, ítem activo de `SegmentedControl`, links de nav, chips de código |
| `rounded-full` | `9999px`   | Pills de eyebrow, badges de contador compacto, spinners                                                |

> **Regla óptica de radios concéntricos:** cuando un `FramePanel` (`rounded-xl`, `12px`) vive dentro de un `Frame` (`rounded-2xl`, `16px`) con `p-1` (`4px`), la diferencia (`16px - 4px = 12px`) produce esquinas concéntricas perfectas. Respeta siempre `R_interno = R_externo - padding`.

### 4.5 Patrones de Grid Responsivo

- **Hero asimétrico:** `grid gap-10 lg:grid-cols-[minmax(0,1.2fr)_minmax(0,0.9fr)] lg:items-start lg:gap-12`
- **Rejilla de tarjetas / pilares / catálogo:** `grid gap-4 sm:grid-cols-2` o `grid gap-5 md:grid-cols-2`
- **Rejilla de 3 columnas (guías / comandos por OS):** `grid gap-4 md:grid-cols-3` o `grid gap-3 lg:grid-cols-3`
- **Formulario técnico / KPIs de 4 columnas:** `grid gap-4 md:grid-cols-2 lg:grid-cols-4`
- **Footer de 3 columnas:** `grid gap-8 sm:grid-cols-[minmax(0,1.2fr)_minmax(0,0.7fr)_minmax(0,1.1fr)]`
- **Regla anti-overflow móvil (`375px`):** usar siempre `min-w-0` en contenedores flex/grid que contengan texto técnico, y `break-all` o `overflow-x-auto` en hashes, rutas y comandos CLI.

---

## 5. Arquitectura de Componentes (Estilo coss ui + Base UI)

Stack de referencia: **Tailwind CSS v4**, **`@base-ui/react`** (accesibilidad headless sin estilos inline), **`class-variance-authority` (CVA)**, **`clsx` + `tailwind-merge`** (`cn()`), e iconos **`lucide-react`**.

### 5.1 Clases CSS Reutilizables de Componentes

Añadir en `@layer components`:

```css
@layer components {
  /* Evitar doble anillo en inputs envueltos en contenedores control */
  [data-slot='input']:focus-visible,
  [data-slot='textarea']:focus-visible {
    outline: none;
  }

  /* Patrón insignia: bandeja anidada Frame + FramePanel */
  .coss-frame-shell {
    background-color: var(--color-surface-subtle);
    border: 1px solid var(--color-border-subtle);
    border-radius: 1rem;
    padding: 0.25rem;
  }

  .coss-frame-panel {
    background-color: var(--color-surface-elevated);
    border: 1px solid var(--color-border);
    box-shadow: var(--shadow-card);
    border-radius: 0.75rem;
  }

  .surface-card,
  .coss-card {
    background-color: var(--color-surface-elevated);
    border: 1px solid var(--color-border);
    box-shadow: var(--shadow-card);
    border-radius: 1rem;
  }

  .coss-frame {
    background-color: var(--color-surface-subtle);
    border: 1px solid var(--color-border);
    box-shadow: var(--shadow-card);
  }

  .coss-segmented-active {
    background-color: var(--color-surface-elevated);
    color: var(--color-text);
    box-shadow:
      0 1px 2px 0 rgb(0 0 0 / 0.08),
      0 0 0 1px var(--color-border);
  }

  .coss-btn-primary {
    box-shadow: var(--coss-shadow-btn-primary);
  }

  .coss-btn-primary:active:not(:disabled) {
    box-shadow: var(--coss-shadow-btn-primary-active);
  }

  .coss-btn-outline {
    box-shadow: var(--coss-shadow-btn-outline);
  }

  .coss-control {
    box-shadow: var(--coss-shadow-control);
  }

  .coss-dialog {
    box-shadow: var(--coss-shadow-dialog);
  }

  /* Elevación hover SOLO para tarjetas clicables */
  .card-interactive {
    transition:
      border-color 150ms ease,
      box-shadow 150ms ease,
      background-color 150ms ease,
      transform 150ms ease;
  }

  @media (hover: hover) {
    .card-interactive:hover {
      border-color: var(--color-accent);
      box-shadow: var(--shadow-card-hover);
      transform: translateY(-2px);
    }
  }

  .control-field {
    transition:
      border-color 150ms ease,
      background-color 150ms ease,
      box-shadow 150ms ease;
  }

  @media (hover: hover) {
    .control-field:hover:not(:disabled):not([aria-invalid='true']) {
      border-color: var(--color-accent);
    }
  }

  .btn-press {
    transition:
      background-color 150ms ease,
      border-color 150ms ease,
      color 150ms ease,
      opacity 150ms ease,
      transform 100ms ease;
  }

  .btn-press:active:not(:disabled) {
    transform: scale(0.985);
  }

  @media (hover: hover) {
    .btn-outline-hover:hover:not(:disabled) {
      border-color: var(--color-accent);
      background-color: var(--color-surface-subtle);
    }
  }

  .hover-arrow {
    display: inline-block;
    transition: transform 150ms ease;
  }

  @media (hover: hover) {
    .group:hover .hover-arrow {
      transform: translateX(3px);
    }
  }

  /* Desplegable nativo <details><summary> con chevron CSS-only */
  .disclosure-summary {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.75rem;
    list-style: none;
    cursor: pointer;
    border-radius: 0.5rem;
    transition:
      background-color 150ms ease,
      color 150ms ease;
  }

  .disclosure-summary::-webkit-details-marker {
    display: none;
  }

  .disclosure-summary::after {
    content: '';
    width: 0.5rem;
    height: 0.5rem;
    flex-shrink: 0;
    border-right: 2px solid currentColor;
    border-bottom: 2px solid currentColor;
    opacity: 0.75;
    transform: translateY(-2px) rotate(45deg);
    transition:
      transform 150ms ease,
      opacity 150ms ease;
  }

  details[open] > .disclosure-summary {
    border-bottom-left-radius: 0;
    border-bottom-right-radius: 0;
  }

  details[open] > .disclosure-summary::after {
    transform: translateY(2px) rotate(-135deg);
  }

  @media (hover: hover) {
    .disclosure-summary:hover {
      background-color: var(--color-surface-subtle);
      color: var(--color-accent);
    }

    .disclosure-summary:hover::after {
      opacity: 1;
    }
  }

  /* Feedback transitorio para botones de copiado [data-copy-state] */
  [data-copy-state='copying'] {
    cursor: progress;
    opacity: 0.8;
  }

  [data-copy-state='copied'] {
    background-color: var(--color-comfortable-bg);
    border-color: var(--color-comfortable-border);
    color: var(--color-comfortable-text);
  }

  [data-copy-state='failed'] {
    background-color: var(--color-tight-bg);
    border-color: var(--color-tight-border);
    color: var(--color-tight-text);
  }

  @media (prefers-reduced-motion: reduce) {
    .card-interactive,
    .control-field,
    .btn-press,
    .disclosure-summary,
    .disclosure-summary::after,
    .hover-arrow {
      transition: none;
    }

    .card-interactive:hover,
    .btn-press:active:not(:disabled),
    .group:hover .hover-arrow {
      transform: none;
    }
  }
}
```

### 5.2 Catálogo de Primitivas UI

#### 1. `Frame` + `FrameHeader` + `FramePanel` + `FrameFooter` (Patrón Principal)

Arquitectura distintiva de SpeedIA: los metadatos, títulos y acciones de cabecera/pie viven sobre la bandeja exterior sutil (`bg-surface-subtle`), mientras que el contenido sustantivo vive dentro de un panel nítido elevado (`bg-surface-elevated`).

- **`Frame`:** `coss-frame-shell relative flex flex-col gap-1`
- **`FrameHeader`:** `flex flex-col gap-1 px-4 py-3 sm:px-5`
- **`FramePanel`:** `coss-frame-panel relative p-4 sm:p-5` (o `divide-border-subtle divide-y` para listas de pasos, o `overflow-x-auto p-0` para tablas)
- **`FrameFooter`:** `flex items-center justify-between gap-3 px-4 py-2.5 sm:px-5`
- **Cuándo usar `Card` (`coss-card`) en su lugar:** paneles secundarios colapsables (p. ej. filtros avanzados), tarjetas simples clicables (barra de salto OS) o métricas KPI individuales dentro de otro panel.

#### 2. `Button`

- **Base:** `relative inline-flex shrink-0 cursor-pointer items-center justify-center gap-2 rounded-lg border text-sm font-medium whitespace-nowrap outline-none transition-[background-color,border-color,color,box-shadow,transform] duration-150 active:not-disabled:scale-[0.985] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-60 motion-reduce:transition-none motion-reduce:active:scale-100 [&_svg:not([class*="size-"])]:size-4`
- **Variantes:**
  - `default` (primario): `coss-btn-primary border-accent bg-accent text-accent-contrast font-semibold hover:bg-accent-hover`
  - `outline`: `coss-btn-outline border-border-strong bg-surface-elevated text-ink font-semibold hover:border-accent hover:bg-surface-subtle`
  - `secondary`: `border-border bg-surface-subtle text-ink font-medium hover:border-border-strong hover:bg-surface`
  - `ghost`: `border-transparent bg-transparent text-ink-secondary hover:bg-surface-subtle hover:text-ink`
  - `link`: `border-transparent bg-transparent px-1 text-accent font-semibold underline underline-offset-4 hover:text-accent-hover`
- **Tamaños:**
  - `xs`: `min-h-7 gap-1 rounded-md px-2 text-xs`
  - `sm`: `min-h-8 gap-1.5 rounded-md px-2.5 text-xs`
  - `default`: `min-h-10 px-3.5 text-sm`
  - `lg`: `min-h-11 px-5 text-sm font-semibold`
  - `icon`: `size-10`
  - `icon-sm`: `size-8 rounded-md`
- **Estado `loading`:** añade `data-loading`, vuelve el texto transparente (`data-loading:text-transparent`) para preservar el ancho exacto del botón, y centra un `Spinner` con `text-current`.

#### 3. `Badge` y Semáforo de Estado (`FitBadge`)

- **Base `Badge`:** `inline-flex max-w-full shrink-0 items-center justify-center gap-1 rounded-md border border-transparent font-semibold [&_svg:not([class*="size-"])]:size-3.5`
- **Tamaños:** `sm` (`min-h-5 px-1.5 py-0.5 text-xs`), `default` (`min-h-6 px-2 py-0.5 text-xs`), `lg` (`min-h-7 px-2.5 py-1 text-xs`).
- **Variantes:**
  - `default`: `bg-accent text-accent-contrast`
  - `info`: `bg-accent-soft text-accent-soft-text border-border-subtle`
  - `secondary`: `border-border bg-surface-subtle text-ink-secondary font-medium`
  - `outline`: `border-border bg-surface-elevated text-ink font-medium`
  - `success`: `bg-comfortable-bg border-comfortable-border text-comfortable-text`
  - `warning`: `bg-tight-bg border-tight-border text-tight-text`
  - `error`: `bg-no-fit-bg border-no-fit-border text-no-fit-text`
- **Regla Semáforo (`FitBadge`):** jamás comuniques un estado solo con color. Empareja siempre:
  - **Holgado / Éxito (`success`):** círculo con check + texto explícito.
  - **Justo / Aviso (`warning`):** triángulo con `!` + texto explícito.
  - **No cabe / Error (`error`):** círculo con `×` + texto explícito.

#### 4. Controles de Formulario (`Input`, `InputGroup`, `Textarea`, `Select`, `SegmentedControl`)

- **Contenedor de control (`Input`, `InputGroup`, `Textarea`):** `coss-control border-border-strong bg-surface-elevated focus-within:border-accent focus-within:ring-accent/25 has-aria-invalid:border-no-fit-solid has-aria-invalid:ring-no-fit-solid/20 relative inline-flex w-full rounded-lg border transition-[border-color,box-shadow] duration-150 focus-within:ring-2 has-disabled:opacity-60`
- **`Select` nativo:** `coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full cursor-pointer rounded-lg border px-3 py-2 text-sm`
- **`Textarea` técnico (JSON/logs):** `font-mono text-xs leading-relaxed sm:text-sm p-3 resize-y`, con `spellCheck={false}`.
- **`Checkbox`:** `border-border-strong accent-accent h-4 w-4 cursor-pointer rounded border`.
- **`File Input`:** botón nativo estilizado con `file:bg-accent-soft file:text-accent-soft-text file:hover:bg-accent file:hover:text-accent-contrast file:rounded-md file:border-0 file:px-3 file:py-1.5 file:text-xs file:font-semibold`.
- **`SegmentedControl` (selector de 2–3 opciones excluyentes):**
  - Contenedor: `bg-surface-subtle border-border grid min-h-10 grid-cols-3 gap-0.5 rounded-lg border p-1` (o `inline-flex min-h-9 p-0.5` para selector compacto de idioma).
  - Opción activa (`aria-pressed="true"`): `coss-segmented-active inline-flex min-h-7.5 items-center justify-center rounded-md px-2 text-xs font-semibold`.
  - Opción inactiva: `text-ink-secondary hover:text-ink inline-flex min-h-7.5 items-center justify-center rounded-md px-2 text-xs font-medium`.
- **Error de campo:** `<p role="alert" class="text-no-fit-text text-xs font-medium">`, vinculado con `aria-describedby` y `aria-invalid="true"`.

#### 5. `Alert`

- **Base:** `relative grid w-full items-start gap-x-3 gap-y-1 rounded-xl border px-4 py-3 text-sm has-[>svg]:grid-cols-[1rem_1fr] [&>svg]:mt-0.5 [&>svg]:size-4 [&>svg]:shrink-0`
- **Variantes:**
  - `default`: `border-border bg-surface-subtle text-ink-secondary [&>svg]:text-accent`
  - `info`: `border-border bg-accent-soft/60 text-ink [&>svg]:text-accent`
  - `success`: `border-comfortable-border bg-comfortable-bg text-comfortable-text [&>svg]:text-comfortable-text`
  - `warning`: `border-tight-border bg-tight-bg text-tight-text [&>svg]:text-tight-text`
  - `error`: `border-no-fit-border bg-no-fit-bg text-no-fit-text [&>svg]:text-no-fit-text`

#### 6. `Dialog` (Modal)

- **Backdrop:** `fixed inset-0 z-50 bg-slate-950/60 backdrop-blur-[2px] transition-opacity duration-150`
- **Popup:** `coss-dialog border-border bg-surface-elevated text-ink relative flex max-h-[90vh] w-full max-w-2xl min-w-0 flex-col overflow-hidden rounded-2xl border transition-[opacity,transform] duration-150` (entrada/salida con `scale-[0.985]` y `opacity-0`).
- **Anatomía en 3 zonas fijas:**
  - `DialogHeader`: `border-b border-border-subtle p-5 pr-16 sm:p-6 sm:pr-16` (reserva espacio para botón cerrar `absolute top-3.5 right-3.5` con `Button size="icon" variant="outline"`).
  - `DialogPanel`: `min-h-0 flex-1 overflow-y-auto p-5 sm:p-6` (scroll nativo, evitando inyectar `<style>` inline).
  - `DialogFooter`: `border-t border-border-subtle bg-surface-subtle/70 flex flex-col-reverse gap-2 px-5 py-3.5 sm:flex-row sm:justify-end sm:px-6`.

#### 7. `Empty` (Estado Vacío / Sin Resultados)

- Contenedor centrado (`px-6 py-10 sm:py-12 text-center text-balance gap-5`), con borde discontinuo `border-dashed` o envuelto dentro de `Frame` > `FramePanel`.
- **Media:** preferentemente `OrbiMascot` (`variant="thinking"` o `"error"`, tamaño `84px`), o `EmptyMedia variant="icon"` con baraja de 2 tarjetas de fondo inclinadas (`-translate-x-2.5 -rotate-12` y `translate-x-2.5 rotate-12`).
- Siempre incluye: título claro, explicación honesta y al menos una acción directa de recuperación (ej. «Restablecer filtros»).

#### 8. Cabecera Sticky, Navegación y Menú de Opciones

- **Header:** `border-border bg-surface-elevated/85 sticky top-0 z-40 border-b backdrop-blur-md`
- **Links de navegación:** `text-ink-secondary hover:bg-surface-subtle hover:text-ink inline-flex min-h-10 items-center rounded-md px-3 py-1.5 text-sm font-medium underline-offset-4 transition-colors`.
  - Estado activo (`aria-current="page"`): `bg-accent-soft text-accent-soft-text font-semibold underline`.
- **Menú de Opciones:** implementado con `<details class="relative shrink-0">` (funciona sin JS; JS opcional añade cierre al hacer clic fuera y con `Escape` devolviendo el foco al botón). Panel flotante: `coss-frame-shell coss-dialog absolute top-full right-0 z-50 mt-2 w-56 max-w-[calc(100vw-2rem)]`.

#### 9. Tablas Técnicas y Bloques de Comandos / Checksums

- **Tablas:** envueltas en `coss-frame-shell` > `coss-frame-panel overflow-x-auto p-0`.
  - `thead`: `border-border bg-surface-subtle border-b text-xs font-semibold`
  - `tbody`: `divide-border-subtle divide-y`; filas `hover:bg-surface-subtle/70 align-top transition-colors`.
  - Incluir siempre `<caption class="sr-only">` y `scope="col"` / `scope="row"`.
- **Bloques de comandos y SHA-256:**
  - Contenedor: `border-border bg-surface-subtle rounded-lg border p-3.5` (o `p-4`).
  - Texto en `<code>` con `font-mono text-xs sm:text-sm font-semibold break-all select-all`.
  - Botón copiar con `data-copy-text`, feedback visual de `2.4s` (`data-copy-state="copied"|"failed"`), selección automática del código si falla `navigator.clipboard`, y anuncio en `aria-live="polite"`.

---

## 6. Identidad de Marca del Ecosistema: Logotipo `Orbital-S`

El logotipo oficial de SpeedIA es un monograma geométrico **`Orbital-S`** en `viewBox="0 0 32 32"` construido con **máscaras SVG transparentes reales** (nunca halos pintados del color del fondo, para que funcione sobre cualquier superficie clara u oscura) y vinculado al 100 % a las variables `--color-brand-*`.

### 6.1 Las 4 Variantes Oficiales del Ecosistema

| Variante (`variant`) | Producto        | Sufijo Wordmark | Distintivo Geométrico                                                                     |
| -------------------- | --------------- | --------------- | ----------------------------------------------------------------------------------------- |
| `web`                | SpeedIA Web     | `Web`           | `MASTER_S` con gradiente vertical + 1 órbita inclinada + 1 nodo superior derecho          |
| `desktop-open`       | SpeedIA Desktop | `Desktop`       | Anillo exterior sutil (`r="14.2" opacity="0.22"`) + `MASTER_S` sólido + 2 nodos opuestos  |
| `bench`              | SpeedIA Bench   | `Bench`         | Dial calibrado de 270° + 7 marcas radiales (5 activas, 2 inactivas) + `Orbital-S` al 70 % |
| `router`             | SpeedIA Router  | `Router`        | Doble órbita cruzada (A y B) + `MASTER_S` al 88 % + 3 nodos distribuidos                  |

- **Tamaños estándar del isotipo:** `28px` (`h-7 w-7`, tarjetas/badges), `32px` (`h-8 w-8`, header/footer), `48px` (`h-9 w-9 sm:h-10 sm:w-10 lg:h-12 lg:w-12`, hero de producto).
- **Favicon oficial:** cuadrado redondeado `32×32` con `rx="7.6"`, fondo `#0f5f73`, `Orbital-S` escalado al `0.78`, glifo `S` y nodo en `#ffffff`, órbita trasera `#72cbd9` (`opacity="0.92"`), órbita frontal `#22b8cf`.
- **Prefijos únicos de ID:** al renderizar varios logos en una misma página, prefija siempre los `id` de `<linearGradient>` y `<mask>` (ej. `header-web-g`, `footer-web-ms`) para evitar colisiones SVG en el DOM.

### 6.2 Geometría SVG Exacta (`viewBox="0 0 32 32"`)

```ts
export const MASTER_S =
  'M 23.15 6.65 L 22.65 6.11 L 22.06 5.73 L 21.45 5.40 L 20.85 5.12 L 20.24 4.87 L 19.63 4.66 L 19.02 4.48 L 18.41 4.33 L 17.81 4.22 L 17.21 4.14 L 16.61 4.09 L 16.03 4.07 L 15.45 4.09 L 14.88 4.14 L 14.32 4.23 L 13.77 4.35 L 13.24 4.50 L 12.72 4.70 L 12.21 4.93 L 11.73 5.21 L 11.27 5.52 L 10.84 5.88 L 10.44 6.28 L 10.08 6.72 L 9.77 7.21 L 9.50 7.72 L 9.30 8.27 L 9.16 8.85 L 9.08 9.43 L 9.07 10.03 L 9.12 10.62 L 9.24 11.21 L 9.41 11.78 L 9.65 12.33 L 9.93 12.87 L 10.26 13.39 L 10.63 13.89 L 11.05 14.38 L 11.50 14.85 L 11.99 15.31 L 12.52 15.75 L 13.09 16.20 L 13.70 16.63 L 14.35 17.06 L 15.01 17.47 L 15.58 17.89 L 16.06 18.29 L 16.49 18.68 L 16.86 19.07 L 17.17 19.45 L 17.44 19.81 L 17.65 20.16 L 17.82 20.49 L 17.94 20.79 L 18.03 21.06 L 18.08 21.30 L 18.10 21.51 L 18.11 21.69 L 18.10 21.83 L 18.07 21.95 L 18.05 22.05 L 18.02 22.14 L 17.99 22.22 L 17.96 22.30 L 17.92 22.38 L 17.88 22.47 L 17.82 22.57 L 17.74 22.68 L 17.65 22.81 L 17.53 22.94 L 17.38 23.07 L 17.21 23.22 L 17.01 23.36 L 16.77 23.50 L 16.51 23.63 L 16.22 23.76 L 15.91 23.88 L 15.56 23.98 L 15.19 24.07 L 14.80 24.14 L 14.38 24.20 L 13.93 24.23 L 13.47 24.25 L 12.98 24.24 L 12.48 24.21 L 11.95 24.15 L 11.40 24.07 L 10.84 23.97 L 10.24 23.86 L 9.55 23.85 A 0.82 0.82 0 0 0 8.85 25.35 L 9.35 25.89 L 9.94 26.27 L 10.55 26.60 L 11.15 26.88 L 11.76 27.13 L 12.37 27.34 L 12.98 27.52 L 13.59 27.67 L 14.19 27.78 L 14.79 27.86 L 15.39 27.91 L 15.97 27.93 L 16.55 27.91 L 17.12 27.86 L 17.68 27.77 L 18.23 27.65 L 18.76 27.50 L 19.28 27.30 L 19.79 27.07 L 20.27 26.79 L 20.73 26.48 L 21.16 26.12 L 21.56 25.72 L 21.92 25.28 L 22.23 24.79 L 22.50 24.28 L 22.70 23.73 L 22.84 23.15 L 22.92 22.57 L 22.93 21.97 L 22.88 21.38 L 22.76 20.79 L 22.59 20.22 L 22.35 19.67 L 22.07 19.13 L 21.74 18.61 L 21.37 18.11 L 20.95 17.62 L 20.50 17.15 L 20.01 16.69 L 19.48 16.25 L 18.91 15.80 L 18.30 15.37 L 17.65 14.94 L 16.99 14.53 L 16.42 14.11 L 15.94 13.71 L 15.51 13.32 L 15.14 12.93 L 14.83 12.55 L 14.56 12.19 L 14.35 11.84 L 14.18 11.51 L 14.06 11.21 L 13.97 10.94 L 13.92 10.70 L 13.90 10.49 L 13.89 10.31 L 13.90 10.17 L 13.93 10.05 L 13.95 9.95 L 13.98 9.86 L 14.01 9.78 L 14.04 9.70 L 14.08 9.62 L 14.12 9.53 L 14.18 9.43 L 14.26 9.32 L 14.35 9.19 L 14.47 9.06 L 14.62 8.93 L 14.79 8.78 L 14.99 8.64 L 15.23 8.50 L 15.49 8.37 L 15.78 8.24 L 16.09 8.12 L 16.44 8.02 L 16.81 7.93 L 17.20 7.86 L 17.62 7.80 L 18.07 7.77 L 18.53 7.75 L 19.02 7.76 L 19.52 7.79 L 20.05 7.85 L 20.60 7.93 L 21.16 8.03 L 21.76 8.14 L 22.45 8.15 A 0.82 0.82 0 0 0 23.15 6.65 Z';

export const ORBIT_FULL =
  'M 28.22 10.04 L 28.38 10.42 L 28.47 10.82 L 28.52 11.24 L 28.51 11.68 L 28.45 12.15 L 28.33 12.62 L 28.17 13.12 L 27.94 13.62 L 27.67 14.14 L 27.35 14.66 L 26.98 15.19 L 26.57 15.72 L 26.10 16.26 L 25.60 16.79 L 25.05 17.32 L 24.47 17.85 L 23.84 18.36 L 23.19 18.87 L 22.50 19.36 L 21.79 19.84 L 21.05 20.30 L 20.29 20.75 L 19.51 21.17 L 18.72 21.57 L 17.91 21.95 L 17.10 22.30 L 16.28 22.63 L 15.46 22.93 L 14.64 23.19 L 13.83 23.43 L 13.03 23.63 L 12.24 23.81 L 11.47 23.95 L 10.72 24.05 L 9.98 24.12 L 9.28 24.16 L 8.60 24.16 L 7.96 24.12 L 7.35 24.05 L 6.77 23.95 L 6.24 23.81 L 5.75 23.64 L 5.30 23.44 L 4.90 23.20 L 4.54 22.93 L 4.24 22.64 L 3.98 22.31 L 3.78 21.96 L 3.62 21.58 L 3.53 21.18 L 3.48 20.76 L 3.49 20.32 L 3.55 19.85 L 3.67 19.38 L 3.83 18.88 L 4.06 18.38 L 4.33 17.86 L 4.65 17.34 L 5.02 16.81 L 5.43 16.28 L 5.90 15.74 L 6.40 15.21 L 6.95 14.68 L 7.53 14.15 L 8.16 13.64 L 8.81 13.13 L 9.50 12.64 L 10.21 12.16 L 10.95 11.70 L 11.71 11.25 L 12.49 10.83 L 13.28 10.43 L 14.09 10.05 L 14.90 9.70 L 15.72 9.37 L 16.54 9.07 L 17.36 8.81 L 18.17 8.57 L 18.97 8.37 L 19.76 8.19 L 20.53 8.05 L 21.28 7.95 L 22.02 7.88 L 22.72 7.84 L 23.40 7.84 L 24.04 7.88 L 24.65 7.95 L 25.23 8.05 L 25.76 8.19 L 26.25 8.36 L 26.70 8.56 L 27.10 8.80 L 27.46 9.07 L 27.76 9.36 L 28.02 9.69 L 28.22 10.04 Z';

export const ORBIT_FRONT =
  'M 28.48 10.87 L 28.52 11.26 L 28.51 11.66 L 28.46 12.08 L 28.36 12.52 L 28.22 12.96 L 28.04 13.42 L 27.81 13.89 L 27.54 14.36 L 27.23 14.84 L 26.88 15.32 L 26.50 15.81 L 26.07 16.29 L 25.61 16.78 L 25.11 17.26 L 24.59 17.74 L 24.03 18.21 L 23.44 18.68 L 22.83 19.13 L 22.19 19.58 L 21.53 20.01 L 20.85 20.42 L 20.15 20.82 L 19.44 21.21 L 18.72 21.57 L 17.98 21.92 L 17.24 22.24 L 16.50 22.54 L 15.75 22.82 L 15.01 23.08 L 14.26 23.31 L 13.53 23.51 L 12.80 23.69 L 12.09 23.84 L 11.38 23.96 L 10.70 24.05 L 10.03 24.12 L 9.39 24.15 L 8.76 24.16 L 8.17 24.14 L 7.60 24.09 L 7.06 24.01 L 6.55 23.90 L 6.08 23.76 L 5.64 23.60 L 5.24 23.41 L 4.88 23.19 L 4.56 22.95 L 4.27 22.68';

export const ORBIT_FRONT_HALO =
  'M 26.57 15.72 L 26.18 16.17 L 25.77 16.61 L 25.33 17.06 L 24.86 17.50 L 24.36 17.93 L 23.84 18.36 L 23.30 18.78 L 22.73 19.20 L 22.15 19.60 L 21.55 20.00 L 20.93 20.38 L 20.29 20.75 L 19.64 21.10 L 18.98 21.44 L 18.32 21.76 L 17.64 22.07 L 16.96 22.36 L 16.28 22.63 L 15.60 22.88 L 14.92 23.11 L 14.24 23.32 L 13.56 23.50 L 12.90 23.67 L 12.24 23.81 L 11.60 23.92 L 10.96 24.02 L 10.35 24.09 L 9.75 24.14 L 9.16 24.16 L 8.60 24.16 L 8.06 24.13 L 7.55 24.08';

// Segunda órbita exclusiva para variant="router"
export const ORBIT_B_FULL =
  'M 28.10 22.43 L 27.87 22.79 L 27.59 23.13 L 27.27 23.43 L 26.89 23.70 L 26.47 23.94 L 26.01 24.14 L 25.50 24.31 L 24.95 24.44 L 24.36 24.54 L 23.74 24.60 L 23.08 24.62 L 22.40 24.61 L 21.68 24.56 L 20.94 24.47 L 20.18 24.35 L 19.41 24.19 L 18.61 23.99 L 17.81 23.76 L 17.00 23.50 L 16.18 23.21 L 15.37 22.88 L 14.55 22.53 L 13.75 22.15 L 12.95 21.74 L 12.16 21.31 L 11.40 20.85 L 10.65 20.37 L 9.92 19.88 L 9.22 19.37 L 8.55 18.84 L 7.91 18.30 L 7.31 17.75 L 6.74 17.20 L 6.22 16.64 L 5.73 16.07 L 5.29 15.51 L 4.89 14.95 L 4.55 14.39 L 4.25 13.84 L 4.00 13.30 L 3.80 12.77 L 3.66 12.25 L 3.56 11.75 L 3.53 11.27 L 3.54 10.81 L 3.61 10.37 L 3.73 9.96 L 3.90 9.57 L 4.13 9.21 L 4.41 8.87 L 4.73 8.57 L 5.11 8.30 L 5.53 8.06 L 5.99 7.86 L 6.50 7.69 L 7.05 7.56 L 7.64 7.46 L 8.26 7.40 L 8.92 7.38 L 9.60 7.39 L 10.32 7.44 L 11.06 7.53 L 11.82 7.65 L 12.59 7.81 L 13.39 8.01 L 14.19 8.24 L 15.00 8.50 L 15.82 8.79 L 16.63 9.12 L 17.45 9.47 L 18.25 9.85 L 19.05 10.26 L 19.84 10.69 L 20.60 11.15 L 21.35 11.63 L 22.08 12.12 L 22.78 12.63 L 23.45 13.16 L 24.09 13.70 L 24.69 14.25 L 25.26 14.80 L 25.78 15.36 L 26.27 15.93 L 26.71 16.49 L 27.11 17.05 L 27.45 17.61 L 27.75 18.16 L 28.00 18.70 L 28.20 19.23 L 28.34 19.75 L 28.44 20.25 L 28.47 20.73 L 28.46 21.19 L 28.39 21.63 L 28.27 22.04 L 28.10 22.43 Z';

export const ORBIT_B_FRONT =
  'M 27.55 23.17 L 27.25 23.44 L 26.91 23.69 L 26.53 23.91 L 26.12 24.10 L 25.66 24.26 L 25.17 24.39 L 24.65 24.49 L 24.10 24.57 L 23.52 24.61 L 22.92 24.62 L 22.29 24.60 L 21.63 24.55 L 20.96 24.47 L 20.27 24.36 L 19.56 24.22 L 18.84 24.05 L 18.11 23.85 L 17.38 23.63 L 16.64 23.38 L 15.89 23.10 L 15.15 22.79 L 14.41 22.46 L 13.67 22.11 L 12.95 21.74 L 12.23 21.35 L 11.53 20.93 L 10.84 20.50 L 10.18 20.06 L 9.53 19.60 L 8.91 19.12 L 8.31 18.64 L 7.73 18.15 L 7.19 17.64 L 6.68 17.14 L 6.20 16.63 L 5.76 16.11 L 5.35 15.60 L 4.99 15.09 L 4.66 14.58 L 4.37 14.07 L 4.12 13.57 L 3.91 13.09 L 3.75 12.61 L 3.63 12.14 L 3.56 11.69 L 3.53 11.25 L 3.54 10.83 L 3.60 10.43';

export const ORBIT_B_HALO =
  'M 22.95 24.62 L 22.40 24.61 L 21.83 24.57 L 21.24 24.51 L 20.64 24.42 L 20.03 24.32 L 19.41 24.19 L 18.77 24.03 L 18.13 23.86 L 17.49 23.66 L 16.84 23.45 L 16.18 23.21 L 15.53 22.95 L 14.88 22.67 L 14.23 22.38 L 13.59 22.07 L 12.95 21.74 L 12.32 21.39 L 11.70 21.04 L 11.09 20.66 L 10.50 20.28 L 9.92 19.88 L 9.36 19.47 L 8.82 19.05 L 8.29 18.63 L 7.79 18.19 L 7.31 17.75 L 6.85 17.31 L 6.42 16.86 L 6.02 16.41 L 5.64 15.96 L 5.29 15.51 L 4.97 15.06';

// Arco de dial 270° exclusivo para variant="bench"
export const BENCH_DIAL_ARC = 'M 6.24 26.26 A 13.8 13.8 0 1 1 25.76 26.26';
export const BENCH_ACTIVE_ARC = 'M 6.24 26.26 A 13.8 13.8 0 1 1 26.57 7.63';
export const BENCH_TICKS = [
  { x1: '8.86', y1: '23.64', x2: '7.59', y2: '24.91', active: true, w: '1.25', op: '0.92' },
  { x1: '5.20', y1: '16.50', x2: '4.10', y2: '16.50', active: true, w: '1.25', op: '0.92' },
  { x1: '8.36', y1: '8.86', x2: '7.59', y2: '8.09', active: true, w: '1.25', op: '0.92' },
  { x1: '16.00', y1: '6.40', x2: '16.00', y2: '4.60', active: true, w: '1.25', op: '0.92' },
  { x1: '23.64', y1: '8.86', x2: '24.41', y2: '8.09', active: true, w: '1.45', op: '0.92' },
  { x1: '26.80', y1: '16.50', x2: '27.90', y2: '16.50', active: false, w: '1.25', op: '0.55' },
  { x1: '23.14', y1: '23.64', x2: '24.41', y2: '24.91', active: false, w: '1.25', op: '0.55' },
];
```

- **Coordenadas de nodos clave:**
  - `web`: nodo principal `cx="27" cy="8.73" r="2.25"` (`--color-brand-primary`).
  - `desktop-open`: nodo superior `cx="27" cy="8.73" r="2.25"` (`--color-brand-primary`) + nodo inferior `cx="5" cy="23.27" r="1.85"` (`--color-brand-secondary`).
  - `bench`: nodo pico `cx="28.61" cy="10.89" r="2.15"` (`--color-brand-primary`).
  - `router`: 3 nodos en `(26.79, 8.61)` (`r="2.2"`, `--color-brand-primary`), `(5.44, 8.11)` (`r="2.1"`, `--color-brand-secondary`), `(21.04, 24.48)` (`r="2.1"`, `--color-brand-orbit-front`).

### 6.3 Iconografía de Interfaz

- Librería estándar: **`lucide-react`** (o SVG inline equivalente cuando el componente no hidrata JS).
- Estilo: `fill="none"`, `stroke="currentColor"`, `stroke-width="2"` (`2.2` en micro-iconos de `14px`), `stroke-linecap="round"`, `stroke-linejoin="round"`.
- Tamaños: `size-3.5` (`14px`) en badges, `size-4` (`16px`) en botones/inputs/alertas, `size-5` (`20px`) en iconos de pilares y trigger de menú.
- Siempre `aria-hidden="true"` y `focusable="false"` cuando acompañan texto visible.

---

## 7. Mascota del Ecosistema: Orbi

**Orbi** es el pequeño robot orbital del ecosistema SpeedIA (`viewBox="0 0 48 48"`). Se usa con moderación para dar calidez y contexto de estado, **siempre como elemento decorativo** (`aria-hidden="true"`, `alt=""`).

### 7.1 Anatomía y Paleta de Orbi

- Cuerpo cápsula redondeado (`rect x="11" y="11.8" width="26" height="24.6" rx="10.8"`): `#0f5f73` (claro) / `#5cc8d7` (oscuro).
- Brazos y pies cápsula: `#1992ab` (claro) / `#2da5b8` (oscuro).
- Visor facial (`rx="5.7"`): `#072630` (claro) / `#062026` (oscuro) con brillo diagonal blanco (`opacity="0.11"`).
- Ojos luminosos: `#7ae8f7` (claro) / `#a2f2fd` (oscuro) con destello blanco (`opacity="0.88"`).
- Anillo orbital y partícula: órbita trasera `#72cbd9`/`#25798c`, frontal `#22b8cf`/`#86e5f2`, partícula `#0f5f73`/`#5cc8d7`, recortando el cuerpo con máscara SVG transparente.

### 7.2 Variantes Oficiales y Uso

| Variante   | Rasgo Visual y Animación SMIL                                                   | Cuándo usarla                                     |
| ---------- | ------------------------------------------------------------------------------- | ------------------------------------------------- |
| `idle`     | Antena circular pulsante, parpadeo suave cada 4.2s, flotación vertical 3.2s     | Portada, bienvenida, tarjetas de SpeedIA Web      |
| `desktop`  | Antena sustituida por mini-pantalla terminal `>_` con cursor parpadeante (1.1s) | SpeedIA Desktop, instalación, runtime `127.0.0.1` |
| `bench`    | Ojos horizontales de medición + barra escáner oscilante + órbita rápida (1.6s)  | SpeedIA Bench, calibración, pruebas `llama-bench` |
| `router`   | Doble órbita cruzada con 3 partículas en tránsito                               | SpeedIA Router, red local, nodos distribuidos     |
| `thinking` | Balanceo suave `±4°`, ojos explorando alrededor + punto indicador pulsante      | Estados vacíos, búsqueda sin resultados, análisis |
| `error`    | Sacudida horizontal breve, ojos en `×`, órbita lenta (6.0s)                     | Error 404, fallos críticos, estado bloqueado      |

### 7.3 Tamaños Recomendados y Selector CSS-Only

- Tarjetas de ecosistema: `46px` · Panel lateral rápido: `56px` · Estados vacíos: `84px` · Hero Desktop / Error 404: `108px–116px`.
- Cada variante dispone de **4 archivos SVG** (`orbi-<variant>-{light,dark,static-light,static-dark}.svg`) montados dentro de `<span class="orbi-slot" aria-hidden="true">`. CSS selecciona automáticamente tema y versión estática si `prefers-reduced-motion: reduce`, con **0 KB de JavaScript**.

---

## 8. Movimiento, Micro-interacciones y Fondo Ambiental

### 8.1 Principios de Movimiento

- **Velocidad:** rápido y contenido — `150ms ease` para cambios de color/borde/sombra/opacidad y apertura de modales; `100ms ease` para compresión táctil de botones (`scale(0.985)`).
- **Hover interactivo:** solo en dispositivos con puntero fino (`@media (hover: hover)`):
  - Tarjetas clicables (`.card-interactive`): `border-color: var(--color-accent)`, `box-shadow: var(--shadow-card-hover)`, `transform: translateY(-2px)`.
  - Flechas de CTA (`.group:hover .hover-arrow`): `transform: translateX(3px)`.
- **Reducción de movimiento:** bajo `@media (prefers-reduced-motion: reduce)`, anular todas las transiciones, traslaciones, escalas, animaciones de spinner y ocultar el canvas de partículas.

### 8.2 Campo Ambiental de Partículas Radiales (`cursor-particles`)

Efecto de fondo sutil sobre un `<canvas class="cursor-particles-canvas" aria-hidden="true">` fijo en `z-0` con `pointer-events: none` (opcional en portales web; desactivar si distrae en ventanas de escritorio de alta densidad):

- **Distribución:** cuadrícula con jitter determinista (`36px` en desktop, `40px` en `< 640px`), `dpr` limitado a `2`.
- **Estado pasivo:** puntos tenues con deriva suave (`rgb(100, 116, 139)` al `0.16` en claro; `rgb(161, 161, 170)` al `0.18` en oscuro).
- **Halo magnético reactivo:** sigue al cursor con suavizado exponencial; tras `1s` de quietud describe una órbita local suave; en táctil (`pointer: coarse`) o fuera del viewport deambula de forma autónoma.
- **Reacción en onda de anillo:** las partículas cercanas al radio del anillo se transforman en micro-trazos radiales (`lineCap: 'round'`) con ligera torsión impulsada por el scroll, recorriendo estas rampas de 5 tonos:
  - **Light ramp:** `[100,116,139]` -> `#0f5f73` -> `#11869e` -> `#19a8c2` -> `#22b8cf`
  - **Dark ramp:** `[161,161,170]` -> `#1b6f84` -> `#2da5b8` -> `#5cc8d7` -> `#99f0fb`
- **Ahorro de recursos y privacidad:** se detiene al cambiar de pestaña (`document.hidden`), se limpia y desactiva completamente bajo `prefers-reduced-motion: reduce`, observa `[data-theme]` vía `MutationObserver`, sin red ni cookies.

---

## 9. Accesibilidad, Seguridad (CSP), Privacidad e i18n

### 9.1 Invariantes de Accesibilidad (WCAG 2.1 AA)

1. **Skip-link** al inicio del `<body>`: oculto (`sr-only`), visible al enfocarse (`focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-50 focus:bg-accent focus:text-accent-contrast`) apuntando a `#main-content`.
2. **Landmarks limpios:** `<header>`, `<nav aria-label="...">`, `<main id="main-content" tabindex="-1">`, `<footer>`.
3. **Foco por teclado:** visible (`>= 2px solid var(--color-focus)`) en todos los elementos interactivos; gestión de foco al abrir/cerrar modales y menús (`Escape` cierra y devuelve foco al trigger).
4. **Regiones vivas:** `aria-live="polite"` para cambios de tema, feedback de copiado y conteo de resultados; `aria-live="assertive"` para errores bloqueantes de formulario.
5. **Degradación elegante sin JS (en web):** el tema oscuro por sistema, la navegación, el menú `<details>`, los acordeones y las guías funcionan sin JavaScript; los bloques dependientes de JS ofrecen un aviso `<noscript>` sobrio (`border-border bg-surface-subtle text-ink-secondary rounded-lg border px-4 py-3 text-sm`).

### 9.2 Invariantes de Seguridad y Privacidad

- **CSP estricta para apps web:**
  `default-src 'self'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data:; connect-src 'none'; object-src 'none'; base-uri 'self'; form-action 'none'; frame-ancestors 'none'`
  _(En apps que consuman un runtime local, restringir `connect-src` estrictamente a `'self' http://127.0.0.1:*` / `localhost` según corresponda.)_
- **Cero estilos/scripts inline:** no usar `style={{ ... }}` en React ni `<script>` inline en HTML; expresar estados visuales mediante atributos `data-*` y clases CSS.
- **Enlaces externos seguros:** todo `<a href="https://...">` lleva `rel="noopener noreferrer"`.
- **Cero telemetría y cero cookies:** no escribir `document.cookie`, no cargar trackers ni librerías de terceros por red.

### 9.3 Internacionalización y Tono de Voz

- **Idiomas oficiales:** bilingüe **`es`** (por defecto) y **`en`** con paridad completa de copy, etiquetas ARIA y rutas equivalentes (`/es/...` y `/en/...` en web).
- **Voz de SpeedIA:**
  - **Clara y calmada:** explicar el «por qué» sin asumir conocimientos previos (ej. explicar SmartScreen/Gatekeeper o qué es un archivo SHA-256 sin alarmismo).
  - **Honesta:** distinguir siempre entre datos verificados, estimaciones aproximadas y piezas en desarrollo/concepto.
  - **Concisa:** evitar párrafos densos; preferir tarjetas estructuradas, pasos numerados (`01`, `02`, `03`) y bloques escaneables.

---

## 10. Checklist Rápido de Verificación para el Agente

Antes de dar por terminada la aplicación del diseño en una nueva app de SpeedIA, verifica cada punto:

- [ ] **Tokens centralizados:** todos los colores y sombras provienen de `:root` / `@theme inline` con la paleta **Petróleo & Cian** (`#0f5f73` / `#5cc8d7`) sobre superficies Zinc (`#fafafa` / `#09090b`).
- [ ] **Modo Claro y Oscuro:** ambos modos lucen equilibrados, con biseles `1px`, sin textos apagados ni contrastes rotos, y el cambio manual persiste en `speedia-theme` sin FOUC (y sin romper si `localStorage` está bloqueado).
- [ ] **Jerarquía `Frame` / `FramePanel`:** las secciones y tarjetas principales usan la bandeja anidada con radios concéntricos (`rounded-2xl` externo + `p-1` + `rounded-xl` interno).
- [ ] **Identidad del producto:** usa la variante correcta de `Orbital-S` (`web`, `desktop-open`, `bench`, `router`), el sufijo adecuado en el wordmark y la variante de `Orbi` coherente con el estado.
- [ ] **Estados semáforo accesibles:** todo estado éxito/aviso/error combina color + icono geométrico + texto.
- [ ] **Tipografía técnica:** comandos, hashes, versiones, RAM/VRAM y tags usan `font-mono` y `select-all` cuando son copiables.
- [ ] **Cero dependencias externas y CSP limpia:** cero Google Fonts, cero CDNs, cero atributos `style="..."` inline y `rel="noopener noreferrer"` en enlaces externos.
- [ ] **Responsive y Accesibilidad:** sin scroll horizontal a `375px`, navegación completa por teclado con foco `>= 2px`, `prefers-reduced-motion` respetado y auditoría WCAG 2.1 AA sin violaciones.
