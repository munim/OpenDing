export function buildDevCleanupServiceWorkerSource(): string {
  return `// Development cleanup Service Worker: never cache Vite dev modules.
// Clears stale opending-shell-* caches and unregisters itself so browsers
// always load live /@vite/client (with the current HMR token) and source modules.
const CACHE_PREFIX = 'opending-shell-';

self.addEventListener('install', () => {
  self.skipWaiting();
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    (async () => {
      if (typeof caches !== 'undefined') {
        const keys = await caches.keys();
        await Promise.all(
          keys
            .filter((key) => key.startsWith(CACHE_PREFIX))
            .map((key) => caches.delete(key)),
        );
      }
      await self.registration.unregister();
      const clientList = await self.clients.matchAll({
        type: 'window',
        includeUncontrolled: true,
      });
      await Promise.all(
        clientList.map(async (client) => {
          if ('navigate' in client) {
            try {
              await client.navigate(client.url);
            } catch {
              // Ignore navigation errors on closed or restricted clients
            }
          }
        }),
      );
    })(),
  );
});
`;
}

export function buildServiceWorkerSource(
  version: string,
  precacheUrls: readonly string[],
): string {
  const serializedVersion = JSON.stringify(version);
  const serializedUrls = JSON.stringify(Array.from(new Set(precacheUrls)), null, 2);

  return `const SW_VERSION = ${serializedVersion};
const CACHE_PREFIX = 'opending-shell-';
const CACHE_NAME = \`\${CACHE_PREFIX}\${SW_VERSION}\`;
const PRECACHE_URLS = ${serializedUrls};

async function cacheUrls(cache, urls) {
  await Promise.all(
    urls.map(async (rawUrl) => {
      try {
        const url = new URL(rawUrl, self.location.origin);
        if (url.origin !== self.location.origin) return;
        const response = await fetch(url.href, { cache: 'reload' });
        if (response.ok) {
          await cache.put(url.pathname + url.search, response);
        }
      } catch {
        // Ignore individual non-fatal warm-up failures
      }
    }),
  );
}

self.addEventListener('install', (event) => {
  event.waitUntil(
    (async () => {
      const cache = await caches.open(CACHE_NAME);
      await cacheUrls(cache, PRECACHE_URLS);
    })(),
  );
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    (async () => {
      const keys = await caches.keys();
      await Promise.all(
        keys
          .filter((key) => key.startsWith(CACHE_PREFIX) && key !== CACHE_NAME)
          .map((key) => caches.delete(key)),
      );
      await self.clients.claim();
    })(),
  );
});

self.addEventListener('message', (event) => {
  const data = event.data;
  if (!data || typeof data !== 'object') return;
  if (data.type === 'SKIP_WAITING') {
    void self.skipWaiting();
    return;
  }
  if (data.type === 'CACHE_URLS' && Array.isArray(data.urls)) {
    event.waitUntil(
      (async () => {
        const cache = await caches.open(CACHE_NAME);
        await cacheUrls(cache, data.urls);
      })(),
    );
  }
});

async function matchNavigationFallback(cache, request) {
  const exact = await cache.match(request, { ignoreVary: true });
  if (exact) return exact;
  const indexHtml = await cache.match('/index.html', { ignoreVary: true });
  if (indexHtml) return indexHtml;
  const root = await cache.match('/', { ignoreVary: true });
  if (root) return root;
  return new Response('Offline — OpenDing shell not cached yet.', {
    status: 503,
    headers: { 'Content-Type': 'text/plain; charset=utf-8' },
  });
}

function shouldBypassCache(url, request) {
  if (url.pathname === '/sw.js' || url.pathname === '/sw-precache.json') return true;
  if (url.pathname === '/api' || url.pathname.startsWith('/api/')) return true;
  if (url.pathname === '/ws' || url.pathname.startsWith('/ws/')) return true;
  if (
    url.pathname.startsWith('/@vite/') ||
    url.pathname.startsWith('/@fs/') ||
    url.pathname.startsWith('/@id/') ||
    url.pathname.startsWith('/src/') ||
    url.pathname.startsWith('/node_modules/')
  ) {
    return true;
  }
  const upgrade = request.headers && request.headers.get('upgrade');
  if (upgrade && upgrade.toLowerCase() === 'websocket') return true;
  return false;
}

self.addEventListener('fetch', (event) => {
  const request = event.request;
  if (request.method !== 'GET') return;

  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;
  if (shouldBypassCache(url, request)) return;

  const isOffline = self.navigator && self.navigator.onLine === false;

  if (request.mode === 'navigate') {
    event.respondWith(
      (async () => {
        const cache = await caches.open(CACHE_NAME);
        if (isOffline) {
          return matchNavigationFallback(cache, request);
        }
        try {
          const networkResponse = await fetch(request);
          if (networkResponse.ok) {
            await cache.put('/index.html', networkResponse.clone());
          }
          return networkResponse;
        } catch {
          return matchNavigationFallback(cache, request);
        }
      })(),
    );
    return;
  }

  event.respondWith(
    (async () => {
      const cache = await caches.open(CACHE_NAME);
      const cached =
        (await cache.match(request, { ignoreVary: true })) ||
        (await cache.match(url.pathname + url.search, { ignoreVary: true }));
      if (cached) return cached;

      if (isOffline) {
        return new Response('', { status: 503, statusText: 'Offline' });
      }

      try {
        const networkResponse = await fetch(request);
        if (networkResponse.ok && networkResponse.type === 'basic') {
          await cache.put(url.pathname + url.search, networkResponse.clone());
        }
        return networkResponse;
      } catch {
        const fallback =
          (await cache.match(request, { ignoreVary: true })) ||
          (await cache.match(url.pathname + url.search, { ignoreVary: true }));
        return fallback || new Response('', { status: 503, statusText: 'Offline' });
      }
    })(),
  );
});

function parsePushPayload(event) {
  const fallback = {
    title: 'OpenDing Reminder',
    body: '',
    reminderId: '',
    taskId: '',
    url: '/',
    tag: 'opending-reminder',
    actions: [
      { action: 'open', title: 'Open Task' },
      { action: 'snooze_15m', title: 'Snooze 15m' },
      { action: 'dismiss', title: 'Dismiss' },
    ],
  };

  if (!event || !event.data) return fallback;
  try {
    const parsed = event.data.json();
    if (!parsed || typeof parsed !== 'object') return fallback;
    const reminderId = typeof parsed.reminderId === 'string' ? parsed.reminderId : '';
    const taskId = typeof parsed.taskId === 'string' ? parsed.taskId : '';
    const defaultUrl = taskId ? \`/?task=\${encodeURIComponent(taskId)}\` : '/';
    return {
      title: typeof parsed.title === 'string' && parsed.title.trim() ? parsed.title : fallback.title,
      body: typeof parsed.body === 'string' ? parsed.body : '',
      reminderId,
      taskId,
      url: typeof parsed.url === 'string' && parsed.url.trim() ? parsed.url : defaultUrl,
      tag:
        (typeof parsed.tag === 'string' && parsed.tag.trim()) ||
        reminderId ||
        fallback.tag,
      actions: Array.isArray(parsed.actions) && parsed.actions.length > 0 ? parsed.actions : fallback.actions,
    };
  } catch {
    try {
      const text = event.data.text();
      return { ...fallback, body: typeof text === 'string' ? text : '' };
    } catch {
      return fallback;
    }
  }
}

self.addEventListener('push', (event) => {
  const payload = parsePushPayload(event);
  event.waitUntil(
    self.registration.showNotification(payload.title, {
      body: payload.body,
      tag: payload.tag,
      icon: '/icons/icon-192.png',
      badge: '/icons/icon-192.png',
      data: {
        taskId: payload.taskId,
        reminderId: payload.reminderId,
        url: payload.url,
      },
      actions: payload.actions,
    }),
  );
});

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const data = (event.notification && event.notification.data) || {};
  const reminderId = typeof data.reminderId === 'string' ? data.reminderId : '';
  const taskId = typeof data.taskId === 'string' ? data.taskId : '';
  const targetUrl =
    typeof data.url === 'string' && data.url.trim()
      ? data.url
      : taskId
        ? \`/?task=\${encodeURIComponent(taskId)}\`
        : '/';

  if (event.action === 'dismiss' && reminderId) {
    event.waitUntil(
      fetch(\`/api/v1/notifications/reminders/\${encodeURIComponent(reminderId)}/dismiss\`, {
        method: 'POST',
        credentials: 'include',
      }).catch(() => undefined),
    );
    return;
  }

  if (event.action === 'snooze_15m' && reminderId) {
    event.waitUntil(
      fetch(\`/api/v1/notifications/reminders/\${encodeURIComponent(reminderId)}/snooze\`, {
        method: 'POST',
        credentials: 'include',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ preset: '15m' }),
      }).catch(() => undefined),
    );
    return;
  }

  event.waitUntil(
    (async () => {
      let resolvedTarget;
      try {
        resolvedTarget = new URL(targetUrl, self.location.origin);
      } catch {
        resolvedTarget = new URL('/', self.location.origin);
      }
      if (resolvedTarget.origin !== self.location.origin) {
        resolvedTarget = new URL('/', self.location.origin);
      }
      const clientList = await self.clients.matchAll({
        type: 'window',
        includeUncontrolled: true,
      });

      for (const client of clientList) {
        try {
          const clientUrl = new URL(client.url);
          if (clientUrl.origin === self.location.origin) {
            if ('focus' in client) {
              await client.focus();
            }
            if ('navigate' in client && clientUrl.href !== resolvedTarget.href) {
              await client.navigate(resolvedTarget.href);
            }
            if ('postMessage' in client) {
              client.postMessage({
                type: 'OPEN_TASK_NOTIFICATION',
                taskId,
                reminderId,
                url: resolvedTarget.href,
              });
            }
            return;
          }
        } catch {
          // Ignore malformed client URLs
        }
      }

      if (self.clients.openWindow) {
        await self.clients.openWindow(resolvedTarget.href);
      }
    })(),
  );
});
`;
}
