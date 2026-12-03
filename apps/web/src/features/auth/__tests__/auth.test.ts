import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fetchViaTauriHttpProxy } from '../../../lib/engine/tauri-http-proxy';
import { SyncHttpTransport, SyncNetworkError } from '../../../lib/sync/transport';
import {
  AccountSettingsSection,
  AuthApiClient,
  AuthScreen,
  AuthStore,
  FirstRunWelcomeModal,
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
  it('keeps sign-in available and closes signup when discovery omits signup_policy', async () => {
    const fetchMock = vi.fn(async () =>
      jsonResponse({ password: true, oidc: false, passkeys: false }),
    );
    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');

    render(AuthScreen, { props: { store, initialTab: 'signup' } });

    expect(await screen.findByTestId('auth-server-status')).toHaveTextContent('Signup: closed');
    expect(screen.queryByTestId('auth-tab-signup')).not.toBeInTheDocument();
    expect(screen.getByTestId('auth-submit-btn')).toHaveTextContent('Sign In');
  });

  it('shows invite-only signup with a required token for a complete discovery response', async () => {
    const fetchMock = vi.fn(async () => jsonResponse(makeProviders({ signup_policy: 'invite_only' })));
    const store = new AuthStore(fetchMock as typeof fetch);
    store.reset('https://tasks.example.com');

    render(AuthScreen, { props: { store } });

    expect(await screen.findByTestId('auth-server-status')).toHaveTextContent('Signup: invite only');
    await fireEvent.click(screen.getByTestId('auth-tab-signup'));
    expect(screen.getByTestId('auth-invite-token')).toBeRequired();
  });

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

function createMemoryStorage(): Storage {
  const data = new Map<string, string>();
  return {
    get length() {
      return data.size;
    },
    clear() {
      data.clear();
    },
    getItem(key: string) {
      return data.has(key) ? (data.get(key) ?? null) : null;
    },
    key(index: number) {
      return Array.from(data.keys())[index] ?? null;
    },
    removeItem(key: string) {
      data.delete(key);
    },
    setItem(key: string, value: string) {
      data.set(key, String(value));
    },
  };
}

describe('AuthStore m51 UX enhancements', () => {
  const originalLocalStorageDesc = Object.getOwnPropertyDescriptor(window, 'localStorage');

  beforeEach(() => {
    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      value: createMemoryStorage(),
    });
  });

  afterEach(() => {
    if (originalLocalStorageDesc) {
      Object.defineProperty(window, 'localStorage', originalLocalStorageDesc);
    }
    vi.restoreAllMocks();
  });

  it('preserves auth-expired state and serverUrl on 401 instead of flipping to local-only', async () => {
    const user = makeUser();
    let authed = true;
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/login')) {
        return jsonResponse({ user, expires_at_ms: Date.now() + 60_000 });
      }
      if (url.endsWith('/api/v1/auth/me')) {
        if (authed) return jsonResponse(user);
        return jsonResponse({ code: 'unauthorized', message: 'Session expired' }, 401);
      }
      return jsonResponse({}, 404);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.setServerUrl('https://sync.example.com');
    await store.login({ email: 'alice@example.com', password: 'secret' });
    expect(store.mode).toBe('authenticated');

    // Simulate expired session cookie -> 401
    authed = false;
    const profile = await store.checkSession();
    expect(profile).toBeNull();
    expect(store.mode).toBe('auth-expired');
    expect(store.isAuthExpired).toBe(true);
    expect(store.sessionExpired).toBe(true);
    expect(store.isLocalOnly).toBe(false);
    expect(store.serverUrl).toBe('https://sync.example.com');
    expect(window.localStorage.getItem('opending-auth-mode')).toBe('auth-expired');

    // Restoring session on reload still sees auth-expired and tries checkSession
    const reloaded = new AuthStore(fetchMock as typeof fetch);
    await reloaded.restoreSessionIfPreviouslySignedIn();
    expect(reloaded.mode).toBe('auth-expired');
    expect(reloaded.serverUrl).toBe('https://sync.example.com');

    // Explicit continueLocalOnly transitions to local-only
    store.continueLocalOnly();
    expect(store.mode).toBe('local-only');
    expect(store.isLocalOnly).toBe(true);
    expect(store.isAuthExpired).toBe(false);
    expect(window.localStorage.getItem('opending-auth-mode')).toBe('local-only');
  });

  it('ignores stale discoverProviders responses when serverUrl changes mid-flight', async () => {
    const slowResolvers: Array<(res: Response) => void> = [];
    const fetchMock = vi.fn((input: RequestInfo | URL) => {
      const url = String(input);
      if (url.startsWith('https://slow.example.com')) {
        return new Promise<Response>((resolve) => {
          slowResolvers.push(resolve);
        });
      }
      if (url.startsWith('https://fast.example.com')) {
        return Promise.resolve(
          jsonResponse(
            makeProviders({
              oidc: { enabled: true, provider: 'fast', display_name: 'Fast SSO' },
            }),
          ),
        );
      }
      return Promise.resolve(jsonResponse({}, 404));
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.setServerUrl('https://slow.example.com');
    const slowPromise = store.discoverProviders();

    store.setServerUrl('https://fast.example.com');
    const fastResult = await store.discoverProviders();
    expect(fastResult?.oidc.display_name).toBe('Fast SSO');

    // Now resolve the stale slow request — it must NOT clobber the newer providers
    slowResolvers[0]?.(
      jsonResponse(
        makeProviders({
          oidc: { enabled: true, provider: 'stale', display_name: 'Stale SSO' },
        }),
      ),
    );
    await slowPromise;
    expect(store.providers?.oidc.display_name).toBe('Fast SSO');
  });

  it('persists first-run completion helper cleanly', () => {
    window.localStorage.clear();
    const store = new AuthStore();
    expect(store.hasCompletedFirstRun).toBe(false);

    store.dismissFirstRun();
    expect(store.hasCompletedFirstRun).toBe(true);
    expect(window.localStorage.getItem('opending-first-run-completed')).toBe('1');

    const freshStore = new AuthStore();
    expect(freshStore.hasCompletedFirstRun).toBe(true);

    freshStore.resetFirstRun();
    expect(freshStore.hasCompletedFirstRun).toBe(false);
  });

  it('signs in with WebAuthn passkey and handles NotAllowedError cancellation cleanly', async () => {
    const user = makeUser({ passkey_count: 2 });
    const enc = new TextEncoder();
    const rawIdBytes = new Uint8Array([1, 2, 3, 4]);
    const clientDataBytes = enc.encode('{"type":"webauthn.get"}');
    const authDataBytes = new Uint8Array([9, 8, 7]);
    const sigBytes = new Uint8Array([4, 5, 6]);

    let finishPayload: Record<string, unknown> | null = null;
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/passkeys/login/start')) {
        return jsonResponse({
          challenge_id: 'chg-1',
          challenge: 'AQIDBA',
          rp_id: 'tasks.example.com',
          allow_credentials: ['AQIDBA'],
        });
      }
      if (url.endsWith('/api/v1/auth/passkeys/login/finish')) {
        finishPayload = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
        return jsonResponse({ user, expires_at_ms: Date.now() + 3_600_000 });
      }
      return jsonResponse({}, 404);
    });

    const getMock = vi.fn().mockResolvedValue({
      id: 'AQIDBA',
      rawId: rawIdBytes.buffer,
      response: {
        clientDataJSON: clientDataBytes.buffer,
        authenticatorData: authDataBytes.buffer,
        signature: sigBytes.buffer,
      },
    });

    const prevCreds = navigator.credentials;
    Object.defineProperty(navigator, 'credentials', {
      configurable: true,
      value: { get: getMock },
    });

    try {
      const store = new AuthStore(fetchMock as typeof fetch);
      store.reset('https://tasks.example.com');
      const result = await store.loginPasskey('alice@example.com');
      expect(result.email).toBe('alice@example.com');
      expect(store.isAuthenticated).toBe(true);
      expect(getMock).toHaveBeenCalledTimes(1);
      expect(finishPayload).toMatchObject({
        challenge_id: 'chg-1',
        credential_id: 'AQIDBA',
      });

      // Cancellation via NotAllowedError yields friendly error
      const cancelErr = new Error('User canceled');
      cancelErr.name = 'NotAllowedError';
      getMock.mockRejectedValueOnce(cancelErr);
      await expect(store.loginPasskey()).rejects.toThrow('canceled or timed out');
      expect(store.error).toContain('canceled or timed out');
    } finally {
      Object.defineProperty(navigator, 'credentials', {
        configurable: true,
        value: prevCreds,
      });
    }
  });

  it('recovers from auth-expired via both password login() and loginPasskey()', async () => {
    const user = makeUser({ passkey_count: 1 });
    const enc = new TextEncoder();
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/login')) {
        return jsonResponse({ user, expires_at_ms: Date.now() + 3_600_000 });
      }
      if (url.endsWith('/api/v1/auth/passkeys/login/start')) {
        return jsonResponse({
          challenge_id: 'chg-recover',
          challenge: 'AQIDBA',
          rp_id: 'sync.example.com',
          allow_credentials: [],
        });
      }
      if (url.endsWith('/api/v1/auth/passkeys/login/finish')) {
        return jsonResponse({ user, expires_at_ms: Date.now() + 3_600_000 });
      }
      return jsonResponse({}, 404);
    });

    const prevCreds = navigator.credentials;
    Object.defineProperty(navigator, 'credentials', {
      configurable: true,
      value: {
        get: vi.fn().mockResolvedValue({
          id: 'cred-recover',
          rawId: new Uint8Array([1, 2, 3, 4]).buffer,
          response: {
            clientDataJSON: enc.encode('{"type":"webauthn.get"}').buffer,
            authenticatorData: new Uint8Array([5, 6]).buffer,
            signature: new Uint8Array([7, 8]).buffer,
          },
        }),
      },
    });

    try {
      const store = new AuthStore(fetchMock as typeof fetch);
      store.setServerUrl('https://sync.example.com');
      store.markSessionExpired('Session expired');
      expect(store.mode).toBe('auth-expired');
      expect(store.isAuthExpired).toBe(true);

      store.openAuthSheet('signin');
      expect(store.authSheetOpen).toBe(true);
      expect(store.authSheetReason).toBe('auth-expired');

      // Recover via password login
      const outcome = await store.login({ email: 'alice@example.com', password: 'secret' });
      expect(outcome.status).toBe('authenticated');
      expect(store.mode).toBe('authenticated');
      expect(store.isAuthExpired).toBe(false);
      expect(store.authSheetOpen).toBe(false);
      expect(store.authSheetReason).toBe('default');
      expect(window.localStorage.getItem('opending-auth-mode')).toBe('authenticated');

      // Expire again and recover via Passkey login
      store.markSessionExpired('Token expired');
      store.openAuthSheet('signin');
      expect(store.authSheetReason).toBe('auth-expired');

      const recovered = await store.loginPasskey();
      expect(recovered.id).toBe(user.id);
      expect(store.mode).toBe('authenticated');
      expect(store.isAuthExpired).toBe(false);
      expect(store.authSheetOpen).toBe(false);
      expect(store.authSheetReason).toBe('default');
      expect(window.localStorage.getItem('opending-auth-mode')).toBe('authenticated');
    } finally {
      Object.defineProperty(navigator, 'credentials', {
        configurable: true,
        value: prevCreds,
      });
    }
  });
});

