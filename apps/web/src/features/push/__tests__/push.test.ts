import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AuthStore } from '../../auth/authStore.svelte';
import { buildServiceWorkerSource } from '../../pwa/swSource';
import {
  PushNotificationsApiClient,
  PushNotificationsSettings,
  serializePushSubscription,
  urlBase64ToUint8Array,
  WebPushManager,
  type NotificationApiLike,
  type NotificationChannelSummary,
  type PushServiceWorkerContainerLike,
  type PushSubscriptionLike,
} from '..';

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

function makeAuthenticatedStore(): AuthStore {
  const store = new AuthStore();
  store.mode = 'authenticated';
  store.serverUrl = 'https://tasks.example.test';
  store.user = {
    id: 'user-1',
    email: 'user@example.test',
    username: 'user',
    display_name: 'Test User',
    role: 'member',
    totp_enabled: false,
    passkey_count: 0,
    scopes: ['read', 'write_tasks', 'sync'],
    actor_type: 'human',
    forbid_hard_delete: false,
  };
  return store;
}

function createFakePushEnv(initialSub: PushSubscriptionLike | null = null) {
  let currentSub = initialSub;
  const subscribeFn = vi.fn(async () => {
    currentSub = {
      endpoint: 'https://push.example.test/sub/abc',
      toJSON: () => ({
        endpoint: 'https://push.example.test/sub/abc',
        keys: { p256dh: 'BTestP256dhKey', auth: 'TestAuthSecret16' },
      }),
      unsubscribe: vi.fn(async () => {
        currentSub = null;
        return true;
      }),
    };
    return currentSub;
  });

  const serviceWorker: PushServiceWorkerContainerLike = {
    ready: Promise.resolve({
      pushManager: {
        getSubscription: vi.fn(async () => currentSub),
        subscribe: subscribeFn,
      },
    }),
  };

  const notificationApi: NotificationApiLike = {
    permission: 'default',
    requestPermission: vi.fn(async () => {
      notificationApi.permission = 'granted';
      return 'granted' as const;
    }),
  };

  return { serviceWorker, notificationApi, subscribeFn };
}

