import { defineConfig, type Plugin } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

const STATIC_PRECACHE_URLS = [
  '/',
  '/index.html',
  '/manifest.webmanifest',
  '/icons/icon.svg',
  '/icons/icon-192.png',
  '/icons/icon-512.png',
];

function stableVersionHash(input: string): string {
  let h1 = 0xdeadbeef;
  let h2 = 0x41c6ce57;
  for (let i = 0; i < input.length; i += 1) {
    const ch = input.charCodeAt(i);
    h1 = Math.imul(h1 ^ ch, 2654435761);
    h2 = Math.imul(h2 ^ ch, 1597334677);
  }
  h1 = Math.imul(h1 ^ (h1 >>> 16), 2246822507) ^ Math.imul(h2 ^ (h2 >>> 13), 3266489909);
  h2 = Math.imul(h2 ^ (h2 >>> 16), 2246822507) ^ Math.imul(h1 ^ (h1 >>> 13), 3266489909);
  return `${(h2 >>> 0).toString(16).padStart(8, '0')}${(h1 >>> 0).toString(16).padStart(8, '0')}`;
}

function opendingPwaPrecachePlugin(): Plugin {
  return {
    name: 'opending-pwa-precache',
    configureServer(server) {
      server.middlewares.use('/sw-precache.json', (_req, res) => {
        res.setHeader('Content-Type', 'application/json; charset=utf-8');
        res.setHeader('Cache-Control', 'no-store');
        res.end(
          JSON.stringify(
            {
              version: 'dev',
              urls: STATIC_PRECACHE_URLS,
            },
            null,
            2,
          ),
        );
      });
    },
    generateBundle(_options, bundle) {
      const emittedFiles = Object.keys(bundle)
        .filter((name) => !name.endsWith('.map'))
        .map((name) => (name.startsWith('/') ? name : `/${name}`))
        .sort();

      const urls = Array.from(new Set([...STATIC_PRECACHE_URLS, ...emittedFiles])).sort();
      const version = stableVersionHash(urls.join('\n'));

      this.emitFile({
        type: 'asset',
        fileName: 'sw-precache.json',
        source: `${JSON.stringify({ version, urls }, null, 2)}\n`,
      });
    },
  };
}

export default defineConfig({
  plugins: [svelte(), opendingPwaPrecachePlugin()],
});