describe('AuthScreen m51 smart URL, passkey, visibility toggle & expired banner', () => {
  const originalLocalStorageDesc = Object.getOwnPropertyDescriptor(window, 'localStorage');

  beforeEach(() => {
    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      value: createMemoryStorage(),
    });
  });

  afterEach(() => {
    cleanup();
    if (originalLocalStorageDesc) {
      Object.defineProperty(window, 'localStorage', originalLocalStorageDesc);
    }
    vi.restoreAllMocks();
  });

  it('collapses known server URL behind Change server toggle, auto-discovers on edit, and toggles password visibility', async () => {
    const requestedUrls: string[] = [];
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      requestedUrls.push(url);
      if (url.startsWith('https://new.example.com/api/v1/auth/providers')) {
        return jsonResponse(
          makeProviders({
            oidc: { enabled: true, provider: 'corp', display_name: 'Corp SSO' },
          }),
        );
      }
      return jsonResponse(makeProviders());
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.setServerUrl('https://remembered.example.com');

    render(AuthScreen, { props: { store, reason: 'auth-expired' } });

    // Auth-expired banner visible
    expect(screen.getByTestId('auth-expired-banner')).toHaveTextContent('session expired');

    // Collapsed server URL display shown; explicit URL input hidden until toggled
    expect(screen.getByTestId('auth-server-compact')).toBeInTheDocument();
    expect(screen.getByTestId('auth-server-display')).toHaveTextContent(
      'https://remembered.example.com',
    );
    expect(screen.queryByTestId('auth-server-url')).not.toBeInTheDocument();

    // Password input starts masked with proper autocomplete and toggles cleanly
    const pwInput = screen.getByTestId('auth-password') as HTMLInputElement;
    expect(pwInput.type).toBe('password');
    expect(pwInput.getAttribute('autocomplete')).toBe('current-password');
    expect(screen.getByTestId('auth-email').getAttribute('autocomplete')).toBe('username');

    await fireEvent.click(screen.getByTestId('auth-password-toggle'));
    expect(pwInput.type).toBe('text');
    await fireEvent.click(screen.getByTestId('auth-password-toggle'));
    expect(pwInput.type).toBe('password');

    // Switch to signup tab -> proper email/new-password autocomplete
    await fireEvent.click(screen.getByTestId('auth-tab-signup'));
    expect(screen.getByTestId('auth-email').getAttribute('autocomplete')).toBe('email');
    expect(screen.getByTestId('auth-password').getAttribute('autocomplete')).toBe('new-password');

    // Expand server URL editor and change server -> auto-discovers without manual Check button
    await fireEvent.click(screen.getByTestId('auth-change-server'));
    const serverInput = screen.getByTestId('auth-server-url');
    await fireEvent.input(serverInput, { target: { value: 'https://new.example.com' } });
    await fireEvent.blur(serverInput);

    await waitFor(() => {
      expect(screen.getByTestId('auth-oidc-btn')).toHaveTextContent('Continue with Corp SSO');
    });
    expect(requestedUrls).toContain('https://new.example.com/api/v1/auth/providers');
  });

  it('wires Sign in with Passkey button when WebAuthn and server support passkeys, and hides when disabled', async () => {
    const user = makeUser();
    const enc = new TextEncoder();
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse(makeProviders({ passkeys: { enabled: true } }));
      }
      if (url.endsWith('/api/v1/auth/passkeys/login/start')) {
        return jsonResponse({
          challenge_id: 'chg-ui',
          challenge: 'AQIDBA',
          rp_id: 'tasks.example.com',
          allow_credentials: [],
        });
      }
      if (url.endsWith('/api/v1/auth/passkeys/login/finish')) {
        return jsonResponse({ user, expires_at_ms: Date.now() + 3_600_000 });
      }
      return jsonResponse({}, 404);
    });

    const prevCreds = navigator.credentials;
    Object.defineProperty(navigator, 'credentials', {
      configurable: true,
      value: {
        get: vi.fn().mockResolvedValue({
          id: 'cred-1',
          rawId: new Uint8Array([1, 2, 3]).buffer,
          response: {
            clientDataJSON: enc.encode('{}').buffer,
            authenticatorData: new Uint8Array([1]).buffer,
            signature: new Uint8Array([2]).buffer,
          },
        }),
      },
    });

    try {
      const store = new AuthStore(fetchMock as typeof fetch);
      store.reset('https://tasks.example.com');
      const onAuthenticated = vi.fn();

      render(AuthScreen, { props: { store, onAuthenticated } });

      const passkeyBtn = await screen.findByTestId('auth-passkey-btn');
      expect(passkeyBtn).toHaveTextContent('Sign in with Passkey');
      await fireEvent.click(passkeyBtn);

      await waitFor(() => {
        expect(onAuthenticated).toHaveBeenCalledWith(user);
        expect(store.isAuthenticated).toBe(true);
      });

      cleanup();

      // Hidden when server explicitly advertises passkeys: { enabled: false }
      const disabledFetch = vi.fn(async () =>
        jsonResponse(makeProviders({ passkeys: { enabled: false } })),
      );
      const disabledStore = new AuthStore(disabledFetch as typeof fetch);
      disabledStore.reset('https://tasks.example.com');
      render(AuthScreen, { props: { store: disabledStore } });

      await screen.findByTestId('auth-server-status');
      expect(screen.queryByTestId('auth-passkey-btn')).not.toBeInTheDocument();
    } finally {
      Object.defineProperty(navigator, 'credentials', {
        configurable: true,
        value: prevCreds,
      });
    }
  });

  it('recovers from discoverProviders failure via Retry button to Connected state', async () => {
    let attempts = 0;
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/providers')) {
        attempts += 1;
        if (attempts === 1) {
          throw new TypeError('Failed to fetch');
        }
        return jsonResponse(makeProviders({ signup_policy: 'open' }));
      }
      return jsonResponse({}, 404);
    });

    const store = new AuthStore(fetchMock as typeof fetch);
    store.setServerUrl('https://flaky.example.com');

    render(AuthScreen, { props: { store } });

    expect(await screen.findByTestId('auth-server-unreachable')).toHaveTextContent(
      'Failed to fetch',
    );
    const retryBtn = screen.getByTestId('auth-retry-server');
    expect(retryBtn).toBeInTheDocument();

    await fireEvent.click(retryBtn);

    expect(await screen.findByTestId('auth-server-status')).toHaveTextContent('Connected');
    expect(screen.queryByTestId('auth-server-unreachable')).not.toBeInTheDocument();
    expect(attempts).toBe(2);
  });

  it('expands Server URL input immediately on Desktop tauri://localhost when no URL is remembered', async () => {
    const originalLocationDesc = Object.getOwnPropertyDescriptor(window, 'location');
    const fetchMock = vi.fn(async () => jsonResponse(makeProviders()));

    Object.defineProperty(window, 'location', {
      configurable: true,
      value: { origin: 'tauri://localhost', href: 'tauri://localhost/' },
    });

    try {
      window.localStorage.clear();
      const store = new AuthStore(fetchMock as typeof fetch);
      expect(store.hasAutoDetectedServerUrl).toBe(false);
      expect(store.hasRememberedServerUrl).toBe(false);
      expect(store.hasKnownServerUrl).toBe(false);

      render(AuthScreen, { props: { store } });

      expect(screen.getByTestId('auth-server-url')).toBeInTheDocument();
      expect(screen.queryByTestId('auth-server-compact')).not.toBeInTheDocument();
    } finally {
      if (originalLocationDesc) {
        Object.defineProperty(window, 'location', originalLocationDesc);
      }
    }
  });
});

