import { normalizeServerUrl, type FetchLike } from '../auth/api';
import type {
  CreateNotificationChannelRequest,
  DeleteChannelResponse,
  DismissReminderResponse,
  ListChannelsResponse,
  NotificationChannelSummary,
  PushSubscriptionPayload,
  SnoozePreset,
  SnoozeReminderResponse,
  SubscribeWebPushResponse,
  TestNotificationResponse,
  UnsubscribeWebPushResponse,
  VapidPublicKeyResponse,
} from './types';

export class PushApiError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = 'PushApiError';
    this.status = status;
    this.code = code;
  }
}

export interface PushNotificationsApiOptions {
  getBaseUrl: () => string;
  fetchImpl?: FetchLike;
}

async function parseApiError(response: Response): Promise<PushApiError> {
  const fallbackCode = `http_${response.status}`;
  const fallbackMessage = response.statusText || `Request failed (${response.status})`;
  try {
    const body = (await response.json()) as {
      code?: string;
      message?: string;
      error?: { code?: string; message?: string };
    };
    const code = body.code ?? body.error?.code ?? fallbackCode;
    const message = body.message ?? body.error?.message ?? fallbackMessage;
    return new PushApiError(response.status, code, message);
  } catch {
    return new PushApiError(response.status, fallbackCode, fallbackMessage);
  }
}

export class PushNotificationsApiClient {
  private readonly getBaseUrl: () => string;
  private readonly fetchImpl: FetchLike;

  constructor(options: PushNotificationsApiOptions) {
    this.getBaseUrl = options.getBaseUrl;
    this.fetchImpl = options.fetchImpl ?? ((input, init) => globalThis.fetch(input, init));
  }

  private buildUrl(path: string): string {
    return `${normalizeServerUrl(this.getBaseUrl())}${path}`;
  }

  private async requestJson<T>(path: string, init: RequestInit = {}): Promise<T> {
    const headers = new Headers(init.headers);
    if (init.body !== undefined && !headers.has('Content-Type')) {
      headers.set('Content-Type', 'application/json');
    }
    headers.set('Accept', 'application/json');

    let response: Response;
    try {
      response = await this.fetchImpl(this.buildUrl(path), {
        ...init,
        credentials: 'include',
        headers,
      });
    } catch (err) {
      const msg = err instanceof Error ? err.message : 'Unable to reach notification server';
      throw new PushApiError(0, 'network_error', msg);
    }

    if (!response.ok) {
      throw await parseApiError(response);
    }

    if (response.status === 204) {
      return undefined as T;
    }

    const text = await response.text();
    if (!text) {
      return undefined as T;
    }
    return JSON.parse(text) as T;
  }

  getVapidPublicKey(): Promise<VapidPublicKeyResponse> {
    return this.requestJson<VapidPublicKeyResponse>('/api/v1/notifications/vapid-public-key', {
      method: 'GET',
    });
  }

  subscribeWebPush(payload: PushSubscriptionPayload): Promise<SubscribeWebPushResponse> {
    return this.requestJson<SubscribeWebPushResponse>('/api/v1/notifications/web-push/subscribe', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  }

  unsubscribeWebPush(endpoint: string): Promise<UnsubscribeWebPushResponse> {
    return this.requestJson<UnsubscribeWebPushResponse>(
      '/api/v1/notifications/web-push/subscribe',
      {
        method: 'DELETE',
        body: JSON.stringify({ endpoint }),
      },
    );
  }

  listChannels(): Promise<ListChannelsResponse> {
    return this.requestJson<ListChannelsResponse>('/api/v1/notifications/channels', {
      method: 'GET',
    });
  }

  createChannel(req: CreateNotificationChannelRequest): Promise<NotificationChannelSummary> {
    return this.requestJson<NotificationChannelSummary>('/api/v1/notifications/channels', {
      method: 'POST',
      body: JSON.stringify(req),
    });
  }

  deleteChannel(channelId: string): Promise<DeleteChannelResponse> {
    return this.requestJson<DeleteChannelResponse>(
      `/api/v1/notifications/channels/${encodeURIComponent(channelId)}`,
      {
        method: 'DELETE',
      },
    );
  }

  sendTestNotification(options?: {
    channel_id?: string;
    title?: string;
    body?: string;
  }): Promise<TestNotificationResponse> {
    return this.requestJson<TestNotificationResponse>('/api/v1/notifications/test', {
      method: 'POST',
      body: JSON.stringify(options ?? {}),
    });
  }

  snoozeReminder(
    reminderId: string,
    preset: SnoozePreset,
    timezone?: string,
  ): Promise<SnoozeReminderResponse> {
    return this.requestJson<SnoozeReminderResponse>(
      `/api/v1/notifications/reminders/${encodeURIComponent(reminderId)}/snooze`,
      {
        method: 'POST',
        body: JSON.stringify({ preset, timezone }),
      },
    );
  }

  dismissReminder(reminderId: string): Promise<DismissReminderResponse> {
    return this.requestJson<DismissReminderResponse>(
      `/api/v1/notifications/reminders/${encodeURIComponent(reminderId)}/dismiss`,
      {
        method: 'POST',
      },
    );
  }
}
