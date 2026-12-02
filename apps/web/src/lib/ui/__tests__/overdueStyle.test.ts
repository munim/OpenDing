import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import {
  DEFAULT_OVERDUE_STYLE,
  isOverdueStyle,
  OVERDUE_STYLE_LABELS,
  OVERDUE_STYLE_SHORT_LABELS,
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

  it('hydrates stored checkbox, subline, and section values synchronously on boot', () => {
    window.localStorage.setItem(OVERDUE_STYLE_STORAGE_KEY, 'subline');
    const sublineStore = new OverdueStyleStore();
    expect(sublineStore.style).toBe('subline');
    expect(document.documentElement.dataset.overdueStyle).toBe('subline');

    window.localStorage.setItem(OVERDUE_STYLE_STORAGE_KEY, 'section');
    const sectionStore = new OverdueStyleStore();
    expect(sectionStore.style).toBe('section');
    expect(document.documentElement.dataset.overdueStyle).toBe('section');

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

  it('persists updates via setStyle and cycles 3 ways via toggle', () => {
    const store = new OverdueStyleStore();
    expect(store.style).toBe('checkbox');

    const toSubline = store.toggle();
    expect(toSubline).toBe('subline');
    expect(store.style).toBe('subline');
    expect(window.localStorage.getItem(OVERDUE_STYLE_STORAGE_KEY)).toBe('subline');
    expect(document.documentElement.dataset.overdueStyle).toBe('subline');

    const toSection = store.toggle();
    expect(toSection).toBe('section');
    expect(store.style).toBe('section');
    expect(window.localStorage.getItem(OVERDUE_STYLE_STORAGE_KEY)).toBe('section');
    expect(document.documentElement.dataset.overdueStyle).toBe('section');

    const backToCheckbox = store.toggle();
    expect(backToCheckbox).toBe('checkbox');
    expect(store.style).toBe('checkbox');
    expect(window.localStorage.getItem(OVERDUE_STYLE_STORAGE_KEY)).toBe('checkbox');
    expect(document.documentElement.dataset.overdueStyle).toBe('checkbox');

    store.setStyle('section');
    expect(store.style).toBe('section');
    expect(window.localStorage.getItem(OVERDUE_STYLE_STORAGE_KEY)).toBe('section');
    expect(document.documentElement.dataset.overdueStyle).toBe('section');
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
    expect(() => store.setStyle('section')).not.toThrow();
    expect(store.style).toBe('section');
    expect(document.documentElement.dataset.overdueStyle).toBe('section');
  });

  it('validates OverdueStyle values and exposes consistent labels', () => {
    expect(isOverdueStyle('checkbox')).toBe(true);
    expect(isOverdueStyle('subline')).toBe(true);
    expect(isOverdueStyle('section')).toBe(true);
    expect(isOverdueStyle('')).toBe(false);
    expect(isOverdueStyle('pill')).toBe(false);
    expect(isOverdueStyle(null)).toBe(false);
    expect(isOverdueStyle(undefined)).toBe(false);

    expect(OVERDUE_STYLE_LABELS).toEqual({
      checkbox: 'Checkbox & Age',
      subline: 'Sub-line Context',
      section: 'Carried Over Section',
    });
    expect(OVERDUE_STYLE_SHORT_LABELS).toEqual({
      checkbox: 'Checkbox',
      subline: 'Sub-line',
      section: 'Section',
    });
  });
});
