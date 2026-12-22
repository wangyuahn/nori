import type { BubbleColor, ItemRenderer } from './plugin-api';

export type ThemeChoice = 'system' | 'dark' | 'light';
export type Theme = 'dark' | 'light';

export interface Appearance {
  theme: ThemeChoice;
  /** Chosen colors by renderer id and theme. A missing entry uses the renderer's own color. */
  colors: Record<string, { dark?: string; light?: string }>;
}

const KEY = 'nori.core.appearance';
const THEMES: ThemeChoice[] = ['system', 'dark', 'light'];

export function loadAppearance(): Appearance {
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? 'null') as Appearance | null;
    if (saved && THEMES.includes(saved.theme) && saved.colors && typeof saved.colors === 'object') {
      return { theme: saved.theme, colors: saved.colors };
    }
  } catch { /* Fall back to the defaults when the stored value is unusable. */ }
  return { theme: 'system', colors: {} };
}

export function saveAppearance(appearance: Appearance): void {
  localStorage.setItem(KEY, JSON.stringify(appearance));
}

export function resolveTheme(choice: ThemeChoice): Theme {
  if (choice !== 'system') return choice;
  return window.matchMedia?.('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
}

export function colorOf(appearance: Appearance, renderer: ItemRenderer, theme: Theme): string {
  return appearance.colors[renderer.id]?.[theme] ?? renderer.color?.[theme] ?? '#888888';
}

/** Puts the theme and every renderer's and plugin color variable into the document. */
export function applyAppearance(appearance: Appearance, renderers: ItemRenderer[], bubbleColors: BubbleColor[] = []): void {
  const theme = resolveTheme(appearance.theme);
  const root = document.documentElement;
  root.dataset.theme = theme;
  root.style.colorScheme = theme;
  const active = new Set<string>();
  for (const renderer of renderers) {
    if (renderer.color) {
      root.style.setProperty(`--bubble-${renderer.id}`, colorOf(appearance, renderer, theme));
      active.add(`--bubble-${renderer.id}`);
    }
  }
  for (const color of bubbleColors) {
    const name = `--bubble-${color.id}`;
    root.style.setProperty(name, appearance.colors[color.id]?.[theme] ?? color[theme]);
    active.add(name);
  }
  for (const name of Array.from(root.style)) {
    if (name.startsWith('--bubble-') && !active.has(name)) root.style.removeProperty(name);
  }
}

/** Calls `listener` when the system's own dark/light preference changes. */
export function watchSystemTheme(listener: () => void): () => void {
  const query = window.matchMedia?.('(prefers-color-scheme: light)');
  query?.addEventListener('change', listener);
  return () => query?.removeEventListener('change', listener);
}