describe('Web Push manager, API client, PushNotificationsSettings & Service Worker push handlers', () => {
  afterEach(() => {
    cleanup();
  });

  it('decodes base64url VAPID key and serializes PushSubscription keys', () => {
    // "hello" in base64url is "aGVsbG8"
    const decoded = urlBase64ToUint8Array('aGVsbG8');
    expect(Array.from(decoded)).toEqual([104, 101, 108, 108, 111]);

    const rawP256 = new Uint8Array([4, 1, 2, 3]).buffer;
    const rawAuth = new Uint8Array([9, 8, 7, 6]).buffer;
    const serialized = serializePushSubscription(
      {
        endpoint: 'https://push.example.test/sub/1',
        getKey: (name) => (name === 'p256dh' ? rawP256 : rawAuth),
        unsubscribe: async () => true,
      },
      'OpenDingTest/1.0',
    );
    expect(serialized).toEqual({
      endpoint: 'https://push.example.test/sub/1',
      keys: {
        p256dh: 'BAECAw',
        auth: 'CQgHBg',
      },
      user_agent: 'OpenDingTest/1.0',
    });
  });

  it('subscribes and unsubscribes Web Push via VAPID endpoint', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/notifications/vapid-public-key')) {
        return jsonResponse({ public_key: 'aGVsbG8', subject: 'mailto:test@example.test' });
      }
      if (url.endsWith('/api/v1/notifications/web-push/subscribe') && init?.method === 'POST') {
        return jsonResponse({ id: 'sub-1', endpoint: 'https://push.example.test/sub/abc', created_at: 1 }, 201);
      }
      if (url.endsWith('/api/v1/notifications/web-push/subscribe') && init?.method === 'DELETE') {
        return jsonResponse({ removed: true });
      }
      return jsonResponse({}, 404);
    });

    const api = new PushNotificationsApiClient({
      getBaseUrl: () => 'https://tasks.example.test',
      fetchImpl: fetchMock as typeof fetch,
    });
    const env = createFakePushEnv(null);
    const mgr = new WebPushManager({
      api,
      serviceWorker: env.serviceWorker,
      notificationApi: env.notificationApi,
      userAgent: 'TestUA',
    });

    expect(mgr.isSupported()).toBe(true);
    const subPayload = await mgr.subscribe();
    expect(subPayload.endpoint).toBe('https://push.example.test/sub/abc');
    expect(env.subscribeFn).toHaveBeenCalledTimes(1);

    const removed = await mgr.unsubscribe();
    expect(removed).toBe(true);
    expect(fetchMock).toHaveBeenCalledWith(
      'https://tasks.example.test/api/v1/notifications/web-push/subscribe',
      expect.objectContaining({ method: 'DELETE' }),
    );
  });

  it('renders PushNotificationsSettings, toggles Web Push, manages ntfy/Gotify/Apprise channels, and sends test', async () => {
    const channels: NotificationChannelSummary[] = [];
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? 'GET';

      if (url.endsWith('/api/v1/notifications/channels') && method === 'GET') {
        return jsonResponse({ channels });
      }
      if (url.endsWith('/api/v1/notifications/channels') && method === 'POST') {
        const body = JSON.parse(String(init?.body)) as {
          kind: 'ntfy' | 'gotify' | 'apprise';
          name: string;
          url: string;
          auth_token?: string | null;
          priority?: number | null;
        };
        const rec: NotificationChannelSummary = {
          id: `ch-${channels.length + 1}`,
          kind: body.kind,
          name: body.name,
          url: body.url,
          has_auth_token: Boolean(body.auth_token),
          priority: body.priority ?? null,
          enabled: true,
          created_at_ms: 1000,
          updated_at_ms: 1000,
        };
        channels.push(rec);
        return jsonResponse(rec, 201);
      }
      if (url.includes('/api/v1/notifications/channels/') && method === 'DELETE') {
        const id = url.split('/').pop();
        const idx = channels.findIndex((c) => c.id === id);
        if (idx >= 0) channels.splice(idx, 1);
        return jsonResponse({ deleted: true });
      }
      if (url.endsWith('/api/v1/notifications/vapid-public-key')) {
        return jsonResponse({ public_key: 'aGVsbG8', subject: 'mailto:test@example.test' });
      }
      if (url.endsWith('/api/v1/notifications/web-push/subscribe') && method === 'POST') {
        return jsonResponse({ id: 'sub-1', endpoint: 'https://push.example.test/sub/abc', created_at: 1 }, 201);
      }
      if (url.endsWith('/api/v1/notifications/test') && method === 'POST') {
        return jsonResponse({
          ws_receivers: 1,
          web_push: [],
          channels: channels.map((c) => ({
            channel_id: c.id,
            kind: c.kind,
            name: c.name,
            ok: true,
            status_code: 200,
            attempts: 1,
            error: null,
          })),
        });
      }
      return jsonResponse({}, 404);
    });

    const store = makeAuthenticatedStore();
    const api = new PushNotificationsApiClient({
      getBaseUrl: () => store.serverUrl,
      fetchImpl: fetchMock as typeof fetch,
    });
    const env = createFakePushEnv(null);
    const pushManager = new WebPushManager({
      api,
      serviceWorker: env.serviceWorker,
      notificationApi: env.notificationApi,
      userAgent: 'TestUA',
    });

    render(PushNotificationsSettings, { store, apiClient: api, pushManager });

    // Enable Web Push
    await waitFor(() => {
      expect(screen.getByTestId('push-webpush-toggle')).not.toBeDisabled();
    });
    await fireEvent.click(screen.getByTestId('push-webpush-toggle'));
    await waitFor(() => {
      expect(screen.getByTestId('push-status-badge').textContent?.trim()).toBe('Web Push active');
    });

    // Add a self-hosted ntfy channel
    await fireEvent.input(screen.getByTestId('push-channel-name'), {
      target: { value: 'Homelab ntfy' },
    });
    await fireEvent.input(screen.getByTestId('push-channel-url'), {
      target: { value: 'https://ntfy.homelab.test/opending' },
    });
    await fireEvent.input(screen.getByTestId('push-channel-token'), {
      target: { value: 'tk_test' },
    });
    await fireEvent.click(screen.getByTestId('push-channel-submit'));

    await waitFor(() => {
      expect(screen.getByTestId('push-channel-ch-1')).toBeInTheDocument();
    });

    // Send test notification
    await fireEvent.click(screen.getByTestId('push-send-test'));
    await waitFor(() => {
      expect(screen.getByTestId('push-test-summary').textContent).toContain('1/1 channels');
    });

    // Delete channel
    await fireEvent.click(screen.getByTestId('push-channel-delete-ch-1'));
    await waitFor(() => {
      expect(screen.queryByTestId('push-channel-ch-1')).not.toBeInTheDocument();
    });
  });

  it('generates Service Worker source with push & notificationclick handlers while preserving offline caching & /api/ bypass', () => {
    const sw = buildServiceWorkerSource('v-test', ['/', '/index.html']);

    // New Web Push & click handlers present, including same-origin enforcement
    expect(sw).toContain("self.addEventListener('push'");
    expect(sw).toContain('self.registration.showNotification');
    expect(sw).toContain("self.addEventListener('notificationclick'");
    expect(sw).toContain('if (resolvedTarget.origin !== self.location.origin)');
    expect(sw).toContain("resolvedTarget = new URL('/', self.location.origin);");
    expect(sw).toContain('self.clients.openWindow');
    expect(sw).toContain('snooze_15m');
    expect(sw).toContain('OPEN_TASK_NOTIFICATION');

    // Existing offline caching & /api/ bypass preserved verbatim
    expect(sw).toContain("const CACHE_PREFIX = 'opending-shell-';");
    expect(sw).toContain("if (url.pathname === '/api' || url.pathname.startsWith('/api/')) return true;");
    expect(sw).toContain("if (url.pathname === '/ws' || url.pathname.startsWith('/ws/')) return true;");
    expect(sw).toContain("self.addEventListener('fetch'");
  });
});
