import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { mountOptionsController } from '../options/controller';
import { mountPopupController } from '../popup/controller';
import { DEFAULT_SETTINGS, resetMemorySettingsForTests } from '../lib/storage';

const __dirname = dirname(fileURLToPath(import.meta.url));
const CLIPPER_ROOT = resolve(__dirname, '../..');

function loadBodyHtml(filename: string): string {
  const html = readFileSync(resolve(CLIPPER_ROOT, filename), 'utf8');
  const match = /<body[^>]*>([\s\S]*?)<\/body>/i.exec(html);
  return match ? match[1] : html;
}

describe('Popup and Options UI controllers (XSS-safe DOM)', () => {
  beforeEach(() => {
    document.body.textContent = '';
    resetMemorySettingsForTests();
  });

  it('auto-populates popup from active tab and renders untrusted page text safely without HTML injection', async () => {
    document.body.innerHTML = loadBodyHtml('popup.html');

    const maliciousTitle = '<img src=x onerror=alert(1)> tomorrow #<script>x</script> #safe';
    const fetchSpy = vi.fn(async () => new Response(JSON.stringify({ id: 't1' }), { status: 201 }));
    const closeSpy = vi.fn();

    await mountPopupController(document, {
      loadSettings: async () => ({
        ...DEFAULT_SETTINGS,
        serverUrl: 'https://tasks.example.com',
        pat: 'od_pat_test',
      }),
      getActiveTabContext: async () => ({
        title: maliciousTitle,
        url: 'https://example.com/news?id=5&utm_source=rss&fbclid=bad#lead',
        selection: '<b>Quoted highlight</b>',
      }),
      ensureOriginPermission: async () => true,
      fetchImpl: fetchSpy,
      closePopup: closeSpy,
      now: () => new Date(2026, 10, 28, 12, 0, 0),
    });

    const titleEl = document.querySelector<HTMLInputElement>('#clip-title')!;
    const notesEl = document.querySelector<HTMLTextAreaElement>('#clip-notes')!;
    const urlEl = document.querySelector<HTMLDivElement>('#url-preview')!;
    const strippedEl = document.querySelector<HTMLSpanElement>('#stripped-badge')!;

    expect(titleEl.value).toBe(maliciousTitle);
    expect(notesEl.value).toBe('<b>Quoted highlight</b>');
    expect(urlEl.textContent).toBe('https://example.com/news?id=5#lead');
    expect(strippedEl.hidden).toBe(false);
    expect(strippedEl.textContent).toBe('2 trackers stripped');

    // Verify zero XSS injection inside token strip or DOM
    expect(document.querySelectorAll('img')).toHaveLength(0);
    const chips = Array.from(document.querySelectorAll('.token-chip')).map((el) => el.textContent);
    expect(chips).toContain('Tomorrow (2026-11-29)');
    expect(chips).toContain('#safe');

    // Submit form -> calls POST /api/v1/inbox/capture
    document.querySelector<HTMLFormElement>('#clip-form')!.dispatchEvent(
      new Event('submit', { bubbles: true, cancelable: true }),
    );
    await vi.waitFor(() => {
      expect(fetchSpy).toHaveBeenCalledTimes(1);
      expect(closeSpy).toHaveBeenCalledTimes(1);
    });
  });

  it('hands off to opending://add when Desktop HUD mode is active', async () => {
    document.body.innerHTML = loadBodyHtml('popup.html');
    const deepLinkSpy = vi.fn();

    await mountPopupController(document, {
      loadSettings: async () => ({
        ...DEFAULT_SETTINGS,
        deliveryMode: 'desktop',
      }),
      getActiveTabContext: async () => ({
        title: 'Offline clip tonight #notes',
        url: 'https://example.org/doc?utm_campaign=launch#intro',
        selection: 'Key paragraph',
      }),
      openDesktopDeepLink: deepLinkSpy,
      now: () => new Date(2026, 10, 28, 12, 0, 0),
    });

    document.querySelector<HTMLFormElement>('#clip-form')!.dispatchEvent(
      new Event('submit', { bubbles: true, cancelable: true }),
    );

    expect(deepLinkSpy).toHaveBeenCalledTimes(1);
    const url = deepLinkSpy.mock.calls[0][0] as string;
    expect(url.startsWith('opending://add?')).toBe(true);
    expect(url).toContain('title=Offline%20clip');
    expect(url).toContain('when=tonight');
    expect(url).toContain('tags=notes');
  });

  it('validates Server URL, tests connection, and persists settings in Options', async () => {
    document.body.innerHTML = loadBodyHtml('options.html');
    const savedCalls: unknown[] = [];

    const fetchSpy = vi.fn(async () =>
      new Response(JSON.stringify({ display_name: 'Ada', scopes: ['capture_inbox'] }), {
        status: 200,
      }),
    );

    await mountOptionsController(document, {
      loadSettings: async () => ({ ...DEFAULT_SETTINGS }),
      saveSettings: async (next) => {
        savedCalls.push(next);
        return next;
      },
      ensureOriginPermission: async () => true,
      fetchImpl: fetchSpy,
    });

    const serverInput = document.querySelector<HTMLInputElement>('#server-url')!;
    const patInput = document.querySelector<HTMLInputElement>('#pat-input')!;
    const testBtn = document.querySelector<HTMLButtonElement>('#test-connection-btn')!;
    const statusEl = document.querySelector<HTMLDivElement>('#options-status')!;

    serverInput.value = 'https://opending.internal/';
    patInput.value = 'od_pat_valid_inbox';

    testBtn.click();
    await vi.waitFor(() => {
      expect(statusEl.dataset.tone).toBe('success');
      expect(statusEl.textContent).toContain('Connected as Ada');
    });

    document.querySelector<HTMLFormElement>('#options-form')!.dispatchEvent(
      new Event('submit', { bubbles: true, cancelable: true }),
    );
    await vi.waitFor(() => {
      expect(savedCalls).toHaveLength(1);
      expect(statusEl.textContent).toBe('Settings saved.');
    });
  });
});
