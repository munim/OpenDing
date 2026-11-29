import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { fetchViaTauriHttpProxy } from '../../../lib/engine/tauri-http-proxy';
import { SyncHttpTransport, SyncNetworkError } from '../../../lib/sync/transport';
import {
  AccountSettingsSection,
  AuthApiClient,
  AuthScreen,
  AuthStore,
  PatManagerSection,
  type AuthProvidersResponse,
  type PersonalTokenSummary,
  type UserProfileResponse,
} from '..';

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

function makeUser(overrides: Partial<UserProfileResponse> = {}): UserProfileResponse {
  return {
    id: '11111111-1111-1111-1111-111111111111',
    email: 'alice@example.com',
    username: 'alice',
    display_name: 'Alice',
    role: 'admin',
    scopes: ['read', 'write_tasks', 'sync', 'admin'],
    actor_type: 'human',
    forbid_hard_delete: false,
    totp_enabled: false,
    passkey_count: 1,
    ...overrides,
  };
}

function makeProviders(overrides: Partial<AuthProvidersResponse> = {}): AuthProvidersResponse {
  return {
    local: { enabled: true },
    signup_policy: 'open',
    bootstrap_required: false,
    oidc: { enabled: false },
    ...overrides,
  };
}

afterEach(() => {
  cleanup();
});

describe('AuthScreen', () => {
  it('discovers OIDC provider dynamically and triggers SSO authorization URL', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse(
          makeProviders({
            oidc: { enabled: true, provider: 'authentik', display_name: 'Authentik SSO' },
          }),
        );
      }
      if (url.endsWith('/api/v1/auth/oidc/login?format=json')) {
        return jsonResponse({
          authorization_url: 'https://sso.example.com/authorize?state=abc',
          state: 'abc',
        });
      }
      return jsonResponse({ code: 'not_found', message: 'not found' }, 404);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');
    const onOidcRedirect = vi.fn();

    render(AuthScreen, { props: { store, onOidcRedirect } });

    const oidcBtn = await screen.findByTestId('auth-oidc-btn');
    expect(oidcBtn).toHaveTextContent('Continue with Authentik SSO');

    await fireEvent.click(oidcBtn);
    await waitFor(() => {
      expect(onOidcRedirect).toHaveBeenCalledWith('https://sso.example.com/authorize?state=abc');
    });
  });

  it('rejects unsafe javascript: OIDC redirect URLs and shows an error', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse(
          makeProviders({
            oidc: { enabled: true, provider: 'evil', display_name: 'Unsafe SSO' },
          }),
        );
      }
      if (url.endsWith('/api/v1/auth/oidc/login?format=json')) {
        return jsonResponse({
          authorization_url: 'javascript:alert(1)',
          state: 'xss',
        });
      }
      return jsonResponse({ code: 'not_found', message: 'not found' }, 404);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');
    const onOidcRedirect = vi.fn();

    render(AuthScreen, { props: { store, onOidcRedirect } });

    const oidcBtn = await screen.findByTestId('auth-oidc-btn');
    await fireEvent.click(oidcBtn);

    expect(await screen.findByTestId('auth-error')).toHaveTextContent('unsafe OIDC');
    expect(onOidcRedirect).not.toHaveBeenCalled();
  });

  it('handles local login with MFA TOTP prompt and succeeds on code submission', async () => {
    const user = makeUser({ totp_enabled: true });
    let loginAttempts = 0;

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse(makeProviders());
      }
      if (url.endsWith('/api/v1/auth/login')) {
        loginAttempts += 1;
        const body = JSON.parse(String(init?.body ?? '{}')) as {
          email: string;
          password: string;
          totp_code?: string;
        };
        if (!body.totp_code) {
          return jsonResponse(
            { code: 'mfa_required', message: 'TOTP or recovery code is required' },
            401,
          );
        }
        expect(body.totp_code).toBe('654321');
        return jsonResponse({ user, expires_at_ms: Date.now() + 3_600_000 });
      }
      return jsonResponse({ code: 'not_found', message: 'not found' }, 404);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');
    const onAuthenticated = vi.fn();

    render(AuthScreen, { props: { store, onAuthenticated } });

    await fireEvent.input(screen.getByTestId('auth-email'), {
      target: { value: 'alice@example.com' },
    });
    await fireEvent.input(screen.getByTestId('auth-password'), {
      target: { value: 'correct-horse-battery-staple' },
    });
    await fireEvent.click(screen.getByTestId('auth-submit-btn'));

    // MFA box appears after mfa_required error
    const mfaInput = await screen.findByTestId('auth-mfa-code');
    expect(loginAttempts).toBe(1);

    await fireEvent.input(mfaInput, { target: { value: '654321' } });
    await fireEvent.click(screen.getByTestId('auth-submit-btn'));

    await waitFor(() => {
      expect(onAuthenticated).toHaveBeenCalledWith(user);
      expect(store.isAuthenticated).toBe(true);
      expect(store.user?.email).toBe('alice@example.com');
    });
  });

  it('supports continuing offline in local-only mode', async () => {
    const fetchMock = vi.fn(async () => jsonResponse(makeProviders()));
    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');
    const onContinueOffline = vi.fn();

    render(AuthScreen, { props: { store, onContinueOffline } });

    await fireEvent.click(screen.getByTestId('auth-continue-offline'));
    expect(store.mode).toBe('local-only');
    expect(store.isLocalOnly).toBe(true);
    expect(onContinueOffline).toHaveBeenCalledTimes(1);
  });
});

