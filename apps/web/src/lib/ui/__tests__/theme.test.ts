import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import html from '../../../../index.html?raw';
import type { ResolvedTheme } from '../theme.svelte';

const STORAGE_KEY = 'opending-theme';
const DARK_QUERY = '(prefers-color-scheme: dark)';
const root = document.documentElement;
const head = new DOMParser().parseFromString(html, 'text/html').head.innerHTML;
const originalMatchMedia = window.matchMedia;
const originalStorage = Object.getOwnPropertyDescriptor(window, 'localStorage');
const originalHead = document.head.innerHTML;

function mockSystemTheme(dark: boolean) {
  const query = Object.assign(new EventTarget(), {
    matches: dark,
    media: DARK_QUERY,
    onchange: null,
    addListener: vi.fn(),
    removeListener: vi.fn(),
  });
  window.matchMedia = vi.fn(() => query);
  return (matches: boolean) => {
    query.matches = matches;
    query.dispatchEvent(Object.assign(new Event('change'), { matches }));
  };
}

function bootTheme() {
  const code = document.querySelector('head script:not([type]):not([src])')?.textContent;
  if (!code) throw new Error('Missing synchronous theme script in index.html');
  // Scripts parsed from markup are inert in jsdom. Run the real boot script, not the app.
  new Function('window', 'document', code)(window, document);
}

function expectTheme(theme: ResolvedTheme) {
  expect(root.dataset.theme).toBe(theme);
  const meta = document.querySelectorAll<HTMLMetaElement>('meta[name="theme-color"]');
  expect(meta).toHaveLength(1);
  expect(meta[0]?.content).toBe(theme === 'graphite' ? '#181a1e' : '#fbfbfc');
}

function expectFirstPaint(theme: ResolvedTheme) {
  expectTheme(theme);
  expect(root.style.colorScheme).toBe(theme === 'graphite' ? 'dark' : 'light');
  expect(getComputedStyle(root).backgroundColor).toBe(
    theme === 'graphite' ? 'rgb(24, 26, 30)' : 'rgb(251, 251, 252)',
  );
}

beforeEach(() => {
  vi.resetModules();
  document.head.innerHTML = head;
  const values = new Map<string, string>();
  Object.defineProperty(window, 'localStorage', {
    configurable: true,
    get: () => ({
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => values.set(key, value),
    }),
  });
});

afterEach(() => {
  vi.restoreAllMocks();
  window.matchMedia = originalMatchMedia;
  if (originalStorage) Object.defineProperty(window, 'localStorage', originalStorage);
  delete root.dataset.theme;
  delete root.dataset.themeBoot;
  root.style.removeProperty('color-scheme');
  document.head.innerHTML = originalHead;
});

describe('theme bootstrap and store', () => {
  it.each([
    ['paper', true, 'paper', 'paper'],
    ['graphite', false, 'graphite', 'graphite'],
    ['system', true, 'graphite', 'system'],
    ['system', false, 'paper', 'system'],
    [null, true, 'graphite', 'system'],
    [null, false, 'paper', 'system'],
    ['invalid', true, 'graphite', 'system'],
  ] as const)('boots stored %s with OS dark=%s', async (saved, dark, resolved, mode) => {
    if (saved !== null) window.localStorage.setItem(STORAGE_KEY, saved);
    mockSystemTheme(dark);
    bootTheme();
    expectFirstPaint(resolved);

    const { theme } = await import('../theme.svelte');
    expect(theme.mode).toBe(mode);
    expect(theme.resolved).toBe(resolved);
    expectTheme(resolved);
  });

  it('uses the OS preference when storage throws and still allows manual changes', async () => {
    vi.spyOn(window, 'localStorage', 'get').mockImplementation(() => {
      throw new Error('Storage disabled');
    });
    mockSystemTheme(true);
    bootTheme();
    expectFirstPaint('graphite');

    const { theme } = await import('../theme.svelte');
    expect(theme.mode).toBe('system');
    expectTheme('graphite');
    expect(theme.toggle()).toBe('paper');
    expectTheme('paper');
  });

  it.each(['missing', 'throwing'])('uses paper when matchMedia is %s', async (availability) => {
    if (availability === 'missing') {
      Reflect.set(window, 'matchMedia', undefined);
    } else {
      window.matchMedia = () => {
        throw new Error('System preference disabled');
      };
    }
    bootTheme();
    expectFirstPaint('paper');

    const { theme } = await import('../theme.svelte');
    expect(theme.mode).toBe('system');
    expectTheme('paper');
  });

  it('honors a fixture data-theme when the HTML bootstrap did not run', async () => {
    root.dataset.theme = 'graphite';
    mockSystemTheme(false);
    const { theme } = await import('../theme.svelte');
    expect(theme.mode).toBe('graphite');
    expectTheme('graphite');
  });

  it('updates browser chrome for system changes, setMode, and toggle', async () => {
    const setSystemTheme = mockSystemTheme(false);
    bootTheme();
    const { theme } = await import('../theme.svelte');
    expect(root.style.colorScheme).toBe('');

    setSystemTheme(true);
    expectTheme('graphite');
    expect(window.localStorage.getItem(STORAGE_KEY)).toBeNull();

    theme.setMode('paper');
    expectTheme('paper');
    expect(window.localStorage.getItem(STORAGE_KEY)).toBe('paper');
    setSystemTheme(false);
    setSystemTheme(true);
    expectTheme('paper');

    expect(theme.toggle()).toBe('graphite');
    expectTheme('graphite');
    expect(window.localStorage.getItem(STORAGE_KEY)).toBe('graphite');

    setSystemTheme(false);
    theme.setMode('system');
    expectTheme('paper');
    expect(window.localStorage.getItem(STORAGE_KEY)).toBe('system');
  });
});
