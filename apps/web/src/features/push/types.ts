export type NotificationChannelKind = 'ntfy' | 'gotify' | 'apprise';

export interface VapidPublicKeyResponse {
  public_key: string;
  subject: string;
}

export interface WebPushKeys {
  p256dh: string;
  auth: string;
}

export interface PushSubscriptionPayload {
  endpoint: string;
  keys: WebPushKeys;
  user_agent?: string;
}

export interface SubscribeWebPushResponse {
  id: string;
  endpoint: string;
  created_at: number;
}

export interface UnsubscribeWebPushResponse {
  removed: boolean;
}

export interface NotificationChannelSummary {
  id: string;
  kind: NotificationChannelKind;
  name: string;
  url: string;
  has_auth_token: boolean;
  priority: number | null;
  enabled: boolean;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface ListChannelsResponse {
  channels: NotificationChannelSummary[];
}

export interface CreateNotificationChannelRequest {
  kind: NotificationChannelKind;
  name: string;
  url: string;
  auth_token?: string | null;
  priority?: number | null;
  enabled?: boolean;
}

export interface DeleteChannelResponse {
  deleted: boolean;
}

export interface WebPushDeliveryResult {
  subscription_id: string;
  endpoint: string;
  ok: boolean;
  status_code: number | null;
  removed_expired: boolean;
  error: string | null;
}

export interface ExternalChannelResult {
  channel_id: string;
  kind: NotificationChannelKind;
  name: string;
  ok: boolean;
  status_code: number | null;
  attempts: number;
  error: string | null;
}

export interface TestNotificationResponse {
  ws_receivers: number;
  web_push: WebPushDeliveryResult[];
  channels: ExternalChannelResult[];
}

export type SnoozePreset = '15m' | '1h' | '3h' | 'tomorrow_09_00';

export interface SnoozeReminderResponse {
  reminder_id: string;
  task_id: string;
  status: 'snoozed';
  until_utc_ms: number;
  latest_seq: number;
  cleared_ws_receivers: number;
}

export interface DismissReminderResponse {
  reminder_id: string;
  task_id: string;
  status: 'dismissed';
  dismissed_at_ms: number;
  latest_seq: number;
  cleared_ws_receivers: number;
}

export const CHANNEL_KIND_META: Record<
  NotificationChannelKind,
  { label: string; placeholderUrl: string; tokenLabel: string; priorityHint: string }
> = {
  ntfy: {
    label: 'ntfy',
    placeholderUrl: 'https://ntfy.sh/my-opending-topic',
    tokenLabel: 'Bearer / Access Token (optional)',
    priorityHint: '1 (min) to 5 (urgent), default 3',
  },
  gotify: {
    label: 'Gotify',
    placeholderUrl: 'https://gotify.example.com',
    tokenLabel: 'App Token (X-Gotify-Key)',
    priorityHint: '0 to 10, default 5',
  },
  apprise: {
    label: 'Apprise',
    placeholderUrl: 'https://apprise.example.com/notify/opending',
    tokenLabel: 'Bearer Token (optional)',
    priorityHint: 'Optional priority metadata',
  },
};