describe('AccountSettingsSection', () => {
  it('supports TOTP setup + verification and sign-out with local cache wipe toggle', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/totp/setup')) {
        return jsonResponse({
          secret: 'JBSWY3DPEHPK3PXP',
          otpauth_uri: 'otpauth://totp/OpenDing:alice@example.com?secret=JBSWY3DPEHPK3PXP',
          recovery_codes: ['AAAA-1111', 'BBBB-2222'],
        });
      }
      if (url.endsWith('/api/v1/auth/totp/verify')) {
        return jsonResponse({ verified: true, enabled: true, remaining_recovery_codes: 2 });
      }
      if (url.endsWith('/api/v1/auth/logout')) {
        return new Response(null, { status: 204 });
      }
      return jsonResponse({}, 200);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');
    store.mode = 'authenticated';
    store.user = makeUser({ totp_enabled: false });
    const onWipeLocalCache = vi.fn();

    render(AccountSettingsSection, { props: { store, onWipeLocalCache } });

    expect(screen.getByTestId('account-status-badge')).toHaveTextContent('Signed in');
    expect(screen.getByTestId('account-display-name')).toHaveTextContent('Alice');

    // TOTP enrollment flow
    await fireEvent.click(screen.getByTestId('totp-setup-btn'));
    expect(await screen.findByTestId('totp-otpauth-uri')).toHaveTextContent('otpauth://totp/');
    expect(screen.getByTestId('totp-recovery-codes')).toHaveTextContent('AAAA-1111');

    await fireEvent.input(screen.getByTestId('totp-verify-input'), {
      target: { value: '123456' },
    });
    await fireEvent.click(screen.getByTestId('totp-verify-submit'));

    await waitFor(() => {
      expect(screen.getByTestId('totp-enabled-badge')).toHaveTextContent('Enabled');
    });

    // Sign out with wipe toggle checked
    await fireEvent.click(screen.getByTestId('signout-wipe-toggle'));
    await fireEvent.click(screen.getByTestId('account-signout-btn'));

    await waitFor(() => {
      expect(store.isLocalOnly).toBe(true);
      expect(onWipeLocalCache).toHaveBeenCalledTimes(1);
    });
  });
});

