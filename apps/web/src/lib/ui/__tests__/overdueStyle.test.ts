import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import {
  DEFAULT_OVERDUE_STYLE,
  isOverdueStyle,
  OVERDUE_STYLE_STORAGE_KEY,
  overdueStyle,
  OverdueStyleStore,
} from '../overdueStyle.svelte';

function createMemoryStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear() {
      map.clear();
    },
    getItem(key: string) {
      return map.has(key) ? map.get(key)! : null;
    },
    key(index: number) {
      return Array.from(map.keys())[index] ?? null;
    },
    removeItem(key: string) {
      map.delete(key);
    },
    setItem(key: string, value: string) {
      map.set(key, String(value));
    },
  };
}

describe('overdueStyle store', () => {
  const originalLocalStorageDesc = Object.getOwnPropertyDescriptor(window, 'localStorage');

  beforeEach(() => {
    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      writable: true,
      value: createMemoryStorage(),
    });
    delete document.documentElement.dataset.overdueStyle;
  });

  afterEach(() => {
    if (originalLocalStorageDesc) {
      Object.defineProperty(window, 'localStorage', originalLocalStorageDesc);
    }
    overdueStyle.setStyle(DEFAULT_OVERDUE_STYLE);
  });

  it('defaults to checkbox when storage is empty and syncs document dataset', () => {
    const store = new OverdueStyleStore();
    expect(store.style).toBe('checkbox');
    expect(document.documentElement.dataset.overdueStyle).toBe('checkbox');
  });

  it('hydrates stored checkbox and subline values synchronously on boot', () => {
    window.localStorage.setItem(OVERDUE_STYLE_STORAGE_KEY, 'subline');
    const sublineStore = new OverdueStyleStore();
    expect(sublineStore.style).toBe('subline');
    expect(document.documentElement.dataset.overdueStyle).toBe('subline');

    window.localStorage.setItem(OVERDUE_STYLE_STORAGE_KEY, 'checkbox');
    const checkboxStore = new OverdueStyleStore();
    expect(checkboxStore.style).toBe('checkbox');
    expect(document.documentElement.dataset.overdueStyle).toBe('checkbox');
  });

  it('ignores unknown stored values and falls back to checkbox', () => {
    window.localStorage.setItem(OVERDUE_STYLE_STORAGE_KEY, 'legacy-banner');
    const store = new OverdueStyleStore();
    expect(store.style).toBe('checkbox');
    expect(document.documentElement.dataset.overdueStyle).toBe('checkbox');
  });

  it('persists updates via setStyle and flips cleanly via toggle', () => {
    const store = new OverdueStyleStore();

    store.setStyle('subline');
    expect(store.style).toBe('subline');
    expect(window.localStorage.getItem(OVERDUE_STYLE_STORAGE_KEY)).toBe('subline');
    expect(document.documentElement.dataset.overdueStyle).toBe('subline');

    const toggledBack = store.toggle();
    expect(toggledBack).toBe('checkbox');
    expect(store.style).toBe('checkbox');
    expect(window.localStorage.getItem(OVERDUE_STYLE_STORAGE_KEY)).toBe('checkbox');

    const toggledAgain = store.toggle();
    expect(toggledAgain).toBe('subline');
    expect(store.style).toBe('subline');
    expect(window.localStorage.getItem(OVERDUE_STYLE_STORAGE_KEY)).toBe('subline');
  });

  it('handles unavailable or throwing localStorage without crashing', () => {
    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      get() {
        throw new DOMException('Blocked', 'SecurityError');
      },
    });

    const store = new OverdueStyleStore();
    expect(store.style).toBe('checkbox');
    expect(() => store.setStyle('subline')).not.toThrow();
    expect(store.style).toBe('subline');
    expect(document.documentElement.dataset.overdueStyle).toBe('subline');
  });

  it('validates OverdueStyle values with isOverdueStyle', () => {
    expect(isOverdueStyle('checkbox')).toBe(true);
    expect(isOverdueStyle('subline')).toBe(true);
    expect(isOverdueStyle('')).toBe(false);
    expect(isOverdueStyle('pill')).toBe(false);
    expect(isOverdueStyle(null)).toBe(false);
    expect(isOverdueStyle(undefined)).toBe(false);
  });
});
