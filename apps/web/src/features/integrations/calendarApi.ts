import { normalizeServerUrl, type FetchLike } from '../auth/api';
import { offsetIsoDate, type CalendarEvent } from '../views/model';

export type InboundFeedKind = 'ics' | 'caldav';
export type OutboundFeedScope = 'scheduled_and_deadlines' | 'deadlines_only';

export const CALENDAR_COLOR_PRESETS: readonly string[] = [
  '#3b82f6',
  '#10b981',
  '#f59e0b',
  '#ef4444',
  '#8b5cf6',
  '#ec4899',
  '#06b6d4',
  '#64748b',
];

export const CALENDAR_UPDATED_EVENT = 'opending:calendar-updated';

export interface InboundFeedSummary {
  id: string;
  name: string;
  kind: InboundFeedKind;
  url: string;
  color: string;
  enabled: boolean;
  caldav_username: string | null;
  has_credentials: boolean;
  etag: string | null;
  last_synced_at: number | null;
  last_error: string | null;
  created_at: number;
  updated_at: number;
}

export interface CreateInboundFeedRequest {
  name: string;
  kind: InboundFeedKind;
  url: string;
  color?: string;
  enabled?: boolean;
  caldav_username?: string;
  caldav_password?: string;
}

export interface UpdateInboundFeedRequest {
  name?: string;
  enabled?: boolean;
  color?: string;
  caldav_username?: string;
  caldav_password?: string;
}

export interface RefreshFeedResponse {
  feed: InboundFeedSummary;
  status: 'updated' | 'not_modified';
  event_count: number;
  truncated: boolean;
}

export interface OutboundFeedStatus {
  configured: boolean;
  enabled: boolean;
  scope: OutboundFeedScope;
  include_notes: boolean;
  feed_url: string | null;
  updated_at: number | null;
}

export interface RotateOutboundResponse {
  configured: boolean;
  enabled: boolean;
  scope: OutboundFeedScope;
  include_notes: boolean;
  token: string;
  feed_url: string;
  updated_at: number;
}

export interface UpdateOutboundRequest {
  enabled?: boolean;
  scope?: OutboundFeedScope;
  include_notes?: boolean;
}

export interface CachedServerCalendarEvent {
  id: string;
  feed_id: string;
  uid: string;
  title: string;
  start_date: string;
  end_date: string;
  start_at_ms: number;
  end_at_ms: number;
  start_time_local: string | null;
  end_time_local: string | null;
  all_day: boolean;
  timezone: string | null;
  location: string | null;
  status: string | null;
  calendar_name: string;
  color: string;
}

export interface CalendarEventsApiResponse {
  from: string;
  to: string;
  events: CachedServerCalendarEvent[];
}

export class CalendarApiError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = 'CalendarApiError';
    this.status = status;
    this.code = code;
  }
}

export interface CalendarApiClientOptions {
  getBaseUrl: () => string;
  fetchImpl?: FetchLike;
}

async function parseCalendarApiError(response: Response): Promise<CalendarApiError> {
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
    return new CalendarApiError(response.status, code, message);
  } catch {
    return new CalendarApiError(response.status, fallbackCode, fallbackMessage);
  }
}

export class CalendarApiClient {
  private readonly getBaseUrl: () => string;
  private readonly fetchImpl: FetchLike;

  constructor(options: CalendarApiClientOptions) {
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
      const msg = err instanceof Error ? err.message : 'Unable to reach calendar server';
      throw new CalendarApiError(0, 'network_error', msg);
    }

