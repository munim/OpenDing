export const DRAFT_STORAGE_PREFIX = 'opending:draft:v1:';

export type DraftEntityKind = 'task' | 'project';
export type DraftFieldKind = 'title' | 'notes';

export interface FieldDraftRecord {
  value: string;
  baseValue: string;
  updatedAt: number;
}

const memoryFallback = new Map<string, string>();

export function makeDraftKey(
  entity: DraftEntityKind,
  id: string,
  field: DraftFieldKind,
): string {
  return `${DRAFT_STORAGE_PREFIX}${entity}:${id}:${field}`;
}

function normalizeDraftKey(key: string): string {
  return key.startsWith(DRAFT_STORAGE_PREFIX) ? key : `${DRAFT_STORAGE_PREFIX}${key}`;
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

export function clearFieldDraft(key: string): void {
  const storageKey = normalizeDraftKey(key);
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

export function saveFieldDraft(key: string, value: string, baseValue: string): void {
  if (value === baseValue) {
    clearFieldDraft(key);
    return;
  }
  const storageKey = normalizeDraftKey(key);
  const record: FieldDraftRecord = {
    value,
    baseValue,
    updatedAt: Date.now(),
  };
  const serialized = JSON.stringify(record);
  const storage = getBrowserStorage();
  if (!storage) {
    memoryFallback.set(storageKey, serialized);
    return;
  }
  try {
    storage.setItem(storageKey, serialized);
  } catch {
    // Ignore quota / security / private-mode storage errors.
  }
}

export function loadFieldDraft(key: string, persistedValue: string): string | null {
  const storageKey = normalizeDraftKey(key);
  const storage = getBrowserStorage();
  let raw: string | null = null;
  if (!storage) {
    raw = memoryFallback.get(storageKey) ?? null;
  } else {
    try {
      raw = storage.getItem(storageKey);
    } catch {
      return null;
    }
  }
  if (raw === null) return null;

  try {
    const parsed = JSON.parse(raw) as Partial<FieldDraftRecord> | null;
    if (!parsed || typeof parsed.value !== 'string') {
      clearFieldDraft(storageKey);
      return null;
    }
    if (parsed.value === persistedValue) {
      clearFieldDraft(storageKey);
      return null;
    }
    return parsed.value;
  } catch {
    clearFieldDraft(storageKey);
    return null;
  }
}
