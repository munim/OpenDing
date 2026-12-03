import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  OfflineStatusBadge,
  pwaStore,
  registerServiceWorker,
  StorageQuotaBanner,
  unregisterServiceWorkers,
  wrapEngineWithQuotaMonitor,
  type CacheStorageLike,
  type ServiceWorkerContainerLike,
  type ServiceWorkerLike,
  type ServiceWorkerRegistrationLike,
} from '..';
import {
  buildDevCleanupServiceWorkerSource,
  buildServiceWorkerSource,
} from '../swSource';
import { createEmptySnapshot, type EngineClient } from '../../../lib/engine';
import { StorageQuotaError } from '../../../lib/storage/indexeddb';

function createFakeWorker(initialState: ServiceWorkerState = 'installing'): {
  worker: ServiceWorkerLike;
  postMessage: ReturnType<typeof vi.fn>;
  setState: (next: ServiceWorkerState) => void;
} {
  const listeners = new Set<() => void>();
  const postMessage = vi.fn();
  const worker: ServiceWorkerLike = {
    state: initialState,
    postMessage,
    addEventListener: (_type, listener) => {
      listeners.add(listener);
    },
    removeEventListener: (_type, listener) => {
      listeners.delete(listener);
    },
  };
  return {
    worker,
    postMessage,
    setState: (next) => {
      worker.state = next;
      for (const listener of listeners) {
        listener();
      }
    },
  };
}

function createFakeSwEnv(options?: {
  hasController?: boolean;
  waiting?: ServiceWorkerLike | null;
  active?: ServiceWorkerLike | null;
}) {
  const updateListeners = new Set<() => void>();
  const controllerListeners = new Set<() => void>();
  const registration: ServiceWorkerRegistrationLike = {
    waiting: options?.waiting ?? null,
    installing: null,
    active: options?.active ?? null,
    update: vi.fn().mockResolvedValue(undefined),
    addEventListener: (_type, listener) => {
      updateListeners.add(listener);
    },
    removeEventListener: (_type, listener) => {
      updateListeners.delete(listener);
    },
  };

  const container: ServiceWorkerContainerLike = {
    controller: options?.hasController ? createFakeWorker('activated').worker : null,
    register: vi.fn().mockResolvedValue(registration),
    addEventListener: (_type, listener) => {
      controllerListeners.add(listener);
    },
    removeEventListener: (_type, listener) => {
      controllerListeners.delete(listener);
    },
  };

  return {
    container,
    registration,
    triggerUpdateFound: (worker: ServiceWorkerLike) => {
      registration.installing = worker;
      for (const listener of updateListeners) {
        listener();
      }
    },
    triggerControllerChange: () => {
      for (const listener of controllerListeners) {
        listener();
      }
    },
  };
}

function runWorker(
  version: string,
  urls: string[],
  entries = new Map<string, Map<string, Response>>(),
) {
  const listeners = new Map<string, (event: unknown) => void>();
  const network = vi.fn<(request: Request | string) => Promise<Response>>();
  const navigator = { onLine: true };
  const self = {
    location: { origin: 'https://opending.test' },
    navigator,
    addEventListener: (type: string, handler: (event: unknown) => void) => listeners.set(type, handler),
    clients: { claim: vi.fn() },
  };
  const caches = {
    async open(name: string) {
      const cache = entries.get(name) ?? new Map<string, Response>();
      entries.set(name, cache);
      return {
        match: async (key: string) => cache.get(key)?.clone(),
        put: async (key: string, response: Response) => { cache.set(key, response); },
      };
    },
    keys: async () => [...entries.keys()],
    delete: async (key: string) => entries.delete(key),
  };
  new Function('self', 'caches', 'fetch', buildServiceWorkerSource(version, urls))(self, caches, network);
  return {
    navigator,
    network,
    entries,
    async lifecycle(type: 'install' | 'activate') {
      const lifetime: Promise<unknown>[] = [];
      listeners.get(type)!({ waitUntil: (promise: Promise<unknown>) => lifetime.push(promise) });
      await Promise.all(lifetime);
    },
    async request(path: string, mode = 'same-origin') {
      const request = { url: self.location.origin + path, method: 'GET', mode, headers: new Headers() };
      const lifetime: Promise<unknown>[] = [];
      let response: Promise<Response> | undefined;
      listeners.get('fetch')!({
        request,
        respondWith: (promise: Promise<Response>) => { response = promise; },
        waitUntil: (promise: Promise<unknown>) => lifetime.push(promise),
      });
      const result = await response;
      await Promise.all(lifetime);
      return result;
    },
  };
}

