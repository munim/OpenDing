import { classifyStorageError, StorageQuotaError } from '../../lib/storage/indexeddb';
import type { EngineClient } from '../../lib/engine';

function readInitialOffline(): boolean {
  if (typeof navigator === 'undefined') return false;
  return navigator.onLine === false;
}

class PwaStore {
  isOffline = $state<boolean>(readInitialOffline());
  offlineReady = $state<boolean>(false);
  updateAvailable = $state<boolean>(false);
  quotaExceeded = $state<boolean>(false);
  quotaMessage = $state<string | null>(null);

  private pendingApplyUpdate: (() => void) | null = null;

  syncOnlineStatus(): () => void {
    this.isOffline = readInitialOffline();
    if (typeof window === 'undefined') {
      return () => undefined;
    }

    const handleOnline = () => {
      this.isOffline = false;
    };
    const handleOffline = () => {
      this.isOffline = true;
    };

    window.addEventListener('online', handleOnline);
    window.addEventListener('offline', handleOffline);

    return () => {
      window.removeEventListener('online', handleOnline);
      window.removeEventListener('offline', handleOffline);
    };
  }

  markOfflineReady(): void {
    this.offlineReady = true;
  }

  markUpdateAvailable(applyUpdate: () => void): void {
    this.updateAvailable = true;
    this.pendingApplyUpdate = applyUpdate;
  }

  applyUpdate(): void {
    const fn = this.pendingApplyUpdate;
    this.updateAvailable = false;
    this.pendingApplyUpdate = null;
    fn?.();
  }

  reportStorageError(err: unknown): boolean {
    const classified = classifyStorageError(err);
    if (classified instanceof StorageQuotaError) {
      this.quotaExceeded = true;
      this.quotaMessage =
        'Browser storage quota reached. Your last change was safely rolled back — export a JSON backup now and free local browser space.';
      return true;
    }
    return false;
  }

  dismissQuotaWarning(): void {
    this.quotaExceeded = false;
    this.quotaMessage = null;
  }

  resetForTests(): void {
    this.isOffline = readInitialOffline();
    this.offlineReady = false;
    this.updateAvailable = false;
    this.quotaExceeded = false;
    this.quotaMessage = null;
    this.pendingApplyUpdate = null;
  }
}

export const pwaStore = new PwaStore();

/**
 * Wraps an EngineClient so any QuotaExceededError / StorageQuotaError raised by
 * `init`, `dispatch`, or a snapshot write automatically triggers the non-destructive
 * StorageQuotaBanner recovery flow while rethrowing to the caller.
 */
export function wrapEngineWithQuotaMonitor(
  client: EngineClient,
  onQuotaError: (err: unknown) => void = (err) => {
    pwaStore.reportStorageError(err);
  },
): EngineClient {
  const transformSnapshotJson = client.transformSnapshotJson?.bind(client);
  return {
    async init(config) {
      try {
        await client.init(config);
      } catch (err) {
        onQuotaError(err);
        throw err;
      }
    },
    async dispatch(action, options) {
      try {
        return await client.dispatch(action, options);
      } catch (err) {
        onQuotaError(err);
        throw err;
      }
    },
    queryView(view) {
      return client.queryView(view);
    },
    subscribe(listener) {
      return client.subscribe(listener);
    },
    exportJson() {
      return client.exportJson();
    },
    async importJson(payload) {
      try {
        return await client.importJson(payload);
      } catch (err) {
        onQuotaError(err);
        throw err;
      }
    },
    ...(transformSnapshotJson && {
      async transformSnapshotJson(transform: (payload: string) => string) {
        try {
          return await transformSnapshotJson(transform);
        } catch (err) {
          onQuotaError(err);
          throw err;
        }
      },
    }),
    parseQuickEntry(input, todayIso) {
      return client.parseQuickEntry(input, todayIso);
    },
    getUserId() {
      return client.getUserId();
    },
    close() {
      return client.close();
    },
  };
}
