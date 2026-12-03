import { defineConfig, type Plugin, type ProxyOptions } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import {
  buildDevCleanupServiceWorkerSource,
  buildServiceWorkerSource,
} from './src/features/pwa/swSource';

const DEFAULT_DEV_API_TARGET = 'http://127.0.0.1:8080';
const DEFAULT_DEV_PUBLIC_ORIGIN = 'http://localhost:8080';

function getDevEnv(): Record<string, string | undefined> | undefined {
  return (globalThis as { process?: { env?: Record<string, string | undefined> } }).process?.env;
}

function isLoopbackOrigin(raw: string | undefined): boolean {
  if (!raw) return false;
  try {
    const parsed = new URL(raw);
    return (
      (parsed.protocol === 'http:' || parsed.protocol === 'https:') &&
      (parsed.hostname === 'localhost' ||
        parsed.hostname === '127.0.0.1' ||
        parsed.hostname === '[::1]' ||
        parsed.hostname === '::1')
    );
  } catch {
    return false;
  }
}

function buildDevApiProxy(): Record<string, ProxyOptions> {
  const env = getDevEnv();
  const configuredTarget =
    env?.OPENDING_DEV_SERVER_URL?.trim() || env?.VITE_API_TARGET?.trim() || '';
  const target = configuredTarget || DEFAULT_DEV_API_TARGET;

  let upstreamOrigin = DEFAULT_DEV_PUBLIC_ORIGIN;
  if (configuredTarget) {
    try {
      upstreamOrigin = new URL(configuredTarget).origin;
    } catch {
      upstreamOrigin = DEFAULT_DEV_PUBLIC_ORIGIN;
    }
  }

  const createProxyEntry = (ws: boolean): ProxyOptions => ({
    target,
    changeOrigin: true,
    ws,
    configure(proxy) {
      proxy.on('proxyReq', (proxyReq, req) => {
        const origin = typeof req.headers.origin === 'string' ? req.headers.origin : undefined;
        if (isLoopbackOrigin(origin)) {
          proxyReq.setHeader('origin', upstreamOrigin);
        }
        const referer = typeof req.headers.referer === 'string' ? req.headers.referer : undefined;
        if (isLoopbackOrigin(referer) && referer) {
          try {
            const parsed = new URL(referer);
            proxyReq.setHeader('referer', `${upstreamOrigin}${parsed.pathname}${parsed.search}`);
          } catch {
            // Keep original referer if malformed
          }
        }
      });

      proxy.on('proxyReqWs', (proxyReq, req) => {
        const origin = typeof req.headers.origin === 'string' ? req.headers.origin : undefined;
        if (isLoopbackOrigin(origin)) {
          proxyReq.setHeader('origin', upstreamOrigin);
        }
      });

      proxy.on('error', (_err, _req, res) => {
        if ('writeHead' in res && typeof res.writeHead === 'function' && !res.headersSent) {
          const payload = JSON.stringify({
            code: 'server_unreachable',
            message: `OpenDing server is not running at ${target}. Start it with \`cargo run -p opending-server\` or enter your running OpenDing server URL.`,
          });
          res.writeHead(502, {
            'Content-Type': 'application/json; charset=utf-8',
            'Cache-Control': 'no-store',
          });
          res.end(payload);
        }
      });
    },
  });

  return {
    '/api': createProxyEntry(true),
    '/healthz': createProxyEntry(false),
    '/readyz': createProxyEntry(false),
    '/mcp': createProxyEntry(false),
  };
}

interface DuplexSocketLike {
  pipe(dest: DuplexSocketLike): DuplexSocketLike;
  destroy(): void;
  on(event: string, listener: (...args: unknown[]) => void): void;
}

interface NetServerLike {
  on(event: string, listener: (...args: unknown[]) => void): void;
  listen(options: { port: number; host: string; exclusive?: boolean }): void;
  close(): void;
}

interface NetModuleLike {
  createServer(connectionListener: (socket: DuplexSocketLike) => void): NetServerLike;
  connect(options: { host: string; port: number }): DuplexSocketLike;
}

const STATIC_PRECACHE_URLS = [
  '/',
  '/index.html',
  '/manifest.webmanifest',
  '/icons/icon.svg',
  '/icons/icon-192.png',
  '/icons/icon-512.png',
];

