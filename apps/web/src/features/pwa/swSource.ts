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
`;
}
