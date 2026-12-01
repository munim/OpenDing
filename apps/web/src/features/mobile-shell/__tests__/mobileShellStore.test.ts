import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import {
  LOG_MODE_STORAGE_KEY,
  MobileShellStore,
  readStoredLogMode,
} from '../mobileShellStore.svelte';

function createMemoryStorage(): Storage {
  const store = new Map<string, string>();
  return {
    get length() {
      return store.size;
    },
    clear() {
      store.clear();
    },
    getItem(key: string) {
      return store.has(key) ? store.get(key)! : null;
    },
    key(index: number) {
      return Array.from(store.keys())[index] ?? null;
    },
    removeItem(key: string) {
      store.delete(key);
    },
    setItem(key: string, value: string) {
      store.set(key, String(value));
    },
  };
}

describe('MobileShellStore logMode defaults and persistence', () => {
  const originalLocalStorageDesc = Object.getOwnPropertyDescriptor(window, 'localStorage');

  beforeEach(() => {
    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      writable: true,
      value: createMemoryStorage(),
    });
  });

  afterEach(() => {
    if (originalLocalStorageDesc) {
      Object.defineProperty(window, 'localStorage', originalLocalStorageDesc);
    }
  });

  it('defaults logMode to immediate when no localStorage preference is stored', () => {
    expect(readStoredLogMode()).toBe('immediate');
    const store = new MobileShellStore();
    expect(store.viewOptions.logMode).toBe('immediate');
  });

  it('falls back to immediate when localStorage contains an invalid value or throws', () => {
    window.localStorage.setItem(LOG_MODE_STORAGE_KEY, 'unexpected-value');
    expect(readStoredLogMode()).toBe('immediate');
    const store = new MobileShellStore();
    expect(store.viewOptions.logMode).toBe('immediate');

    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      get() {
        throw new Error('storage blocked');
      },
    });
    expect(readStoredLogMode()).toBe('immediate');
  });

  it('preserves explicit manual preference from localStorage without overwriting it', () => {
    window.localStorage.setItem(LOG_MODE_STORAGE_KEY, 'manual');
    expect(readStoredLogMode()).toBe('manual');
    const store = new MobileShellStore();
    expect(store.viewOptions.logMode).toBe('manual');
    expect(window.localStorage.getItem(LOG_MODE_STORAGE_KEY)).toBe('manual');
  });

  it('persists toggleLogMode changes and respects stored preference on reset', () => {
    const store = new MobileShellStore();
    expect(store.viewOptions.logMode).toBe('immediate');

    store.toggleLogMode();
    expect(store.viewOptions.logMode).toBe('manual');
    expect(window.localStorage.getItem(LOG_MODE_STORAGE_KEY)).toBe('manual');

    // A fresh store instance picks up the persisted manual preference
    const reloaded = new MobileShellStore();
    expect(reloaded.viewOptions.logMode).toBe('manual');

    // reset() resets transient shell state while preserving explicit manual preference
    store.drawerOpen = true;
    store.viewOptions.selectMode = true;
    store.reset();
    expect(store.drawerOpen).toBe(false);
    expect(store.viewOptions.selectMode).toBe(false);
    expect(store.viewOptions.logMode).toBe('manual');

    // Clearing storage makes reset() fall back to immediate default
    window.localStorage.removeItem(LOG_MODE_STORAGE_KEY);
    store.reset();
    expect(store.viewOptions.logMode).toBe('immediate');
  });
});
