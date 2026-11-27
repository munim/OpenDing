export interface ServiceWorkerLike {
  state?: ServiceWorkerState;
  postMessage(message: unknown): void;
  addEventListener(type: 'statechange', listener: () => void): void;
  removeEventListener?(type: 'statechange', listener: () => void): void;
}

export interface ServiceWorkerRegistrationLike {
  waiting: ServiceWorkerLike | null;
  installing: ServiceWorkerLike | null;
  active: ServiceWorkerLike | null;
  update?: () => Promise<void>;
  addEventListener(type: 'updatefound', listener: () => void): void;
  removeEventListener?(type: 'updatefound', listener: () => void): void;
}

export interface ServiceWorkerContainerLike {
  controller: ServiceWorkerLike | null;
  register(scriptURL: string, options?: RegistrationOptions): Promise<ServiceWorkerRegistrationLike>;
  addEventListener(type: 'controllerchange', listener: () => void): void;
  removeEventListener?(type: 'controllerchange', listener: () => void): void;
}

export interface RegisterSwOptions {
  swUrl?: string;
  scope?: string;
  serviceWorkerContainer?: ServiceWorkerContainerLike | null;
  reload?: () => void;
  onUpdateReady?: (applyUpdate: () => void) => void;
  onOfflineReady?: () => void;
  onError?: (err: unknown) => void;
}

export interface SwController {
  registration: ServiceWorkerRegistrationLike;
  applyUpdate: () => void;
  checkForUpdate: () => Promise<void>;
  dispose: () => void;
}

function defaultServiceWorkerContainer(): ServiceWorkerContainerLike | null {
  if (typeof navigator === 'undefined' || !('serviceWorker' in navigator)) {
    return null;
  }
  return navigator.serviceWorker as unknown as ServiceWorkerContainerLike;
}

function defaultReload(): void {
  if (typeof window !== 'undefined' && typeof window.location?.reload === 'function') {
    window.location.reload();
  }
}

export async function registerServiceWorker(
  options: RegisterSwOptions = {},
): Promise<SwController | null> {
  const container =
    options.serviceWorkerContainer !== undefined
      ? options.serviceWorkerContainer
      : defaultServiceWorkerContainer();

  if (!container) {
    return null;
  }

  const swUrl = options.swUrl ?? '/sw.js';
  const reload = options.reload ?? defaultReload;

  let registration: ServiceWorkerRegistrationLike;
  try {
    registration = await container.register(swUrl, {
      scope: options.scope ?? '/',
      updateViaCache: 'none',
    });
  } catch (err) {
    options.onError?.(err);
    return null;
  }

  let refreshing = false;
  let awaitingUpdateReload = false;
  let notifiedUpdate = false;
  const cleanups: Array<() => void> = [];

  const handleControllerChange = () => {
    if (!awaitingUpdateReload || refreshing) return;
    refreshing = true;
    reload();
  };

  container.addEventListener('controllerchange', handleControllerChange);
  cleanups.push(() => {
    container.removeEventListener?.('controllerchange', handleControllerChange);
  });

  const applyUpdate = () => {
    const waiting = registration.waiting;
    if (waiting) {
      awaitingUpdateReload = true;
      waiting.postMessage({ type: 'SKIP_WAITING' });
    } else {
      reload();
    }
  };

  const notifyUpdateReady = () => {
    if (notifiedUpdate) return;
    notifiedUpdate = true;
    options.onUpdateReady?.(applyUpdate);
  };

  if (registration.waiting) {
    notifyUpdateReady();
  } else if (registration.active && !registration.installing) {
    options.onOfflineReady?.();
  }

  const handleUpdateFound = () => {
    const installing = registration.installing;
    if (!installing) return;

    const handleStateChange = () => {
      if (installing.state === 'installed') {
        if (container.controller) {
          notifyUpdateReady();
        } else {
          options.onOfflineReady?.();
        }
      }
    };

    installing.addEventListener('statechange', handleStateChange);
    cleanups.push(() => {
      installing.removeEventListener?.('statechange', handleStateChange);
    });
  };

  registration.addEventListener('updatefound', handleUpdateFound);
  cleanups.push(() => {
    registration.removeEventListener?.('updatefound', handleUpdateFound);
  });

  return {
    registration,
    applyUpdate,
    checkForUpdate: async () => {
      try {
        await registration.update?.();
      } catch (err) {
        options.onError?.(err);
      }
    },
    dispose: () => {
      for (const cleanup of cleanups) {
        cleanup();
      }
      cleanups.length = 0;
    },
  };
}