describe('PatManagerSection', () => {
  it('shows MCP hard-delete guard note, 1-time plaintext copy box cleared on dismiss, and immediate revoke', async () => {
    const existing: PersonalTokenSummary = {
      id: 'tok-existing',
      name: 'CLI Backup',
      token_prefix: 'od_pat_abc123',
      scopes: ['read'],
      expires_at: null,
      last_used_at: null,
      created_at: 1_700_000_000_000,
    };

    const createdSummary: PersonalTokenSummary = {
      id: 'tok-new',
      name: 'Claude MCP',
      token_prefix: 'od_pat_mcp999',
      scopes: ['read', 'mcp'],
      expires_at: null,
      last_used_at: null,
      created_at: 1_700_000_001_000,
    };

    const revokedIds: string[] = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();
      if (url.endsWith('/api/v1/tokens') && method === 'GET') {
        return jsonResponse({ items: [existing] });
      }
      if (url.endsWith('/api/v1/tokens') && method === 'POST') {
        return jsonResponse(
          {
            token: 'od_pat_mcp999_SECRET_PLAINTEXT_ONCE',
            summary: createdSummary,
          },
          201,
        );
      }
      if (url.includes('/api/v1/tokens/') && method === 'DELETE') {
        revokedIds.push(url.split('/').pop() ?? '');
        return new Response(null, { status: 204 });
      }
      return jsonResponse({}, 404);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');
    store.mode = 'authenticated';
    store.user = makeUser();

    render(PatManagerSection, { props: { store } });

    expect(await screen.findByTestId('pat-item-tok-existing')).toBeInTheDocument();

    // Checking MCP reveals hard-delete guard warning
    expect(screen.queryByTestId('pat-mcp-guard-note')).not.toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('pat-scope-mcp'));
    expect(screen.getByTestId('pat-mcp-guard-note')).toHaveTextContent('forbid_hard_delete: true');

    // Create PAT -> shows 1-time plaintext secret
    await fireEvent.input(screen.getByTestId('pat-name-input'), {
      target: { value: 'Claude MCP' },
    });
    await fireEvent.click(screen.getByTestId('pat-create-btn'));

    const secretEl = await screen.findByTestId('pat-plaintext-value');
    expect(secretEl).toHaveTextContent('od_pat_mcp999_SECRET_PLAINTEXT_ONCE');
    expect(screen.getByTestId('pat-once-warning')).toHaveTextContent('never be shown again');

    // Plaintext is NEVER stored in localStorage or store.tokens
    expect(JSON.stringify(store.tokens)).not.toContain('SECRET_PLAINTEXT_ONCE');
    expect(JSON.stringify(window.localStorage)).not.toContain('SECRET_PLAINTEXT_ONCE');

    // Dismissing clears plaintext permanently
    await fireEvent.click(screen.getByTestId('pat-dismiss-btn'));
    expect(screen.queryByTestId('pat-plaintext-box')).not.toBeInTheDocument();

    // Revoke immediately deletes token and removes from UI
    await fireEvent.click(screen.getByTestId('pat-revoke-tok-new'));
    await waitFor(() => {
      expect(revokedIds).toContain('tok-new');
      expect(screen.queryByTestId('pat-item-tok-new')).not.toBeInTheDocument();
    });
  });

  it('allows creating a new server account directly from local-only mode', async () => {
    const newUser = makeUser({ email: 'newuser@example.com', username: 'newuser', display_name: 'New User' });
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse(makeProviders({ signup_policy: 'open', bootstrap_required: true }));
      }
      if (url.endsWith('/api/v1/auth/register') && init?.method === 'POST') {
        const body = JSON.parse(String(init.body)) as { email: string; password: string };
        expect(body.email).toBe('newuser@example.com');
        expect(body.password).toBe('SuperSecret123!');
        return jsonResponse({ user: newUser, expires_at_ms: Date.now() + 3_600_000 }, 201);
      }
      return jsonResponse({ code: 'not_found', message: 'not found' }, 404);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('http://127.0.0.1:8080');
    const onOpenAuth = vi.fn((tab?: 'signin' | 'signup') => store.openAuthSheet(tab));

    render(AccountSettingsSection, { props: { store, onOpenAuth } });
    expect(screen.getByTestId('account-status-badge')).toHaveTextContent('Local-only');

    await fireEvent.click(screen.getByTestId('account-signup-btn'));
    expect(onOpenAuth).toHaveBeenCalledWith('signup');
    expect(store.authSheetOpen).toBe(true);
    expect(store.authSheetInitialTab).toBe('signup');

    cleanup();

    const onAuthenticated = vi.fn();
    render(AuthScreen, { props: { store, onAuthenticated } });

    await waitFor(() => {
      expect(screen.getByTestId('auth-tab-signup')).toHaveAttribute('aria-selected', 'true');
    });

    await fireEvent.input(screen.getByTestId('auth-email'), {
      target: { value: 'newuser@example.com' },
    });
    await fireEvent.input(screen.getByTestId('auth-password'), {
      target: { value: 'SuperSecret123!' },
    });
    await fireEvent.click(screen.getByTestId('auth-submit-btn'));

    await waitFor(() => {
      expect(onAuthenticated).toHaveBeenCalledWith(newUser);
      expect(store.isAuthenticated).toBe(true);
    });
  });

  it('surfaces clean server-not-running message and handles non-JSON HTML responses gracefully', async () => {
    const htmlFetch = vi.fn(
      async () =>
        new Response('<!doctype html><html></html>', {
          status: 200,
          headers: { 'Content-Type': 'text/html' },
        }),
    );
    const htmlStore = new AuthStore(htmlFetch as typeof fetch);
    htmlStore.reset('http://localhost:5173');
    const providers = await htmlStore.discoverProviders();
    expect(providers).toBeNull();
    expect(htmlStore.providersError).toContain('did not return a valid OpenDing API response');

    const proxyErrorFetch = vi.fn(async () =>
      jsonResponse(
        {
          code: 'server_unreachable',
          message:
            'OpenDing server is not running at http://127.0.0.1:8080. Start it with `cargo run -p opending-server` or enter your running OpenDing server URL.',
        },
        502,
      ),
    );
    const proxyStore = new AuthStore(proxyErrorFetch as typeof fetch);
    proxyStore.reset('http://localhost:5173');
    render(AuthScreen, { props: { store: proxyStore } });

    const warning = await screen.findByTestId('auth-server-unreachable');
    expect(warning).toHaveTextContent('OpenDing server is not running at http://127.0.0.1:8080');
  });

  it('surfaces invalid API response errors directly on AuthScreen', async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      new Response('<!doctype html><html><body>SPA</body></html>', {
        status: 200,
        headers: { 'Content-Type': 'text/html' },
      }),
    );
    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('http://localhost:5173');

    render(AuthScreen, { props: { store } });
    const warning = await screen.findByTestId('auth-server-unreachable');
    expect(warning).toHaveTextContent('did not return a valid OpenDing API response');
  });

  it('handles 204 null-body status and invalid statuses cleanly through Tauri HTTP proxy', async () => {
    const invoke = vi
      .fn()
      .mockResolvedValueOnce({ status: 204, status_text: 'No Content', body: '' })
      .mockResolvedValueOnce({ status: 200, status_text: 'OK', body: '{"latest_seq":3,"ops":[]}' })
      .mockResolvedValueOnce({ status: 0, status_text: 'Connection failed', body: '' });

    const win = window as unknown as {
      __TAURI_INTERNALS__?: { invoke?: typeof invoke };
    };
    const prev = win.__TAURI_INTERNALS__;
    win.__TAURI_INTERNALS__ = { invoke };

    try {
      const api = new AuthApiClient({ getBaseUrl: () => 'http://127.0.0.1:8080' });
      await expect(api.logout()).resolves.toBeUndefined();

      const transport = new SyncHttpTransport();
      const pulled = await transport.pullOps({ baseUrl: 'http://127.0.0.1:8080' }, 0, 50);
      expect(pulled).toEqual({ latest_seq: 3, ops: [] });

      await expect(
        transport.pullOps({ baseUrl: 'http://127.0.0.1:8080' }, 0, 50),
      ).rejects.toBeInstanceOf(SyncNetworkError);

      // Direct null-body Response check for 204
      invoke.mockResolvedValueOnce({ status: 204, status_text: 'No Content', body: '' });
      const res204 = await fetchViaTauriHttpProxy('http://127.0.0.1:8080/api/v1/auth/logout', {
        method: 'POST',
        headers: { 'X-Custom': '1' },
      });
      expect(res204?.status).toBe(204);
      expect(invoke).toHaveBeenLastCalledWith('auth_http_request', {
        payload: expect.objectContaining({
          method: 'POST',
          url: 'http://127.0.0.1:8080/api/v1/auth/logout',
          headers: expect.objectContaining({ 'x-custom': '1' }),
        }),
      });
    } finally {
      if (prev === undefined) {
        delete win.__TAURI_INTERNALS__;
      } else {
        win.__TAURI_INTERNALS__ = prev;
      }
    }
  });
});
