import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AuthStore } from '../../auth/authStore.svelte';
import type { UserProfileResponse } from '../../auth/types';
import EmailSettings, { type EmailInboxView } from '../EmailSettings.svelte';
import emailSettingsSource from '../EmailSettings.svelte?raw';

function makeUser(): UserProfileResponse {
  return {
    id: 'user-email-1',
    email: 'ada@example.com',
    username: 'ada',
    display_name: 'Ada Lovelace',
    role: 'member',
    scopes: ['read', 'write_tasks', 'sync'],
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

function makeInboxView(overrides: Partial<EmailInboxView> = {}): EmailInboxView {
  return {
    id: 'inbox-uuid-1',
    label: 'Default Email-to-Inbox',
    target_project_id: null,
    enabled: true,
    masked_slug_preview: 'od_eml_abcd••••wxyz',
    webhook_url_preview: 'https://tasks.example.com/api/v1/inbound/email/od_eml_abcd••••wxyz',
    has_webhook_secret: false,
    sender_allowlist: ['boss@acme.com'],
    strip_reply_forward_prefixes: true,
    parse_capture_tokens: true,
    imap: null,
    created_at: 1_700_000_000_000,
    updated_at: 1_700_000_000_000,
    ...overrides,
  };
}

describe('EmailSettings', () => {
  afterEach(() => {
    cleanup();
  });

  it('disables controls when unauthenticated and renders a valid Cloudflare Email Worker snippet', () => {
    const store = new AuthStore();
    store.reset('https://tasks.example.com/');

    render(EmailSettings, { props: { store } });

    expect(screen.getByTestId('email-auth-hint')).toBeInTheDocument();
    expect(screen.getByTestId('email-rotate-btn')).toBeDisabled();
    expect(screen.getByTestId('email-save-settings-btn')).toBeDisabled();

    const snippet = screen.getByTestId('email-cf-snippet').textContent ?? '';
    expect(snippet).toContain('async email(message, env, ctx)');
    expect(snippet).toContain('https://tasks.example.com/api/v1/inbound/email/od_eml_');
    expect(snippet).toContain('new Response(message.raw).text()');
  });

  it('loads masked webhook preview, rotates secret address once, and updates Cloudflare snippet', async () => {
    const initialInbox = makeInboxView();
    const rotatedInbox = makeInboxView({
      masked_slug_preview: 'od_eml_NEW1••••9999',
      webhook_url_preview: 'https://tasks.example.com/api/v1/inbound/email/od_eml_NEW1••••9999',
      has_webhook_secret: true,
    });

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();
      if (url.endsWith('/api/v1/integrations/email') && method === 'GET') {
        return jsonResponse({
          inbox: initialInbox,
          public_url: 'https://tasks.example.com',
        });
      }
      if (url.endsWith('/api/v1/integrations/email/rotate') && method === 'POST') {
        return jsonResponse({
          inbox: rotatedInbox,
          secret_slug: 'od_eml_NEW1_ONCE_SECRET_SLUG_9999',
          webhook_url:
            'https://tasks.example.com/api/v1/inbound/email/od_eml_NEW1_ONCE_SECRET_SLUG_9999',
          webhook_secret: 'od_whsec_ONCE_HMAC_SECRET',
        });
      }
      return jsonResponse({}, 404);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');
    store.mode = 'authenticated';
    store.user = makeUser();

    render(EmailSettings, { props: { store, fetchImpl: fetchMock as typeof fetch } });

    expect(await screen.findByTestId('email-masked-url')).toHaveTextContent(
      'od_eml_abcd••••wxyz',
    );

    await fireEvent.click(screen.getByTestId('email-rotate-hmac-toggle'));
    await fireEvent.click(screen.getByTestId('email-rotate-btn'));

    expect(await screen.findByTestId('email-revealed-url')).toHaveTextContent(
      'https://tasks.example.com/api/v1/inbound/email/od_eml_NEW1_ONCE_SECRET_SLUG_9999',
    );
    expect(screen.getByTestId('email-revealed-secret')).toHaveTextContent(
      'od_whsec_ONCE_HMAC_SECRET',
    );

    // Cloudflare snippet embeds the newly rotated URL while revealed.
    expect(screen.getByTestId('email-cf-snippet')).toHaveTextContent(
      'od_eml_NEW1_ONCE_SECRET_SLUG_9999',
    );

    // Dismissing wipes the 1-time secret URL and HMAC secret from DOM.
    await fireEvent.click(screen.getByTestId('email-dismiss-reveal-btn'));
    await waitFor(() => {
      expect(screen.queryByTestId('email-revealed-box')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('email-cf-snippet')).not.toHaveTextContent(
      'od_eml_NEW1_ONCE_SECRET_SLUG_9999',
    );
  });

  it('submits sender allowlist and IMAP TLS configuration and clears plaintext password after save', async () => {
    const putPayloads: Array<Record<string, unknown>> = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();
      if (url.endsWith('/api/v1/integrations/email') && method === 'GET') {
        return jsonResponse({
          inbox: makeInboxView(),
          public_url: 'https://tasks.example.com',
        });
      }
      if (url.endsWith('/api/v1/integrations/email/settings') && method === 'PUT') {
        const body = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
        putPayloads.push(body);
        return jsonResponse(
          makeInboxView({
            sender_allowlist: ['boss@acme.com', '@trusted.dev'],
            imap: {
              enabled: true,
              host: 'imap.fastmail.com',
              port: 993,
              username: 'ada@fastmail.com',
              has_password: true,
              folder: 'INBOX',
              archive_folder: 'Archive/OpenDing',
              plus_address_filter: '+opending',
              poll_interval_secs: 45,
              use_idle: true,
            },
          }),
        );
      }
      return jsonResponse({}, 404);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');
    store.mode = 'authenticated';
    store.user = makeUser();

    render(EmailSettings, { props: { store, fetchImpl: fetchMock as typeof fetch } });
    await screen.findByTestId('email-masked-url');

    await fireEvent.input(screen.getByTestId('email-allowlist-input'), {
      target: { value: 'boss@acme.com\n@trusted.dev' },
    });
    await fireEvent.click(screen.getByTestId('email-imap-enabled'));
    await fireEvent.input(screen.getByTestId('email-imap-host'), {
      target: { value: 'imap.fastmail.com' },
    });
    await fireEvent.input(screen.getByTestId('email-imap-username'), {
      target: { value: 'ada@fastmail.com' },
    });
    await fireEvent.input(screen.getByTestId('email-imap-password'), {
      target: { value: 'app-pw-never-persisted-plain' },
    });
    await fireEvent.input(screen.getByTestId('email-imap-archive-folder'), {
      target: { value: 'Archive/OpenDing' },
    });
    await fireEvent.input(screen.getByTestId('email-imap-plus-filter'), {
      target: { value: '+opending' },
    });
    await fireEvent.input(screen.getByTestId('email-imap-poll-interval'), {
      target: { value: '45' },
    });

    await fireEvent.click(screen.getByTestId('email-save-settings-btn'));

    await waitFor(() => {
      expect(putPayloads).toHaveLength(1);
    });
    expect(putPayloads[0]!.sender_allowlist).toEqual(['boss@acme.com', '@trusted.dev']);
    expect(putPayloads[0]!.imap).toMatchObject({
      enabled: true,
      host: 'imap.fastmail.com',
      port: 993,
      username: 'ada@fastmail.com',
      password: 'app-pw-never-persisted-plain',
      archive_folder: 'Archive/OpenDing',
      plus_address_filter: '+opending',
      poll_interval_secs: 45,
    });

    // After save: password input is cleared and "Stored (encrypted)" pill is visible.
    expect(await screen.findByTestId('email-imap-password-stored')).toBeInTheDocument();
    expect((screen.getByTestId('email-imap-password') as HTMLInputElement).value).toBe('');
  });

  it('contains zero {@html} directives in EmailSettings.svelte', () => {
    expect(emailSettingsSource).not.toContain('{@html');
  });
});