// These assets load on demand in the page but must also work on first use offline.
// Today, Inbox and Quick Entry are part of the static entry.
const OFFLINE_CORE_MODULES = [
  '/src/features/auth/FirstRunWelcomeModal.svelte',
  '/src/features/task-editor/TaskEditorCard.svelte',
  '/src/features/mobile-interactions/MobileTaskEditor.svelte',
  '/src/features/checklists/ChecklistEditor.svelte',
  '/src/features/notes/MarkdownNotes.svelte',
  '/src/features/views/UpcomingView.svelte',
  '/src/features/views/AnytimeView.svelte',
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
      server.middlewares.use('/sw.js', (_req, res) => {
        res.setHeader('Content-Type', 'application/javascript; charset=utf-8');
        res.setHeader('Cache-Control', 'no-store');
        res.end(buildDevCleanupServiceWorkerSource());
      });
    },
    generateBundle: {
      order: 'post',
      handler(_options, bundle) {
        const urls = new Set(STATIC_PRECACHE_URLS);
        const visited = new Set<string>();
        function visitPrecacheChunk(name: string): void {
          const chunk = bundle[name];
          if (visited.has(name) || chunk?.type !== 'chunk') return;
          visited.add(name);
          urls.add(`/${name}`);
          for (const css of chunk.viteMetadata?.importedCss ?? []) urls.add(`/${css}`);
          for (const dependency of chunk.imports) visitPrecacheChunk(dependency);
        }

        for (const output of Object.values(bundle)) {
          if (output.fileName.endsWith('.wasm')) urls.add(`/${output.fileName}`);
          if (output.type !== 'chunk') continue;
          const hasWasm = [...(output.viteMetadata?.importedAssets ?? [])].some((name) =>
            name.endsWith('.wasm'),
          );
          const isOfflineCore = OFFLINE_CORE_MODULES.some((path) =>
            output.facadeModuleId?.endsWith(path),
          );
          if (output.isEntry || hasWasm || isOfflineCore) visitPrecacheChunk(output.fileName);
        }

        const precache = [...urls].sort();
        const html = bundle['index.html'];
        // A lazy-only change (or a change to SW logic) also needs a fresh cache version.
        const version = stableVersionHash(JSON.stringify([
          Object.keys(bundle).filter((name) => !name.endsWith('.map')).sort(),
          html?.type === 'asset' ? String(html.source) : '',
          buildServiceWorkerSource('', precache),
        ]));

        this.emitFile({
          type: 'asset',
          fileName: 'sw-precache.json',
          source: `${JSON.stringify({ version, urls: precache }, null, 2)}\n`,
        });
        this.emitFile({
          type: 'asset',
          fileName: 'sw.js',
          source: buildServiceWorkerSource(version, precache),
        });
      },
    },
  };
}

/**
 * On macOS/Linux where `localhost` resolves to both `127.0.0.1` and `::1`, Vite only
 * binds a single loopback address. Browsers such as Firefox can attempt WebSocket
 * connections to the sibling loopback family and fail with `NS_ERROR_WEBSOCKET_CONNECTION_REFUSED`.
 * Mirror the sibling loopback address locally (loopback-only, never exposed on LAN).
 */
function dualLoopbackPlugin(): Plugin {
  return {
    name: 'opending-dual-loopback',
    configureServer(server) {
      const httpServer = server.httpServer;
      if (!httpServer) return;

      let siblingProxy: NetServerLike | null = null;
      const activeSockets = new Set<DuplexSocketLike>();
      let closed = false;

      httpServer.on('listening', () => {
        const addr = httpServer.address();
        if (!addr || typeof addr === 'string') return;

        let listenHost: string | null = null;
        let targetHost: string | null = null;
        if (addr.address === '127.0.0.1') {
          listenHost = '::1';
          targetHost = '127.0.0.1';
        } else if (addr.address === '::1') {
          listenHost = '127.0.0.1';
          targetHost = '::1';
        }
        if (!listenHost || !targetHost) return;

        const targetPort = addr.port;
        const resolvedListenHost = listenHost;
        const resolvedTargetHost = targetHost;
        const netSpecifier = 'node:net';
        void import(/* @vite-ignore */ netSpecifier)
          .then((mod: unknown) => {
            if (closed) return;
            const net = ((mod as { default?: NetModuleLike }).default ?? mod) as NetModuleLike;
            const proxy = net.createServer((clientSocket: DuplexSocketLike) => {
              const upstream = net.connect({ host: resolvedTargetHost, port: targetPort });
              activeSockets.add(clientSocket);
              activeSockets.add(upstream);
              clientSocket.pipe(upstream);
              upstream.pipe(clientSocket);
              const destroyBoth = () => {
                activeSockets.delete(clientSocket);
                activeSockets.delete(upstream);
                clientSocket.destroy();
                upstream.destroy();
              };
              clientSocket.on('error', destroyBoth);
              clientSocket.on('close', destroyBoth);
              upstream.on('error', destroyBoth);
              upstream.on('close', destroyBoth);
            });

            // Gracefully ignore platforms without IPv6 or if sibling port is unavailable.
            proxy.on('error', () => {
              proxy.close();
            });
            proxy.listen({ port: targetPort, host: resolvedListenHost, exclusive: true });
            siblingProxy = proxy;
          })
          .catch(() => {
            // Non-Node runtime: skip sibling loopback mirror
          });
      });

      httpServer.on('close', () => {
        closed = true;
        for (const socket of activeSockets) {
          socket.destroy();
        }
        activeSockets.clear();
        siblingProxy?.close();
        siblingProxy = null;
      });
    },
  };
}

export default defineConfig({
  plugins: [svelte(), opendingPwaPrecachePlugin(), dualLoopbackPlugin()],
  server: {
    proxy: buildDevApiProxy(),
  },
});