    if (!response.ok) {
      throw await parseCalendarApiError(response);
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

  async listFeeds(): Promise<InboundFeedSummary[]> {
    const res = await this.requestJson<{ feeds: InboundFeedSummary[] }>('/api/v1/calendar/feeds', {
      method: 'GET',
    });
    return res.feeds ?? [];
  }

  async createFeed(payload: CreateInboundFeedRequest): Promise<InboundFeedSummary> {
    const res = await this.requestJson<{ feed: InboundFeedSummary }>('/api/v1/calendar/feeds', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
    return res.feed;
  }

  async updateFeed(id: string, payload: UpdateInboundFeedRequest): Promise<InboundFeedSummary> {
    const res = await this.requestJson<{ feed: InboundFeedSummary }>(
      `/api/v1/calendar/feeds/${encodeURIComponent(id)}`,
      {
        method: 'PATCH',
        body: JSON.stringify(payload),
      },
    );
    return res.feed;
  }

  async deleteFeed(id: string): Promise<boolean> {
    const res = await this.requestJson<{ deleted: boolean }>(
      `/api/v1/calendar/feeds/${encodeURIComponent(id)}`,
      {
        method: 'DELETE',
      },
    );
    return Boolean(res.deleted);
  }

  refreshFeed(id: string): Promise<RefreshFeedResponse> {
    return this.requestJson<RefreshFeedResponse>(
      `/api/v1/calendar/feeds/${encodeURIComponent(id)}/refresh`,
      {
        method: 'POST',
      },
    );
  }

  getOutboundStatus(): Promise<OutboundFeedStatus> {
    return this.requestJson<OutboundFeedStatus>('/api/v1/calendar/outbound', {
      method: 'GET',
    });
  }

  rotateOutboundToken(): Promise<RotateOutboundResponse> {
    return this.requestJson<RotateOutboundResponse>('/api/v1/calendar/outbound/rotate', {
      method: 'POST',
    });
  }

  updateOutbound(payload: UpdateOutboundRequest): Promise<OutboundFeedStatus> {
    return this.requestJson<OutboundFeedStatus>('/api/v1/calendar/outbound', {
      method: 'PATCH',
      body: JSON.stringify(payload),
    });
  }

  listEvents(fromIso: string, toIso: string): Promise<CalendarEventsApiResponse> {
    const params = new URLSearchParams({ from: fromIso, to: toIso });
    return this.requestJson<CalendarEventsApiResponse>(
      `/api/v1/calendar/events?${params.toString()}`,
      { method: 'GET' },
    );
  }
}

/**
 * Maps server-cached read-only calendar events into the `CalendarEvent[]` agenda slot shape
 * consumed by `TodayView` (`dayOffset === 0`) and `UpcomingView` (`dayOffset === 1..7`).
 */
export function mapCachedEventsToAgenda(
  serverEvents: readonly CachedServerCalendarEvent[],
  todayIso: string,
  maxOffset = 7,
): CalendarEvent[] {
  const dayIsos: string[] = [];
  for (let offset = 0; offset <= maxOffset; offset += 1) {
    dayIsos.push(offsetIsoDate(todayIso, offset));
  }

  const out: CalendarEvent[] = [];
  for (const ev of serverEvents) {
    for (let offset = 0; offset <= maxOffset; offset += 1) {
      const iso = dayIsos[offset]!;
      if (ev.start_date <= iso && ev.end_date >= iso) {
        const isStartDay = ev.start_date === iso;
        const timeLabel = ev.all_day
          ? 'All day'
          : isStartDay
            ? (ev.start_time_local ?? '')
            : 'All day';
        out.push({
          id: `${ev.id}:${offset}`,
          dayOffset: offset,
          time: timeLabel,
          title: ev.title,
          calendar: ev.calendar_name,
        });
      }
    }
  }
  return out;
}

/**
 * Fetches read-only calendar agenda events for Today + next 7 days when signed in.
 * Returns `[]` gracefully in local-only mode or on network errors so existing flows never break.
 */
export async function fetchCalendarAgendaEvents(options: {
  isAuthenticated: boolean;
  serverUrl: string;
  todayIso: string;
  fetchImpl?: FetchLike;
}): Promise<CalendarEvent[]> {
  if (!options.isAuthenticated || !options.serverUrl.trim()) {
    return [];
  }
  const client = new CalendarApiClient({
    getBaseUrl: () => options.serverUrl,
    fetchImpl: options.fetchImpl,
  });
  const toIso = offsetIsoDate(options.todayIso, 7);
  try {
    const res = await client.listEvents(options.todayIso, toIso);
    return mapCachedEventsToAgenda(res.events ?? [], options.todayIso, 7);
  } catch {
    return [];
  }
}

export function notifyCalendarUpdated(): void {
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(CALENDAR_UPDATED_EVENT));
  }
}