describe('FirstRunWelcomeModal', () => {
  afterEach(() => {
    cleanup();
  });

  it('renders Sign in to server and Continue locally actions and handles Escape dismiss', async () => {
    const onSignIn = vi.fn();
    const onContinueLocally = vi.fn();

    render(FirstRunWelcomeModal, {
      props: { open: true, onSignIn, onContinueLocally },
    });

    expect(screen.getByTestId('first-run-welcome-modal')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('first-run-sign-in'));
    expect(onSignIn).toHaveBeenCalledTimes(1);

    cleanup();

    render(FirstRunWelcomeModal, {
      props: { open: true, onSignIn, onContinueLocally },
    });
    await fireEvent.click(screen.getByTestId('first-run-continue-local'));
    expect(onContinueLocally).toHaveBeenCalledTimes(1);

    cleanup();

    const onEscLocal = vi.fn();
    render(FirstRunWelcomeModal, {
      props: { open: true, onSignIn, onContinueLocally: onEscLocal },
    });
    await fireEvent.keyDown(window, { key: 'Escape' });
    expect(onEscLocal).toHaveBeenCalledTimes(1);
  });

  it('leaves startup and pointer focus alone, and only cycles while inside the foreground card', async () => {
    const workspace = document.body.appendChild(document.createElement('button'));
    workspace.focus();
    try {
      render(FirstRunWelcomeModal, {
        props: { open: true, onSignIn: vi.fn(), onContinueLocally: vi.fn() },
      });
      expect(workspace).toHaveFocus();
      expect(await fireEvent.keyDown(workspace, { key: 'Tab' })).toBe(true);

      const dismiss = screen.getByTestId('first-run-dismiss');
      const continueLocal = screen.getByTestId('first-run-continue-local');
      dismiss.focus();
      await fireEvent.keyDown(dismiss, { key: 'Tab', shiftKey: true });
      expect(continueLocal).toHaveFocus();
      await fireEvent.keyDown(continueLocal, { key: 'Tab' });
      expect(dismiss).toHaveFocus();

      for (const testId of ['mobile-lists-drawer', 'inline-task-editor', 'task-editor-card']) {
        const foreground = document.body.appendChild(document.createElement('div'));
        foreground.dataset.testid = testId;
        try {
          expect(await fireEvent.keyDown(dismiss, { key: 'Tab', shiftKey: true })).toBe(true);
          expect(await fireEvent.keyDown(dismiss, { key: 'Escape' })).toBe(true);
        } finally {
          foreground.remove();
        }
      }

      workspace.focus();
      expect(workspace).toHaveFocus();
      continueLocal.focus();
      await fireEvent.keyDown(continueLocal, { key: 'Escape' });
      expect(workspace).toHaveFocus();
    } finally {
      workspace.remove();
    }
  });

  it('does not render when closed', () => {
    render(FirstRunWelcomeModal, {
      props: { open: false, onSignIn: vi.fn(), onContinueLocally: vi.fn() },
    });
    expect(screen.queryByTestId('first-run-welcome-modal')).not.toBeInTheDocument();
  });
});
