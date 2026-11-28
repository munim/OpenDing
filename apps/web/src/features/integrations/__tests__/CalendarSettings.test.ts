import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AuthStore } from '../../auth/authStore.svelte';
import type { UserProfileResponse } from '../../auth/types';
import CalendarSettings from '../CalendarSettings.svelte';
import calendarSettingsSource from '../CalendarSettings.svelte?raw';
import {
  fetchCalendarAgendaEvents,
  mapCachedEventsToAgenda,
  type InboundFeedSummary,
  type OutboundFeedStatus,
} from '../calendarApi';

function makeUser(): UserProfileResponse {
  return {
    id: 'user-cal-1',
    email: 'ada@example.com',
    username: 'ada',
    display_name: 'Ada Lovelace',
    role: 'member',
    scopes: ['read', 'capture_inbox', 'write_tasks', 'sync'],
    actor_type: 'human',
    forbid_hard_delete: false,
    totp_enabled: false,
    passkey_count: 0,
  };
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

describe('CalendarSettings', () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it('contains zero {@html} directives', () => {
    expect(calendarSettingsSource).not.toContain('{@html');
  });

  it('shows sign-in hint when unauthenticated without issuing network requests', () => {
    const fetchMock = vi.fn();
    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');

    render(CalendarSettings, {
      props: { store, fetchImpl: fetchMock as typeof fetch },
    });

    expect(screen.getByTestId('calendar-auth-hint')).toBeInTheDocument();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it('supports external ICS/CalDAV feed CRUD, color dot updates, refresh, and removal', async () => {
    const feedsDb: InboundFeedSummary[] = [
      {
        id: 'feed-1',
        name: 'Team Schedule',
        kind: 'ics',
        url: 'https://calendar.example.com/team.ics',
        color: '#3b82f6',
        enabled: true,
        caldav_username: null,
        has_credentials: false,
        etag: '"v1"',
        last_synced_at: 1_743_500_000_000,
        last_error: null,
        created_at: 1_743_400_000_000,
        updated_at: 1_743_500_000_000,
      },
    ];

    const outboundState: OutboundFeedStatus = {
      configured: false,
      enabled: false,
      scope: 'scheduled_and_deadlines',
      include_notes: false,
      feed_url: null,
      updated_at: null,
    };

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();

      if (url.endsWith('/api/v1/calendar/feeds') && method === 'GET') {
        return jsonResponse({ feeds: feedsDb });
      }
      if (url.endsWith('/api/v1/calendar/outbound') && method === 'GET') {
        return jsonResponse(outboundState);
      }
      if (url.endsWith('/api/v1/calendar/feeds') && method === 'POST') {
        const body = JSON.parse(String(init?.body ?? '{}')) as {
          name: string;
          kind: 'ics' | 'caldav';
          url: string;
          color?: string;
          caldav_username?: string;
          caldav_password?: string;
        };
        const created: InboundFeedSummary = {
          id: 'feed-2',
          name: body.name,
          kind: body.kind,
          url: body.url,
          color: body.color ?? '#3b82f6',
          enabled: true,
          caldav_username: body.caldav_username ?? null,
          has_credentials: Boolean(body.caldav_password),
          etag: null,
          last_synced_at: null,
          last_error: null,
          created_at: 1_743_600_000_000,
          updated_at: 1_743_600_000_000,
        };
        feedsDb.push(created);
        return jsonResponse({ feed: created }, 201);
      }
      if (url.endsWith('/api/v1/calendar/feeds/feed-1') && method === 'PATCH') {
        const body = JSON.parse(String(init?.body ?? '{}')) as {
          enabled?: boolean;
          color?: string;
        };
        const target = feedsDb.find((f) => f.id === 'feed-1')!;
        if (body.enabled !== undefined) target.enabled = body.enabled;
        if (body.color !== undefined) target.color = body.color;
        return jsonResponse({ feed: { ...target } });
      }
      if (url.endsWith('/api/v1/calendar/feeds/feed-1/refresh') && method === 'POST') {
        const target = feedsDb.find((f) => f.id === 'feed-1')!;
        target.last_synced_at = 1_743_650_000_000;
        return jsonResponse({
          feed: { ...target },
          status: 'updated',
          event_count: 4,
          truncated: false,
        });
      }
      if (url.endsWith('/api/v1/calendar/feeds/feed-2') && method === 'DELETE') {
        const idx = feedsDb.findIndex((f) => f.id === 'feed-2');
        if (idx >= 0) feedsDb.splice(idx, 1);
        return jsonResponse({ deleted: true });
      }
      return jsonResponse({}, 404);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');
    store.mode = 'authenticated';
    store.user = makeUser();

    render(CalendarSettings, {
      props: { store, fetchImpl: fetchMock as typeof fetch },
    });

    // Existing feed rendered with color dot
    await screen.findByTestId('calendar-feed-feed-1');
    expect(screen.getByTestId('calendar-feed-dot-feed-1')).toHaveStyle({
      backgroundColor: 'rgb(59, 130, 246)',
    });

    // Add a CalDAV feed with custom green color dot
    await fireEvent.click(screen.getByTestId('calendar-kind-caldav'));
    expect(screen.getByTestId('calendar-caldav-fields')).toBeInTheDocument();

    await fireEvent.input(screen.getByTestId('calendar-name-input'), {
      target: { value: 'Fastmail Work' },
    });
    await fireEvent.input(screen.getByTestId('calendar-url-input'), {
      target: { value: 'https://caldav.fastmail.com/dav/calendars/user/ada/work/' },
    });
    await fireEvent.input(screen.getByTestId('calendar-caldav-username'), {
      target: { value: 'ada@fastmail.com' },
    });
    await fireEvent.input(screen.getByTestId('calendar-caldav-password'), {
      target: { value: 'secret-app-pw' },
    });
    await fireEvent.click(screen.getByTestId('calendar-color-10b981'));
    await fireEvent.submit(screen.getByTestId('calendar-add-form'));

    const addedRow = await screen.findByTestId('calendar-feed-feed-2');
    expect(addedRow).toHaveTextContent('Fastmail Work');
    expect(addedRow).toHaveTextContent('CALDAV');
    expect(addedRow).toHaveTextContent('Encrypted Auth');
    // Plaintext password never appears anywhere in DOM
    expect(addedRow.textContent).not.toContain('secret-app-pw');

    // Change color dot on feed-1
    await fireEvent.click(screen.getByTestId('calendar-feed-color-feed-1-ef4444'));
    await waitFor(() => {
      expect(screen.getByTestId('calendar-feed-dot-feed-1')).toHaveStyle({
        backgroundColor: 'rgb(239, 68, 68)',
      });
    });

    // Toggle enabled -> Paused
    await fireEvent.click(screen.getByTestId('calendar-feed-toggle-feed-1'));
    await waitFor(() => {
      expect(screen.getByTestId('calendar-feed-toggle-feed-1')).toHaveTextContent('Paused');
    });

    // Refresh feed-1
    await fireEvent.click(screen.getByTestId('calendar-feed-refresh-feed-1'));

    // Delete feed-2
    await fireEvent.click(screen.getByTestId('calendar-feed-delete-feed-2'));
    await waitFor(() => {
      expect(screen.queryByTestId('calendar-feed-feed-2')).not.toBeInTheDocument();
    });
  });

  it('defaults include_notes to false and supports outbound URL rotate, copy, scope & notes toggles', async () => {
    const clipboardWrite = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText: clipboardWrite },
      configurable: true,
    });

    const outboundState: OutboundFeedStatus = {
      configured: false,
      enabled: false,
      scope: 'scheduled_and_deadlines',
      include_notes: false,
      feed_url: null,
      updated_at: null,
    };
    let rotateCounter = 0;

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();

      if (url.endsWith('/api/v1/calendar/feeds') && method === 'GET') {
        return jsonResponse({ feeds: [] });
      }
      if (url.endsWith('/api/v1/calendar/outbound') && method === 'GET') {
        return jsonResponse(outboundState);
      }
      if (url.endsWith('/api/v1/calendar/outbound/rotate') && method === 'POST') {
        rotateCounter += 1;
        const token = `secret_tok_${rotateCounter}`;
        outboundState.configured = true;
        outboundState.enabled = true;
        outboundState.feed_url = `https://tasks.example.com/api/v1/calendar/feed/${token}.ics`;
        outboundState.updated_at = 1_743_700_000_000 + rotateCounter;
        return jsonResponse({ ...outboundState, token });
      }
      if (url.endsWith('/api/v1/calendar/outbound') && method === 'PATCH') {
        const body = JSON.parse(String(init?.body ?? '{}')) as Partial<OutboundFeedStatus>;
        if (body.scope) outboundState.scope = body.scope;
        if (body.include_notes !== undefined) outboundState.include_notes = body.include_notes;
        return jsonResponse({ ...outboundState });
      }
      return jsonResponse({}, 404);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');
    store.mode = 'authenticated';
    store.user = makeUser();

    render(CalendarSettings, {
      props: { store, fetchImpl: fetchMock as typeof fetch },
    });

    await screen.findByTestId('calendar-outbound-unconfigured');

    // Default include_notes MUST be false and scope MUST be scheduled_and_deadlines
    const notesToggle = screen.getByTestId('calendar-include-notes-toggle') as HTMLInputElement;
    expect(notesToggle.checked).toBe(false);
    expect(screen.getByTestId('calendar-scope-scheduled')).toHaveAttribute('aria-checked', 'true');

    // Generate / Rotate URL
    await fireEvent.click(screen.getByTestId('calendar-outbound-rotate'));
    const urlEl = await screen.findByTestId('calendar-outbound-url');
    expect(urlEl).toHaveTextContent(
      'https://tasks.example.com/api/v1/calendar/feed/secret_tok_1.ics',
    );

    // Copy URL
    await fireEvent.click(screen.getByTestId('calendar-outbound-copy'));
    expect(clipboardWrite).toHaveBeenCalledWith(
      'https://tasks.example.com/api/v1/calendar/feed/secret_tok_1.ics',
    );

    // Rotate again -> produces new URL
    await fireEvent.click(screen.getByTestId('calendar-outbound-rotate'));
    await waitFor(() => {
      expect(screen.getByTestId('calendar-outbound-url')).toHaveTextContent('secret_tok_2.ics');
    });

    // Switch scope to Deadlines only
    await fireEvent.click(screen.getByTestId('calendar-scope-deadlines'));
    await waitFor(() => {
      expect(screen.getByTestId('calendar-scope-deadlines')).toHaveAttribute(
        'aria-checked',
        'true',
      );
    });

    // Toggle include_notes on
    await fireEvent.click(notesToggle);
    await waitFor(() => {
      expect(notesToggle.checked).toBe(true);
    });
  });

  it('maps server events to Today/Upcoming dayOffsets and no-ops cleanly in local-only mode', async () => {
    const fetchMock = vi.fn();
    const localEvents = await fetchCalendarAgendaEvents({
      isAuthenticated: false,
      serverUrl: '',
      todayIso: '2026-04-10',
      fetchImpl: fetchMock as typeof fetch,
    });
    expect(localEvents).toEqual([]);
    expect(fetchMock).not.toHaveBeenCalled();

    const mapped = mapCachedEventsToAgenda(
      [
        {
          id: 'ev-today',
          feed_id: 'f1',
          uid: 'u1',
          title: 'Standup',
          start_date: '2026-04-10',
          end_date: '2026-04-10',
          start_at_ms: 1,
          end_at_ms: 2,
          start_time_local: '09:30',
          end_time_local: '10:00',
          all_day: false,
          timezone: 'America/New_York',
          location: null,
          status: 'CONFIRMED',
          calendar_name: 'Work',
          color: '#3b82f6',
        },
        {
          id: 'ev-multi',
          feed_id: 'f1',
          uid: 'u2',
          title: 'Offsite',
          start_date: '2026-04-11',
          end_date: '2026-04-12',
          start_at_ms: 3,
          end_at_ms: 4,
          start_time_local: null,
          end_time_local: null,
          all_day: true,
          timezone: null,
          location: null,
          status: 'CONFIRMED',
          calendar_name: 'Team',
          color: '#10b981',
        },
      ],
      '2026-04-10',
    );

    expect(mapped).toEqual([
      {
        id: 'ev-today:0',
        dayOffset: 0,
        time: '09:30',
        title: 'Standup',
        calendar: 'Work',
      },
      {
        id: 'ev-multi:1',
        dayOffset: 1,
        time: 'All day',
        title: 'Offsite',
        calendar: 'Team',
      },
      {
        id: 'ev-multi:2',
        dayOffset: 2,
        time: 'All day',
        title: 'Offsite',
        calendar: 'Team',
      },
    ]);
  });
});
