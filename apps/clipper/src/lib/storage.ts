import type { ClipperSettings, DeliveryMode } from './delivery';
import { getWebExtApi } from './browser';

export const SETTINGS_STORAGE_KEY = 'opending_clipper_settings_v1';

export const DEFAULT_SETTINGS: ClipperSettings = {
  serverUrl: 'http://localhost:8080',
  pat: '',
  stripTracking: true,
  deliveryMode: 'pat',
};

let memoryFallback: ClipperSettings = { ...DEFAULT_SETTINGS };

function sanitizeDeliveryMode(value: unknown): DeliveryMode {
  return value === 'desktop' ? 'desktop' : 'pat';
}

export function normalizeSettings(raw: unknown): ClipperSettings {
  if (!raw || typeof raw !== 'object') {
    return { ...DEFAULT_SETTINGS };
  }
  const record = raw as Record<string, unknown>;
  return {
    serverUrl:
      typeof record.serverUrl === 'string' ? record.serverUrl.trim() : DEFAULT_SETTINGS.serverUrl,
    pat: typeof record.pat === 'string' ? record.pat.trim() : DEFAULT_SETTINGS.pat,
    stripTracking:
      typeof record.stripTracking === 'boolean'
        ? record.stripTracking
        : DEFAULT_SETTINGS.stripTracking,
    deliveryMode: sanitizeDeliveryMode(record.deliveryMode),
  };
}

export async function loadSettings(): Promise<ClipperSettings> {
  const api = getWebExtApi();
  if (!api?.storage?.local) {
    return { ...memoryFallback };
  }

  try {
    const result = await new Promise<Record<string, unknown>>((resolve, reject) => {
      const maybePromise = api.storage!.local.get(SETTINGS_STORAGE_KEY, (items) => {
        if (api.runtime?.lastError) {
          reject(new Error(api.runtime.lastError.message ?? 'storage.local.get failed'));
          return;
        }
        resolve(items ?? {});
      });
      if (maybePromise && typeof (maybePromise as Promise<Record<string, unknown>>).then === 'function') {
        (maybePromise as Promise<Record<string, unknown>>).then(resolve, reject);
      }
    });
    return normalizeSettings(result[SETTINGS_STORAGE_KEY]);
  } catch {
    return { ...DEFAULT_SETTINGS };
  }
}

export async function saveSettings(next: ClipperSettings): Promise<ClipperSettings> {
  const normalized = normalizeSettings(next);
  const api = getWebExtApi();
  if (!api?.storage?.local) {
    memoryFallback = { ...normalized };
    return normalized;
  }

  await new Promise<void>((resolve, reject) => {
    const payload = { [SETTINGS_STORAGE_KEY]: normalized };
    const maybePromise = api.storage!.local.set(payload, () => {
      if (api.runtime?.lastError) {
        reject(new Error(api.runtime.lastError.message ?? 'storage.local.set failed'));
        return;
      }
      resolve();
    });
    if (maybePromise && typeof (maybePromise as Promise<void>).then === 'function') {
      (maybePromise as Promise<void>).then(resolve, reject);
    }
  });

  return normalized;
}

export function resetMemorySettingsForTests(): void {
  memoryFallback = { ...DEFAULT_SETTINGS };
}