function basicResponse(body: string, mime: string): Response {
  const response = new Response(body, { headers: { 'Content-Type': mime } });
  return Object.defineProperty(response, 'type', { value: 'basic' });
}

describe('production service worker asset caching', () => {
  const entry = '/assets/index-AbCd1234.js';
  const lazyJs = '/assets/PreferencesView-AbCd1234.js';
  const lazyCss = '/assets/PreferencesView-AbCd1234.css';
  const coldChunk = '/assets/ImportWizard-abcdefgh.js';

  it('installs only the shell and caches first-use hashed chunks for offline reopening', async () => {
    const worker = runWorker('v1', ['/index.html', entry]);
    worker.network.mockImplementation(async (request) => {
      const path = new URL(typeof request === 'string' ? request : request.url).pathname;
      if (path === '/index.html') return basicResponse('installed shell', 'text/html');
      if (path.endsWith('.css')) return basicResponse('/* stylesheet */', 'text/css');
      return basicResponse('/* script */', 'text/javascript');
    });
    await worker.lifecycle('install');
    expect([...worker.entries.get('opending-shell-v1')!.keys()].sort()).toEqual([entry, '/index.html']);
    expect(worker.network).toHaveBeenCalledTimes(2);
    await worker.request(lazyJs);
    await worker.request(lazyCss);
    worker.navigator.onLine = false;
    expect(await (await worker.request(lazyJs))?.text()).toBe('/* script */');
    expect(await (await worker.request(lazyCss))?.text()).toBe('/* stylesheet */');
    expect((await worker.request(coldChunk))?.status).toBe(503);
    expect(worker.network).toHaveBeenCalledTimes(4);
  });

  it('does not store fallback HTML as a chunk or mix offline shells during updates', async () => {
    const old = runWorker('v1', ['/index.html', entry]);
    old.network.mockImplementation(async () => basicResponse('old build', 'text/html'));
    await old.lifecycle('install');
    old.network.mockImplementation(async () => basicResponse('new build', 'text/html'));
    expect(await (await old.request('/#/inbox', 'navigate'))?.text()).toBe('new build');
    expect(await (await old.request(lazyJs))?.text()).toBe('new build');
    expect(await old.request('/api/tasks')).toBeUndefined();
    expect(await old.request('/assets/unversioned.js')).toBeUndefined();
    old.navigator.onLine = false;
    expect((await old.request(lazyJs))?.status).toBe(503);
    expect(await (await old.request('/invite/token', 'navigate'))?.text()).toBe('old build');

    const next = runWorker('v2', ['/index.html'], old.entries);
    next.network.mockImplementation(async () => basicResponse('new build', 'text/html'));
    await next.lifecycle('install');
    expect(old.entries.has('opending-shell-v1')).toBe(true);
    await next.lifecycle('activate');
    expect([...old.entries.keys()]).toEqual(['opending-shell-v2']);
    next.navigator.onLine = false;
    expect(await (await next.request('/invite/token', 'navigate'))?.text()).toBe('new build');
  });
});

