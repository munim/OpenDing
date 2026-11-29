import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  clearFieldDraft,
  DRAFT_STORAGE_PREFIX,
  loadFieldDraft,
  makeDraftKey,
  saveFieldDraft,
} from './drafts';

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

describe('drafts local crash-recovery helper', () => {
  let mockStorage: Storage;
  const originalLocalStorageDesc = Object.getOwnPropertyDescriptor(window, 'localStorage');

  beforeEach(() => {
    mockStorage = createMemoryStorage();
    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      writable: true,
      value: mockStorage,
    });
  });

  afterEach(() => {
    if (originalLocalStorageDesc) {
      Object.defineProperty(window, 'localStorage', originalLocalStorageDesc);
    }
    vi.restoreAllMocks();
  });

  it('builds prefixed entity/field keys and persists draft records with metadata', () => {
    const key = makeDraftKey('task', 't-1', 'notes');
    expect(key).toBe(`${DRAFT_STORAGE_PREFIX}task:t-1:notes`);

    saveFieldDraft(key, 'Unsaved note text', 'Original note');

    const raw = mockStorage.getItem(key);
    expect(raw).not.toBeNull();
    const parsed = JSON.parse(raw!) as { value: string; baseValue: string; updatedAt: number };
    expect(parsed.value).toBe('Unsaved note text');
    expect(parsed.baseValue).toBe('Original note');
    expect(typeof parsed.updatedAt).toBe('number');
  });

  it('restores stored draft when value differs from persisted value', () => {
    const key = makeDraftKey('task', 't-2', 'title');
    saveFieldDraft(key, 'Draft title', 'Saved title');

    expect(loadFieldDraft(key, 'Saved title')).toBe('Draft title');
    expect(loadFieldDraft(key, 'Remote updated title')).toBe('Draft title');
  });

  it('auto-clears and returns null when stored draft equals persisted value', () => {
    const key = makeDraftKey('project', 'p-1', 'notes');
    saveFieldDraft(key, 'Synced notes', 'Old notes');
    expect(mockStorage.getItem(key)).not.toBeNull();

    expect(loadFieldDraft(key, 'Synced notes')).toBeNull();
    expect(mockStorage.getItem(key)).toBeNull();
  });

  it('clears draft automatically when value returns to baseValue and via clearFieldDraft', () => {
    const key = makeDraftKey('project', 'p-2', 'title');
    saveFieldDraft(key, 'Edited title', 'Original title');
    expect(mockStorage.getItem(key)).not.toBeNull();

    saveFieldDraft(key, 'Original title', 'Original title');
    expect(mockStorage.getItem(key)).toBeNull();

    saveFieldDraft('task:t-3:title', 'Temp', 'Base');
    expect(mockStorage.getItem(`${DRAFT_STORAGE_PREFIX}task:t-3:title`)).not.toBeNull();
    clearFieldDraft('task:t-3:title');
    expect(mockStorage.getItem(`${DRAFT_STORAGE_PREFIX}task:t-3:title`)).toBeNull();
  });

  it('auto-clears corrupt JSON and safely tolerates storage exceptions', () => {
    const key = makeDraftKey('task', 't-corrupt', 'notes');
    mockStorage.setItem(key, '{bad-json');
    expect(loadFieldDraft(key, 'base')).toBeNull();
    expect(mockStorage.getItem(key)).toBeNull();

    const throwingStorage: Storage = {
      length: 0,
      clear: () => {},
      key: () => null,
      getItem: vi.fn(() => {
        throw new Error('SecurityError');
      }),
      setItem: vi.fn(() => {
        throw new Error('QuotaExceededError');
      }),
      removeItem: vi.fn(() => {
        throw new Error('SecurityError');
      }),
    };
    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      writable: true,
      value: throwingStorage,
    });

    expect(() => saveFieldDraft(key, 'val', 'base')).not.toThrow();
    expect(loadFieldDraft(key, 'base')).toBeNull();
    expect(() => clearFieldDraft(key)).not.toThrow();

    expect(throwingStorage.setItem).toHaveBeenCalled();
    expect(throwingStorage.getItem).toHaveBeenCalled();
    expect(throwingStorage.removeItem).toHaveBeenCalled();
  });

  it('falls back safely to in-memory storage when localStorage is unavailable', () => {
    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      writable: true,
      value: {} as Storage,
    });

    const key = makeDraftKey('task', 't-mem', 'notes');
    saveFieldDraft(key, 'Memory draft', 'Base');
    expect(loadFieldDraft(key, 'Base')).toBe('Memory draft');
    clearFieldDraft(key);
    expect(loadFieldDraft(key, 'Base')).toBeNull();
  });
});
