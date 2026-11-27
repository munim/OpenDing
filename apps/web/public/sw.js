const CACHE_PREFIX = 'opending-shell-';
const META_CACHE = 'opending-shell-meta';
const VERSION_KEY = '/__opending_sw_version__';

const FALLBACK_PRECACHE_URLS = [
  '/',
  '/index.html',
  '/manifest.webmanifest',
  '/icons/icon.svg',
  '/icons/icon-192.png',
  '/icons/icon-512.png',
];

let activeCacheNameMemo = null;

async function readPrecacheManifest() {
  try {
    const response = await fetch('/sw-precache.json', { cache: 'no-store' });
    if (!response.ok) {
      return { version: 'v1', urls: FALLBACK_PRECACHE_URLS };
    }
    const manifest = await response.json();
    const version =
      manifest && typeof manifest.version === 'string' && manifest.version.length > 0
        ? manifest.version
        : 'v1';
    const urls =
      manifest && Array.isArray(manifest.urls) && manifest.urls.length > 0
        ? Array.from(new Set([...FALLBACK_PRECACHE_URLS, ...manifest.urls]))
        : FALLBACK_PRECACHE_URLS;
    return { version, urls };
  } catch {
    return { version: 'v1', urls: FALLBACK_PRECACHE_URLS };
  }
}

async function setActiveCacheName(name) {
  activeCacheNameMemo = name;
  const meta = await caches.open(META_CACHE);
  await meta.put(VERSION_KEY, new Response(name, { headers: { 'Content-Type': 'text/plain' } }));
}

async function getActiveCacheName() {
  if (activeCacheNameMemo) return activeCacheNameMemo;
  try {
    const meta = await caches.open(META_CACHE);
    const res = await meta.match(VERSION_KEY);
    if (res) {
      const name = (await res.text()).trim();
      if (name.startsWith(CACHE_PREFIX)) {
        activeCacheNameMemo = name;
        return name;
      }
    }
  } catch {
    // Fallback below
  }
  return `${CACHE_PREFIX}v1`;
}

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
      const { version, urls } = await readPrecacheManifest();
      const cacheName = `${CACHE_PREFIX}${version}`;
      const cache = await caches.open(cacheName);
      await cacheUrls(cache, urls);
      await setActiveCacheName(cacheName);
    })(),
  );
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    (async () => {
      const activeName = await getActiveCacheName();
      const keys = await caches.keys();
      await Promise.all(
        keys
          .filter((key) => key.startsWith(CACHE_PREFIX) && key !== META_CACHE && key !== activeName)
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
        const cacheName = await getActiveCacheName();
        const cache = await caches.open(cacheName);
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

self.addEventListener('fetch', (event) => {
  const request = event.request;
  if (request.method !== 'GET') return;

  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;
  if (url.pathname === '/sw.js' || url.pathname === '/sw-precache.json') return;

  const isOffline = self.navigator && self.navigator.onLine === false;

  if (request.mode === 'navigate') {
    event.respondWith(
      (async () => {
        const cacheName = await getActiveCacheName();
        const cache = await caches.open(cacheName);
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
      const cacheName = await getActiveCacheName();
      const cache = await caches.open(cacheName);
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