describe('PWA Service Worker lifecycle & QuotaExceeded recovery', () => {
  afterEach(() => {
    cleanup();
    pwaStore.resetForTests();
  });

  it('returns null gracefully when serviceWorker container is unavailable', async () => {
    const controller = await registerServiceWorker({ serviceWorkerContainer: null });
    expect(controller).toBeNull();
  });

  it('signals offlineReady on first install without showing a spurious update prompt or reloading on clients.claim()', async () => {
    const env = createFakeSwEnv({ hasController: false });
    const onOfflineReady = vi.fn();
    const onUpdateReady = vi.fn();
    const reload = vi.fn();

    const controller = await registerServiceWorker({
      serviceWorkerContainer: env.container,
      reload,
      onOfflineReady,
      onUpdateReady,
    });

    const installing = createFakeWorker('installing');
    env.triggerUpdateFound(installing.worker);
    installing.setState('installed');
    env.triggerControllerChange();

    expect(onOfflineReady).toHaveBeenCalledTimes(1);
    expect(onUpdateReady).not.toHaveBeenCalled();
    expect(reload).not.toHaveBeenCalled();

    controller?.dispose();
  });

  it('prompts update ready when waiting worker exists and reloads once on controllerchange', async () => {
    const waiting = createFakeWorker('installed');
    const env = createFakeSwEnv({ hasController: true, waiting: waiting.worker });
    const reload = vi.fn();
    let capturedApply: (() => void) | null = null;

    const controller = await registerServiceWorker({
      serviceWorkerContainer: env.container,
      reload,
      onUpdateReady: (apply) => {
        capturedApply = apply;
      },
    });

    expect(capturedApply).not.toBeNull();
    capturedApply!();
    expect(waiting.postMessage).toHaveBeenCalledWith({ type: 'SKIP_WAITING' });

    env.triggerControllerChange();
    env.triggerControllerChange();
    expect(reload).toHaveBeenCalledTimes(1);

    controller?.dispose();
  });

  it('detects updatefound with active controller and transitions cleanly via SKIP_WAITING', async () => {
    const env = createFakeSwEnv({ hasController: true });
    const reload = vi.fn();
    const onUpdateReady = vi.fn();

    const controller = await registerServiceWorker({
      serviceWorkerContainer: env.container,
      reload,
      onUpdateReady,
    });

    const nextWorker = createFakeWorker('installing');
    env.triggerUpdateFound(nextWorker.worker);
    env.registration.waiting = nextWorker.worker;
    nextWorker.setState('installed');

    expect(onUpdateReady).toHaveBeenCalledTimes(1);
    const applyUpdate = onUpdateReady.mock.calls[0][0] as () => void;
    applyUpdate();
    expect(nextWorker.postMessage).toHaveBeenCalledWith({ type: 'SKIP_WAITING' });

    env.triggerControllerChange();
    expect(reload).toHaveBeenCalledTimes(1);

    controller?.dispose();
  });

  it('surfaces StorageQuotaError via wrapEngineWithQuotaMonitor without swallowing error', async () => {
    const fakeClient: EngineClient = {
      init: vi.fn().mockResolvedValue(undefined),
      dispatch: vi.fn().mockRejectedValue(new StorageQuotaError('Simulated quota full')),
      queryView: vi.fn().mockResolvedValue({
        view: 'all',
        tasks: [],
        user_task_plans: [],
        projects: [],
        areas: [],
        counts: { inbox: 0, today: 0, upcoming: 0, anytime: 0, someday: 0, logbook: 0, trash: 0 },
      }),
      subscribe: vi.fn().mockReturnValue(() => undefined),
      exportJson: vi.fn().mockResolvedValue(JSON.stringify(createEmptySnapshot())),
      importJson: vi.fn().mockRejectedValue(new DOMException('Quota exceeded', 'QuotaExceededError')),
      parseQuickEntry: vi.fn(),
      getUserId: () => 'user-1',
      close: vi.fn().mockResolvedValue(undefined),
    };

    const monitored = wrapEngineWithQuotaMonitor(fakeClient);
    expect(pwaStore.quotaExceeded).toBe(false);

    await expect(
      monitored.dispatch({
        type: 'trash_task',
        task_id: 't1',
      }),
    ).rejects.toBeInstanceOf(StorageQuotaError);

    expect(pwaStore.quotaExceeded).toBe(true);
    expect(pwaStore.quotaMessage).toMatch(/storage quota/i);

    pwaStore.dismissQuotaWarning();
    expect(pwaStore.quotaExceeded).toBe(false);

    await expect(monitored.importJson('{}')).rejects.toThrow(/quota/i);
    expect(pwaStore.quotaExceeded).toBe(true);
  });

  it('renders StorageQuotaBanner with immediate backup export and dismiss actions', async () => {
    const onExportBackup = vi.fn();
    const onOpenPreferences = vi.fn();
    const onDismiss = vi.fn();

    render(StorageQuotaBanner, {
      props: {
        visible: true,
        message: 'Disk quota exceeded in browser storage.',
        onExportBackup,
        onOpenPreferences,
        onDismiss,
      },
    });

    expect(screen.getByTestId('storage-quota-banner')).toBeVisible();
    expect(screen.getByText(/Disk quota exceeded/i)).toBeVisible();

    await fireEvent.click(screen.getByTestId('quota-export-backup-btn'));
    expect(onExportBackup).toHaveBeenCalledTimes(1);

    await fireEvent.click(screen.getByTestId('quota-open-prefs-btn'));
    expect(onOpenPreferences).toHaveBeenCalledTimes(1);

    await fireEvent.click(screen.getByTestId('quota-dismiss-btn'));
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it('renders OfflineStatusBadge only when offline and tracks online/offline events', () => {
    const { rerender } = render(OfflineStatusBadge, { props: { offline: false } });
    expect(screen.queryByTestId('offline-status-badge')).toBeNull();

    void rerender({ offline: true });
    expect(screen.getByTestId('offline-status-badge')).toBeVisible();

    const stop = pwaStore.syncOnlineStatus();
    window.dispatchEvent(new Event('offline'));
    expect(pwaStore.isOffline).toBe(true);
    window.dispatchEvent(new Event('online'));
    expect(pwaStore.isOffline).toBe(false);
    stop();
  });

  it('unregisters stale dev Service Workers and deletes only opending-shell-* caches', async () => {
    const unregisterA = vi.fn().mockResolvedValue(true);
    const unregisterB = vi.fn().mockResolvedValue(true);
    const regA: ServiceWorkerRegistrationLike = {
      waiting: null,
      installing: null,
      active: null,
      unregister: unregisterA,
      addEventListener: vi.fn(),
    };
    const regB: ServiceWorkerRegistrationLike = {
      waiting: null,
      installing: null,
      active: null,
      unregister: unregisterB,
      addEventListener: vi.fn(),
    };
    const container: ServiceWorkerContainerLike = {
      controller: null,
      register: vi.fn(),
      getRegistrations: vi.fn().mockResolvedValue([regA, regB]),
      addEventListener: vi.fn(),
    };
    const deletedKeys: string[] = [];
    const cacheStorage: CacheStorageLike = {
      keys: vi.fn().mockResolvedValue(['opending-shell-dev', 'opending-shell-old', 'other-cache']),
      delete: vi.fn().mockImplementation(async (key: string) => {
        deletedKeys.push(key);
        return true;
      }),
    };

    const result = await unregisterServiceWorkers({
      serviceWorkerContainer: container,
      cacheStorage,
    });

    expect(result).toEqual({ unregisteredCount: 2, deletedCaches: 2 });
    expect(unregisterA).toHaveBeenCalledTimes(1);
    expect(unregisterB).toHaveBeenCalledTimes(1);
    expect(deletedKeys).toEqual(['opending-shell-dev', 'opending-shell-old']);
  });

  it('generates a self-cleaning dev Service Worker with no fetch handler and bypasses Vite dev routes in prod SW', () => {
    const devSw = buildDevCleanupServiceWorkerSource();
    expect(devSw).toContain('self.skipWaiting()');
    expect(devSw).toContain('self.registration.unregister()');
    expect(devSw).toContain("key.startsWith(CACHE_PREFIX)");
    expect(devSw).not.toContain("addEventListener('fetch'");

    const prodSw = buildServiceWorkerSource('v-prod', ['/']);
    expect(prodSw).toContain("url.pathname.startsWith('/@vite/')");
    expect(prodSw).toContain("url.pathname.startsWith('/src/')");
    expect(prodSw).toContain("url.pathname.startsWith('/node_modules/')");
  });
});
