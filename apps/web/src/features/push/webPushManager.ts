import type { PushNotificationsApiClient } from './api';
import type { PushSubscriptionPayload } from './types';

export interface PushSubscriptionLike {
  endpoint: string;
  toJSON?: () => { endpoint?: string; keys?: { p256dh?: string; auth?: string } };
  getKey?: (name: 'p256dh' | 'auth') => ArrayBuffer | null;
  unsubscribe: () => Promise<boolean>;
}

export interface PushManagerLike {
  getSubscription: () => Promise<PushSubscriptionLike | null>;
  subscribe: (options: {
    userVisibleOnly: boolean;
    applicationServerKey: BufferSource;
  }) => Promise<PushSubscriptionLike>;
}

export interface PushServiceWorkerRegistrationLike {
  pushManager?: PushManagerLike;
}

export interface PushServiceWorkerContainerLike {
  ready: Promise<PushServiceWorkerRegistrationLike>;
}

export type BrowserNotificationPermission = 'default' | 'denied' | 'granted';
export type PushPermissionState = BrowserNotificationPermission | 'unsupported';

export interface NotificationApiLike {
  permission: BrowserNotificationPermission;
  requestPermission: () => Promise<BrowserNotificationPermission>;
}

export interface WebPushManagerOptions {
  api: PushNotificationsApiClient;
  serviceWorker?: PushServiceWorkerContainerLike | null;
  notificationApi?: NotificationApiLike | null;
  userAgent?: string;
}

/**
 * Converts a base64url-encoded VAPID public key into a Uint8Array suitable for
 * `PushManager.subscribe({ applicationServerKey })`.
 */
export function urlBase64ToUint8Array(base64Url: string): Uint8Array<ArrayBuffer> {
  const cleaned = base64Url.trim();
  const padding = '='.repeat((4 - (cleaned.length % 4)) % 4);
  const base64 = (cleaned + padding).replace(/-/g, '+').replace(/_/g, '/');
  const raw = atob(base64);
  const buffer = new ArrayBuffer(raw.length);
  const output = new Uint8Array(buffer);
  for (let i = 0; i < raw.length; i += 1) {
    output[i] = raw.charCodeAt(i);
  }
  return output;
}

function arrayBufferToBase64Url(buf: ArrayBuffer): string {
  const bytes = new Uint8Array(buf);
  let binary = '';
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/**
 * Extracts `{ endpoint, keys: { p256dh, auth } }` from a browser PushSubscription.
 */
export function serializePushSubscription(
  sub: PushSubscriptionLike,
  userAgent?: string,
): PushSubscriptionPayload {
  const json = typeof sub.toJSON === 'function' ? sub.toJSON() : undefined;
  const endpoint = (json?.endpoint ?? sub.endpoint ?? '').trim();
  let p256dh = json?.keys?.p256dh ?? '';
  let auth = json?.keys?.auth ?? '';

  if ((!p256dh || !auth) && typeof sub.getKey === 'function') {
    const p256Key = sub.getKey('p256dh');
    const authKey = sub.getKey('auth');
    if (p256Key && !p256dh) {
      p256dh = arrayBufferToBase64Url(p256Key);
    }
    if (authKey && !auth) {
      auth = arrayBufferToBase64Url(authKey);
    }
  }

  if (!endpoint || !p256dh || !auth) {
    throw new Error('Browser push subscription is missing endpoint or encryption keys.');
  }

  return {
    endpoint,
    keys: { p256dh, auth },
    ...(userAgent ? { user_agent: userAgent } : {}),
  };
}

export class WebPushManager {
  private readonly api: PushNotificationsApiClient;
  private readonly serviceWorker: PushServiceWorkerContainerLike | null;
  private readonly notificationApi: NotificationApiLike | null;
  private readonly userAgent: string | undefined;

  constructor(options: WebPushManagerOptions) {
    this.api = options.api;
    this.serviceWorker =
      options.serviceWorker !== undefined
        ? options.serviceWorker
        : typeof navigator !== 'undefined' && 'serviceWorker' in navigator
          ? (navigator.serviceWorker as unknown as PushServiceWorkerContainerLike)
          : null;
    this.notificationApi =
      options.notificationApi !== undefined
        ? options.notificationApi
        : typeof Notification !== 'undefined'
          ? Notification
          : null;
    this.userAgent =
      options.userAgent ?? (typeof navigator !== 'undefined' ? navigator.userAgent : undefined);
  }

  isSupported(): boolean {
    return this.serviceWorker !== null && this.notificationApi !== null;
  }

  getPermission(): PushPermissionState {
    if (!this.isSupported() || !this.notificationApi) {
      return 'unsupported';
    }
    return this.notificationApi.permission;
  }

  async getCurrentSubscription(): Promise<PushSubscriptionLike | null> {
    if (!this.serviceWorker) return null;
    const reg = await this.serviceWorker.ready;
    if (!reg.pushManager) return null;
    return reg.pushManager.getSubscription();
  }

  async subscribe(): Promise<PushSubscriptionPayload> {
    if (!this.serviceWorker || !this.notificationApi) {
      throw new Error('Web Push notifications are not supported in this browser.');
    }

    let permission = this.notificationApi.permission;
    if (permission === 'default') {
      permission = await this.notificationApi.requestPermission();
    }
    if (permission !== 'granted') {
      throw new Error('Notification permission was denied.');
    }

    const reg = await this.serviceWorker.ready;
    if (!reg.pushManager) {
      throw new Error('PushManager is unavailable on the active Service Worker.');
    }

    const { public_key } = await this.api.getVapidPublicKey();
    const existing = await reg.pushManager.getSubscription();
    const subscription =
      existing ??
      (await reg.pushManager.subscribe({
        userVisibleOnly: true,
        applicationServerKey: urlBase64ToUint8Array(public_key),
      }));

    const payload = serializePushSubscription(subscription, this.userAgent);
    await this.api.subscribeWebPush(payload);
    return payload;
  }

  async unsubscribe(): Promise<boolean> {
    const existing = await this.getCurrentSubscription();
    if (!existing) {
      return false;
    }

    const endpoint = existing.endpoint;
    await existing.unsubscribe();
    try {
      await this.api.unsubscribeWebPush(endpoint);
    } catch {
      // Even if server record was already cleaned up (410), local subscription is removed.
    }
    return true;
  }
}
