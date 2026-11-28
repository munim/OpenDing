import { describe, expect, it, vi } from 'vitest';
import {
  buildDesktopDeepLink,
  buildInboxCaptureRequest,
  submitInboxCapture,
  testServerConnection,
} from '../lib/delivery';

describe('POST /api/v1/inbox/capture formatting & delivery', () => {
  const refDate = new Date(2026, 10, 28, 9, 0, 0);

  it('builds request with Authorization Bearer PAT and sanitized payload', () => {
    const built = buildInboxCaptureRequest(
      {
        serverUrl: 'https://tasks.example.com/',
        pat: 'od_pat_capture_only_123',
        stripTracking: true,
      },
      {
        rawTitle: 'Read RFC 9110 tomorrow #http ~20m @backend !2026-12-05',
        notes: 'Section 15 describes status codes.\r\n\r\n\r\nKeep handy.',
        sourceUrl: 'https://httpwg.org/specs/rfc9110.html?utm_source=hn&v=1#status.403',
        referenceDate: refDate,
      },
    );

    expect(built.ok).toBe(true);
    if (!built.ok) return;

    expect(built.request.url).toBe('https://tasks.example.com/api/v1/inbox/capture');
    expect(built.request.headers).toEqual({
      'Content-Type': 'application/json',
      Accept: 'application/json',
      Authorization: 'Bearer od_pat_capture_only_123',
    });
    expect(built.request.payload).toEqual({
      title: 'Read RFC 9110',
      notes: 'Section 15 describes status codes.\n\nKeep handy.',
      source_url: 'https://httpwg.org/specs/rfc9110.html?v=1#status.403',
      when: '2026-11-29',
      deadline: '2026-12-05',
      tags: ['http'],
      project: 'backend',
      estimate_minutes: 20,
      source: 'web-clipper',
    });
  });

  it('handles 201 success, 401 auth error, 403 scope error, and offline network failure gracefully', async () => {
    const settings = {
      serverUrl: 'https://tasks.example.com',
      pat: 'od_pat_secret',
      stripTracking: true,
    };
    const draft = {
      rawTitle: 'Clip item',
      notes: '',
      sourceUrl: 'https://example.com',
      referenceDate: refDate,
    };

    const okFetch = vi.fn(async () =>
      new Response(JSON.stringify({ id: 'task_123' }), { status: 201 }),
    );
    const okRes = await submitInboxCapture(settings, draft, okFetch);
    expect(okRes).toEqual({
      ok: true,
      status: 201,
      taskId: 'task_123',
      message: 'Saved to Inbox.',
    });

    const unauthFetch = vi.fn(async () => new Response('', { status: 401 }));
    const unauthRes = await submitInboxCapture(settings, draft, unauthFetch);
    expect(unauthRes.ok).toBe(false);
    if (!unauthRes.ok) {
      expect(unauthRes.kind).toBe('auth');
      expect(unauthRes.status).toBe(401);
    }

    const forbiddenFetch = vi.fn(async () =>
      new Response(JSON.stringify({ message: 'missing capture_inbox scope' }), { status: 403 }),
    );
    const forbiddenRes = await submitInboxCapture(settings, draft, forbiddenFetch);
    expect(forbiddenRes.ok).toBe(false);
    if (!forbiddenRes.ok) {
      expect(forbiddenRes.kind).toBe('forbidden');
      expect(forbiddenRes.message).toContain('capture_inbox');
    }

    const offlineFetch = vi.fn(async () => {
      throw new TypeError('Failed to fetch');
    });
    const offlineRes = await submitInboxCapture(settings, draft, offlineFetch);
    expect(offlineRes.ok).toBe(false);
    if (!offlineRes.ok) {
      expect(offlineRes.kind).toBe('network');
      expect(offlineRes.message).toContain('Desktop handoff');
    }
  });

  it('tests server connection using /api/v1/auth/me without requiring admin scopes', async () => {
    const okFetch = vi.fn(async (url: string, init?: RequestInit) => {
      expect(url).toBe('http://localhost:8080/api/v1/auth/me');
      expect((init?.headers as Record<string, string>).Authorization).toBe(
        'Bearer od_pat_inbox_only',
      );
      return new Response(
        JSON.stringify({ username: 'alice', scopes: ['capture_inbox'] }),
        { status: 200 },
      );
    });

    const okRes = await testServerConnection(
      'http://localhost:8080/',
      'od_pat_inbox_only',
      okFetch,
    );
    expect(okRes.ok).toBe(true);
    if (okRes.ok) {
      expect(okRes.userLabel).toBe('alice');
      expect(okRes.scopes).toEqual(['capture_inbox']);
    }

    const readOnlyFetch = vi.fn(async () =>
      new Response(JSON.stringify({ username: 'bob', scopes: ['read'] }), { status: 200 }),
    );
    const readOnlyRes = await testServerConnection(
      'http://localhost:8080',
      'od_pat_read_only',
      readOnlyFetch,
    );
    expect(readOnlyRes.ok).toBe(false);
    if (!readOnlyRes.ok) {
      expect(readOnlyRes.kind).toBe('forbidden');
      expect(readOnlyRes.message).toContain('capture_inbox');
    }
  });
});

describe('opending://add desktop deep-link builder', () => {
  const refDate = new Date(2026, 10, 28, 9, 0, 0);

  it('percent-encodes title, notes, sanitized url, when, tags, deadline, project, and estimate', () => {
    const link = buildDesktopDeepLink({
      rawTitle: 'Check Q&A + docs tonight #work #web ~15m @ops !2026-12-01',
      notes: 'Line 1 & Line 2 = 100%',
      sourceUrl: 'https://example.com/a?utm_source=mail&id=9#top',
      stripTracking: true,
      referenceDate: refDate,
    });

    expect(link.startsWith('opending://add?')).toBe(true);
    expect(link).toContain('title=Check%20Q%26A%20%2B%20docs');
    expect(link).toContain('notes=Line%201%20%26%20Line%202%20%3D%20100%25');
    expect(link).toContain(
      `url=${encodeURIComponent('https://example.com/a?id=9#top')}`,
    );
    expect(link).toContain('when=tonight');
    expect(link).toContain('tags=work%2Cweb');
    expect(link).toContain('deadline=2026-12-01');
    expect(link).toContain('project=ops');
    expect(link).toContain('estimate=15m');
  });

  it('omits rejected non-http(s) URLs from desktop handoff deep links', () => {
    const link = buildDesktopDeepLink({
      rawTitle: 'Quick thought',
      notes: '',
      sourceUrl: 'chrome://extensions',
      referenceDate: refDate,
    });

    expect(link).toBe('opending://add?title=Quick%20thought');
  });
});
