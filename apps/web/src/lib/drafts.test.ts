import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  clearAllFieldDrafts,
  clearFieldDraft,
  clearFieldDraftByKey,
  createScopedSaveQueue,
  DRAFT_STORAGE_PREFIX,
  getDraftScope,
  loadFieldDraft,
  loadFieldDraftWithMeta,
  makeChecklistDraftKey,
  makeDraftKey,
  resolveFieldDraftKey,
  saveFieldDraft,
  setDraftScope,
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
    setDraftScope('local');
    mockStorage = createMemoryStorage();
    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      writable: true,
      value: mockStorage,
    });
  });

  afterEach(() => {
    setDraftScope('local');
    if (originalLocalStorageDesc) {
      Object.defineProperty(window, 'localStorage', originalLocalStorageDesc);
    }
    vi.restoreAllMocks();
  });

  it('builds prefixed entity/field keys and persists draft records with metadata', () => {
    const key = makeDraftKey('task', 't-1', 'notes');
    expect(key).toBe(`${DRAFT_STORAGE_PREFIX}local:task:t-1:notes`);

    const token = saveFieldDraft(key, 'Unsaved note text', 'Original note');
    expect(typeof token).toBe('string');

    const raw = mockStorage.getItem(key);
    expect(raw).not.toBeNull();
    const parsed = JSON.parse(raw!) as {
      value: string;
      baseValue: string;
      updatedAt: number;
      token: string;
    };
    expect(parsed.value).toBe('Unsaved note text');
    expect(parsed.baseValue).toBe('Original note');
    expect(parsed.token).toBe(token);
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

  it('clears draft automatically when value returns to baseValue with owned token and via clearFieldDraft', () => {
    const key = makeDraftKey('project', 'p-2', 'title');
    const ownToken = saveFieldDraft(key, 'Edited title', 'Original title');
    expect(mockStorage.getItem(key)).not.toBeNull();

    // Returning to base WITHOUT owning a matching token must NOT delete another tab's draft
    saveFieldDraft(key, 'Original title', 'Original title', null);
    expect(mockStorage.getItem(key)).not.toBeNull();
    saveFieldDraft(key, 'Original title', 'Original title', 'wrong-token');
    expect(mockStorage.getItem(key)).not.toBeNull();

    // Returning to base WITH matching owned token clears the draft
    saveFieldDraft(key, 'Original title', 'Original title', ownToken);
    expect(mockStorage.getItem(key)).toBeNull();

    saveFieldDraft('task:t-3:title', 'Temp', 'Base');
    expect(mockStorage.getItem(`${DRAFT_STORAGE_PREFIX}local:task:t-3:title`)).not.toBeNull();
    clearFieldDraft('task:t-3:title');
    expect(mockStorage.getItem(`${DRAFT_STORAGE_PREFIX}local:task:t-3:title`)).toBeNull();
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

  it('namespaces drafts by account scope and wipes all draft keys on clearAllFieldDrafts', () => {
    mockStorage.setItem('unrelated-pref', 'keep-me');

    setDraftScope('user-alice');
    expect(getDraftScope()).toBe('user-alice');
    saveFieldDraft(makeDraftKey('task', 'shared-1', 'notes'), 'Alice private draft', 'Base');

    setDraftScope('user-bob');
    expect(loadFieldDraft(makeDraftKey('task', 'shared-1', 'notes'), 'Base')).toBeNull();
    saveFieldDraft(makeDraftKey('task', 'shared-1', 'notes'), 'Bob draft', 'Base');

    setDraftScope('user-alice');
    expect(loadFieldDraft(makeDraftKey('task', 'shared-1', 'notes'), 'Base')).toBe(
      'Alice private draft',
    );

    clearAllFieldDrafts();
    expect(loadFieldDraft(makeDraftKey('task', 'shared-1', 'notes'), 'Base')).toBeNull();
    setDraftScope('user-bob');
    expect(loadFieldDraft(makeDraftKey('task', 'shared-1', 'notes'), 'Base')).toBeNull();
    expect(mockStorage.getItem('unrelated-pref')).toBe('keep-me');
  });

  it('enforces strict revision token ownership and captured scope key on clear', () => {
    setDraftScope('user-a');
    const storageKeyA = resolveFieldDraftKey(makeDraftKey('task', 't-tab', 'title'));
    const staleToken = saveFieldDraft(storageKeyA, 'Same value', 'Base');
    const newerToken = saveFieldDraft(storageKeyA, 'Same value', 'Base');
    expect(staleToken).not.toBe(newerToken);

    // Even when stored value is identical, stale token MUST NOT delete the newer draft
    clearFieldDraftByKey(storageKeyA, staleToken);
    expect(loadFieldDraftWithMeta(storageKeyA, 'Base')).toEqual({
      value: 'Same value',
      token: newerToken,
      storageKey: storageKeyA,
    });

    // Switching scope while holding captured storageKeyA clears ONLY user-a's draft, not user-b's
    setDraftScope('user-b');
    const storageKeyB = resolveFieldDraftKey(makeDraftKey('task', 't-tab', 'title'));
    const tokenB = saveFieldDraft(storageKeyB, 'User B draft', 'Base');

    clearFieldDraftByKey(storageKeyA, newerToken);
    expect(mockStorage.getItem(storageKeyA)).toBeNull();
    expect(loadFieldDraftWithMeta(storageKeyB, 'Base')).toEqual({
      value: 'User B draft',
      token: tokenB,
      storageKey: storageKeyB,
    });
  });

  it('createScopedSaveQueue serializes A -> B -> A, aborts on scope change, and never leaks unhandled rejections', async () => {
    setDraftScope('acct-1');
    const queue = createScopedSaveQueue();
    const events: string[] = [];

    let releaseFirst!: () => void;
    const firstGate = new Promise<void>((r) => {
      releaseFirst = r;
    });
    const p1 = queue.enqueue('t-1', async () => {
      await firstGate;
      events.push('fail-1');
      throw new Error('boom');
    });

    const p2 = queue.enqueue('t-1', async () => {
      events.push('ok-2');
      return 'saved';
    });

    releaseFirst();
    await expect(p1).rejects.toThrow('boom');
    await expect(p2).resolves.toBe('saved');
    expect(events).toEqual(['fail-1', 'ok-2']);

    // Scope change while queued aborts queued save without running under new account
    let releaseBlock!: () => void;
    const blockGate = new Promise<void>((r) => {
      releaseBlock = r;
    });
    const pBlock = queue.enqueue('t-2', async () => {
      await blockGate;
      return 'first';
    });
    const pCrossScope = queue.enqueue('t-2', async () => {
      events.push('must-not-run');
      return 'bad';
    });

    // Wait a microtask so pBlock has started under acct-1 before switching to acct-2
    await Promise.resolve();
    setDraftScope('acct-2');
    releaseBlock();
    await expect(pBlock).resolves.toBe('first');
    await expect(pCrossScope).rejects.toThrow(/scope changed/i);
    expect(events).not.toContain('must-not-run');

    // Explicit originScope rejects even when account switched BEFORE enqueue was called
    const pStaleOrigin = queue.enqueue(
      't-3',
      async () => {
        events.push('stale-origin-must-not-run');
        return 'bad';
      },
      'acct-1',
    );
    await expect(pStaleOrigin).rejects.toThrow(/scope changed/i);
    expect(events).not.toContain('stale-origin-must-not-run');
  });

  it('supports account-scoped checklist step draft keys and revision-token cleanup', () => {
    setDraftScope('user-alice');
    const stepKey = makeChecklistDraftKey('task-1', 'step-1');
    expect(stepKey).toBe(`${DRAFT_STORAGE_PREFIX}user-alice:checklist:task-1:step-1`);
    const newStepKey = makeChecklistDraftKey('task-1', '__new__', 'user-bob');
    expect(newStepKey).toBe(`${DRAFT_STORAGE_PREFIX}user-bob:checklist:task-1:__new__`);

    const tok = saveFieldDraft(stepKey, 'Edited step', 'Original step');
    expect(loadFieldDraft(stepKey, 'Original step')).toBe('Edited step');
    clearFieldDraftByKey(stepKey, tok);
    expect(loadFieldDraft(stepKey, 'Original step')).toBeNull();
  });
});
