export const DRAFT_STORAGE_PREFIX = 'opending:draft:v1:';

export type DraftEntityKind = 'task' | 'project';
export type DraftFieldKind = 'title' | 'notes';

export interface FieldDraftRecord {
  value: string;
  baseValue: string;
  updatedAt: number;
  token: string;
}

export interface ClearFieldDraftOptions {
  expectedToken?: string | null;
  expectedValue?: string;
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
  field: DraftFieldKind,
  scope?: string | null,
): string {
  const resolvedScope = scope !== undefined ? normalizeScope(scope) : currentDraftScope;
  return `${DRAFT_STORAGE_PREFIX}${resolvedScope}:${entity}:${id}:${field}`;
}

function normalizeDraftKey(key: string): string {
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

export function clearFieldDraft(
  key: string,
  expected?: string | ClearFieldDraftOptions,
): void {
  const storageKey = normalizeDraftKey(key);
  if (expected === undefined) {
    removeRawDraft(storageKey);
    return;
  }

  const options: ClearFieldDraftOptions =
    typeof expected === 'string' ? { expectedToken: expected } : expected;
  const raw = readRawDraft(storageKey);
  if (raw === null) return;

  try {
    const parsed = JSON.parse(raw) as Partial<FieldDraftRecord> | null;
    if (!parsed || typeof parsed.value !== 'string') {
      removeRawDraft(storageKey);
      return;
    }
    const tokenMatches =
      Boolean(options.expectedToken) &&
      typeof parsed.token === 'string' &&
      parsed.token === options.expectedToken;
    const valueMatches =
      options.expectedValue !== undefined && parsed.value === options.expectedValue;
    if (tokenMatches || valueMatches) {
      removeRawDraft(storageKey);
    }
  } catch {
    removeRawDraft(storageKey);
  }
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

export function saveFieldDraft(key: string, value: string, baseValue: string): string | null {
  if (value === baseValue) {
    clearFieldDraft(key);
    return null;
  }
  const storageKey = normalizeDraftKey(key);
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
): { value: string; token: string } | null {
  const storageKey = normalizeDraftKey(key);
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
    };
  } catch {
    removeRawDraft(storageKey);
    return null;
  }
}

export function loadFieldDraft(key: string, persistedValue: string): string | null {
  return loadFieldDraftWithMeta(key, persistedValue)?.value ?? null;
}
