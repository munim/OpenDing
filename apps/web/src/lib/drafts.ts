export const DRAFT_STORAGE_PREFIX = 'opending:draft:v1:';

export type DraftEntityKind = 'task' | 'project' | 'checklist';
export type DraftFieldKind = 'title' | 'notes';

export interface FieldDraftRecord {
  value: string;
  baseValue: string;
  updatedAt: number;
  token: string;
}

export interface LoadedFieldDraft {
  value: string;
  token: string;
  storageKey: string;
}

export interface ListedFieldDraft extends LoadedFieldDraft {
  suffix: string;
  baseValue: string;
  updatedAt: number;
}

export interface ScopedSaveQueue {
  enqueue<T>(entityId: string, runner: () => Promise<T>, originScope?: string): Promise<T>;
}

const memoryFallback = new Map<string, string>();
let currentDraftScope = 'local';
let tokenSequence = 0;

function normalizeScope(scope: string | null | undefined): string {
  const trimmed = scope?.trim();
  return trimmed ? encodeURIComponent(trimmed) : 'local';
}

function nextDraftToken(): string {
  tokenSequence += 1;
  return `${Date.now().toString(36)}-${tokenSequence.toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

export function setDraftScope(scope: string | null | undefined): void {
  currentDraftScope = normalizeScope(scope);
}

export function getDraftScope(): string {
  return currentDraftScope;
}

export function makeDraftKey(
  entity: DraftEntityKind,
  id: string,
  field: DraftFieldKind | string,
  scope?: string | null,
): string {
  const resolvedScope = scope !== undefined ? normalizeScope(scope) : currentDraftScope;
  return `${DRAFT_STORAGE_PREFIX}${resolvedScope}:${entity}:${id}:${field}`;
}

export function makeChecklistDraftKey(
  taskId: string,
  stepId: string,
  scope?: string | null,
): string {
  return makeDraftKey('checklist', taskId, stepId, scope);
}

export function resolveFieldDraftKey(key: string): string {
  return key.startsWith(DRAFT_STORAGE_PREFIX)
    ? key
    : `${DRAFT_STORAGE_PREFIX}${currentDraftScope}:${key}`;
}

function getBrowserStorage(): Storage | null {
  try {
    if (typeof window === 'undefined') return null;
    const storage = window.localStorage;
    if (
      storage &&
      typeof storage.getItem === 'function' &&
      typeof storage.setItem === 'function' &&
      typeof storage.removeItem === 'function'
    ) {
      return storage;
    }
    return null;
  } catch {
    return null;
  }
}

function readRawDraft(storageKey: string): string | null {
  const storage = getBrowserStorage();
  if (!storage) {
    return memoryFallback.get(storageKey) ?? null;
  }
  try {
    return storage.getItem(storageKey);
  } catch {
    return null;
  }
}

function removeRawDraft(storageKey: string): void {
  const storage = getBrowserStorage();
  if (!storage) {
    memoryFallback.delete(storageKey);
    return;
  }
  try {
    storage.removeItem(storageKey);
  } catch {
    // Ignore quota / security / private-mode storage errors.
  }
}

/**
 * Removes a draft at the exact resolved storage key ONLY if its stored revision token
 * strictly matches `expectedToken` (or if the stored record is corrupt).
 */
export function clearFieldDraftByKey(storageKey: string, expectedToken: string | null): void {
  if (!expectedToken) return;
  const raw = readRawDraft(storageKey);
  if (raw === null) return;

  try {
    const parsed = JSON.parse(raw) as Partial<FieldDraftRecord> | null;
    if (!parsed || typeof parsed.value !== 'string') {
      removeRawDraft(storageKey);
      return;
    }
    if (typeof parsed.token === 'string' && parsed.token === expectedToken) {
      removeRawDraft(storageKey);
    }
  } catch {
    removeRawDraft(storageKey);
  }
}

/**
 * Clears a field draft.
 * - When `expectedToken` is omitted (`undefined`), removes unconditionally (for explicit cleanup/tests).
 * - When `expectedToken` is provided, requires strict revision token match (and is a no-op if `null`).
 */
export function clearFieldDraft(key: string, expectedToken?: string | null): void {
  const storageKey = resolveFieldDraftKey(key);
  if (expectedToken === undefined) {
    removeRawDraft(storageKey);
    return;
  }
  clearFieldDraftByKey(storageKey, expectedToken);
}

export function clearAllFieldDrafts(): void {
  for (const key of Array.from(memoryFallback.keys())) {
    if (key.startsWith(DRAFT_STORAGE_PREFIX)) {
      memoryFallback.delete(key);
    }
  }
  const storage = getBrowserStorage();
  if (!storage) return;
  try {
    const keysToRemove: string[] = [];
    const len = typeof storage.length === 'number' ? storage.length : 0;
    for (let i = 0; i < len; i += 1) {
      const k = typeof storage.key === 'function' ? storage.key(i) : null;
      if (k && k.startsWith(DRAFT_STORAGE_PREFIX)) {
        keysToRemove.push(k);
      }
    }
    for (const k of keysToRemove) {
      storage.removeItem(k);
    }
  } catch {
    // Ignore storage enumeration errors.
  }
}

/**
 * Saves a local crash-recovery draft and returns its unique revision token.
 * When `value === baseValue`, only clears an existing draft if `ownToken` is supplied
 * and strictly matches the stored revision token (never clobbering another tab's draft).
 */
export function saveFieldDraft(
  key: string,
  value: string,
  baseValue: string,
  ownToken?: string | null,
): string | null {
  const storageKey = resolveFieldDraftKey(key);
  if (value === baseValue) {
    if (ownToken) {
      clearFieldDraftByKey(storageKey, ownToken);
    }
    return null;
  }
  const token = nextDraftToken();
  const record: FieldDraftRecord = {
    value,
    baseValue,
    updatedAt: Date.now(),
    token,
  };
  const serialized = JSON.stringify(record);
  const storage = getBrowserStorage();
  if (!storage) {
    memoryFallback.set(storageKey, serialized);
    return token;
  }
  try {
    storage.setItem(storageKey, serialized);
  } catch {
    // Ignore quota / security / private-mode storage errors.
  }
  return token;
}

export function loadFieldDraftWithMeta(
  key: string,
  persistedValue: string,
): LoadedFieldDraft | null {
  const storageKey = resolveFieldDraftKey(key);
  const raw = readRawDraft(storageKey);
  if (raw === null) return null;

  try {
    const parsed = JSON.parse(raw) as Partial<FieldDraftRecord> | null;
    if (!parsed || typeof parsed.value !== 'string') {
      removeRawDraft(storageKey);
      return null;
    }
    if (parsed.value === persistedValue) {
      removeRawDraft(storageKey);
      return null;
    }
    return {
      value: parsed.value,
      token: typeof parsed.token === 'string' ? parsed.token : '',
      storageKey,
    };
  } catch {
    removeRawDraft(storageKey);
    return null;
  }
}

export function loadFieldDraft(key: string, persistedValue: string): string | null {
  return loadFieldDraftWithMeta(key, persistedValue)?.value ?? null;
}

export function listFieldDraftsByPrefix(prefix: string): ListedFieldDraft[] {
  const resolvedPrefix = resolveFieldDraftKey(prefix);
  const matchingKeys: string[] = [];
  const storage = getBrowserStorage();
  if (!storage) {
    for (const k of memoryFallback.keys()) {
      if (k.startsWith(resolvedPrefix)) matchingKeys.push(k);
    }
  } else {
    try {
      const len = typeof storage.length === 'number' ? storage.length : 0;
      for (let i = 0; i < len; i += 1) {
        const k = typeof storage.key === 'function' ? storage.key(i) : null;
        if (k && k.startsWith(resolvedPrefix)) matchingKeys.push(k);
      }
    } catch {
      return [];
    }
  }

  const results: ListedFieldDraft[] = [];
  for (const storageKey of matchingKeys) {
    const raw = readRawDraft(storageKey);
    if (raw === null) continue;
    try {
      const parsed = JSON.parse(raw) as Partial<FieldDraftRecord> | null;
      if (!parsed || typeof parsed.value !== 'string') {
        removeRawDraft(storageKey);
        continue;
      }
      results.push({
        suffix: storageKey.slice(resolvedPrefix.length),
        value: parsed.value,
        baseValue: typeof parsed.baseValue === 'string' ? parsed.baseValue : '',
        updatedAt: typeof parsed.updatedAt === 'number' ? parsed.updatedAt : 0,
        token: typeof parsed.token === 'string' ? parsed.token : '',
        storageKey,
      });
    } catch {
      removeRawDraft(storageKey);
    }
  }
  results.sort((a, b) => a.updatedAt - b.updatedAt);
  return results;
}

/**
 * Per-entity serialized save queue bound to the originating draft/account scope.
 * Uses a non-rejecting queue tail so failed writes never cause unhandled rejections
 * while callers still observe the exact rejected promise.
 */
export function createScopedSaveQueue(): ScopedSaveQueue {
  const queues: Record<string, Promise<void>> = {};
  return {
    enqueue<T>(entityId: string, runner: () => Promise<T>, originScope?: string): Promise<T> {
      const expectedScope =
        originScope !== undefined ? normalizeScope(originScope) : getDraftScope();
      const prev = queues[entityId] ?? Promise.resolve();
      const run = prev.then(() => {
        if (getDraftScope() !== expectedScope) {
          throw new Error('Save aborted: active account scope changed');
        }
        return runner();
      });
      const tail = run.then(
        () => undefined,
        () => undefined,
      );
      queues[entityId] = tail;
      void tail.finally(() => {
        if (queues[entityId] === tail) {
          delete queues[entityId];
        }
      });
      return run;
    },
  };
}
