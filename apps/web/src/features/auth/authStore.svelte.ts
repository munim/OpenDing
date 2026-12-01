import {
  AuthApiClient,
  getDefaultServerUrl,
  hasAutoDetectedServerUrl,
  isValidServerUrl,
  normalizeServerUrl,
  type FetchLike,
} from './api';
import {
  AuthApiError,
  type AuthMode,
  type AuthProvidersResponse,
  type CreatedTokenResponse,
  type CreateTokenRequest,
  type LoginRequest,
  type PersonalTokenSummary,
  type RegisterRequest,
  type TotpSetupResponse,
  type TotpVerifyResponse,
  type UserProfileResponse,
} from './types';

const SERVER_URL_KEY = 'opending-server-url';
const AUTH_MODE_KEY = 'opending-auth-mode';
const FIRST_RUN_COMPLETED_KEY = 'opending-first-run-completed';

function hasStoredServerUrl(): boolean {
  if (typeof window === 'undefined') return false;
  try {
    const saved = window.localStorage.getItem(SERVER_URL_KEY);
    return Boolean(saved && isValidServerUrl(saved));
  } catch {
    return false;
  }
}

function readStoredServerUrl(): string {
  if (typeof window === 'undefined') return getDefaultServerUrl();
  try {
    const saved = window.localStorage.getItem(SERVER_URL_KEY);
    if (saved && isValidServerUrl(saved)) {
      return normalizeServerUrl(saved);
    }
  } catch {
    // Ignore restricted storage
  }
  return getDefaultServerUrl();
}

function readStoredAuthMode(): AuthMode {
  if (typeof window === 'undefined') return 'local-only';
  try {
    const saved = window.localStorage.getItem(AUTH_MODE_KEY);
    if (saved === 'authenticated') return 'authenticated';
    if (saved === 'auth-expired') return 'auth-expired';
  } catch {
    // Ignore restricted storage
  }
  return 'local-only';
}

function readStoredFirstRunCompleted(): boolean {
  if (typeof window === 'undefined') return false;
  try {
    if (window.localStorage.getItem(FIRST_RUN_COMPLETED_KEY) === '1') {
      return true;
    }
    const savedMode = window.localStorage.getItem(AUTH_MODE_KEY);
    return savedMode === 'authenticated' || savedMode === 'auth-expired';
  } catch {
    return false;
  }
}

function persistStorage(key: string, value: string): void {
  if (typeof window === 'undefined') return;
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // Ignore restricted storage
  }
}

function removeStorage(key: string): void {
  if (typeof window === 'undefined') return;
  try {
    window.localStorage.removeItem(key);
  } catch {
    // Ignore restricted storage
  }
}

function base64UrlToUint8Array(input: string): Uint8Array {
  const padded = input.replace(/-/g, '+').replace(/_/g, '/');
  const padLen = (4 - (padded.length % 4)) % 4;
  const bin = atob(padded + '='.repeat(padLen));
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) {
    out[i] = bin.charCodeAt(i);
  }
  return out;
}

function arrayBufferToBase64Url(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  let bin = '';
  for (let i = 0; i < bytes.length; i += 1) {
    bin += String.fromCharCode(bytes[i]!);
  }
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function formatPasskeyError(err: unknown, fallback: string): Error {
  if (err instanceof AuthApiError) {
    return err;
  }
  if (err instanceof Error) {
    if (err.name === 'NotAllowedError' || err.name === 'AbortError') {
      return new Error('Passkey sign-in was canceled or timed out.');
    }
    if (err.name === 'SecurityError') {
      return new Error('Passkeys require a trusted HTTPS or localhost origin.');
    }
    return err;
  }
  return new Error(fallback);
}

export type LoginOutcome =
  | { status: 'authenticated'; user: UserProfileResponse }
  | { status: 'mfa_required'; message: string };

export type AuthSheetReason = 'default' | 'auth-expired';

export class AuthStore {
  mode = $state<AuthMode>('local-only');
  serverUrl = $state<string>(readStoredServerUrl());
  hasRememberedServerUrl = $state<boolean>(hasStoredServerUrl());
  hasCompletedFirstRun = $state<boolean>(readStoredFirstRunCompleted());
  user = $state<UserProfileResponse | null>(null);
  expiresAtMs = $state<number | null>(null);
  providers = $state<AuthProvidersResponse | null>(null);
  tokens = $state<PersonalTokenSummary[]>([]);
  loading = $state(false);
  providersLoading = $state(false);
  providersError = $state<string | null>(null);
  tokensLoading = $state(false);
  error = $state<string | null>(null);
  oidcLinkedProvider = $state<string | null>(null);
  authSheetOpen = $state(false);
  authSheetInitialTab = $state<'signin' | 'signup'>('signin');
  authSheetReason = $state<AuthSheetReason>('default');

  private api: AuthApiClient;
  private sessionClearedListeners: Array<() => void> = [];
  private discoverSeq = 0;

  constructor(fetchImpl?: FetchLike) {
    this.api = new AuthApiClient({
      getBaseUrl: () => this.serverUrl,
      fetchImpl,
    });
  }

  static isPasskeySupported(): boolean {
    return (
      typeof navigator !== 'undefined' &&
      Boolean(navigator.credentials) &&
      typeof navigator.credentials.get === 'function'
    );
  }

  onSessionCleared(listener: () => void): () => void {
    this.sessionClearedListeners = [...this.sessionClearedListeners, listener];
    return () => {
      this.sessionClearedListeners = this.sessionClearedListeners.filter((l) => l !== listener);
    };
  }

  private notifySessionCleared(): void {
    for (const listener of this.sessionClearedListeners) {
      listener();
    }
  }

  get isAuthenticated(): boolean {
    return this.mode === 'authenticated' && this.user !== null;
  }

  get isAuthExpired(): boolean {
    return this.mode === 'auth-expired';
  }

  get sessionExpired(): boolean {
    return this.mode === 'auth-expired';
  }

  get isLocalOnly(): boolean {
    return this.mode === 'local-only';
  }

  get hasAutoDetectedServerUrl(): boolean {
    return hasAutoDetectedServerUrl();
  }

  get hasKnownServerUrl(): boolean {
    return this.hasRememberedServerUrl || this.hasAutoDetectedServerUrl;
  }

  configureFetch(fetchImpl?: FetchLike): void {
    this.api = new AuthApiClient({
      getBaseUrl: () => this.serverUrl,
      fetchImpl,
    });
  }

  setServerUrl(url: string): boolean {
    if (!isValidServerUrl(url)) {
      this.error = 'Enter a valid http:// or https:// server URL.';
      return false;
    }
    const normalized = normalizeServerUrl(url);
    const changed = normalized !== this.serverUrl;
    this.serverUrl = normalized;
    this.hasRememberedServerUrl = true;
    this.error = null;
    if (changed) {
      this.providers = null;
      this.providersError = null;
    }
    persistStorage(SERVER_URL_KEY, normalized);
    return true;
  }

  dismissFirstRun(): void {
    this.hasCompletedFirstRun = true;
    persistStorage(FIRST_RUN_COMPLETED_KEY, '1');
  }

  resetFirstRun(): void {
    this.hasCompletedFirstRun = false;
    removeStorage(FIRST_RUN_COMPLETED_KEY);
  }

  openAuthSheet(tab: 'signin' | 'signup' = 'signin', reason?: AuthSheetReason): void {
    this.error = null;
    this.providersError = null;
    this.authSheetInitialTab = tab;
    this.authSheetReason = reason ?? (this.mode === 'auth-expired' ? 'auth-expired' : 'default');
    this.authSheetOpen = true;
  }

  closeAuthSheet(): void {
    this.authSheetOpen = false;
    this.authSheetReason = 'default';
  }

  markSessionExpired(message?: string): void {
    this.user = null;
    this.expiresAtMs = null;
    this.mode = 'auth-expired';
    if (message) {
      this.error = message;
    }
    persistStorage(AUTH_MODE_KEY, 'auth-expired');
  }

  continueLocalOnly(): void {
    this.mode = 'local-only';
    this.user = null;
    this.expiresAtMs = null;
    this.tokens = [];
    this.oidcLinkedProvider = null;
    this.error = null;
    this.providersError = null;
    this.authSheetOpen = false;
    this.authSheetReason = 'default';
    this.dismissFirstRun();
    persistStorage(AUTH_MODE_KEY, 'local-only');
    this.notifySessionCleared();
  }

  async discoverProviders(urlOverride?: string): Promise<AuthProvidersResponse | null> {
    if (urlOverride !== undefined) {
      if (!this.setServerUrl(urlOverride)) {
        this.providers = null;
        this.providersError = this.error;
        return null;
      }
    }
    const requestId = ++this.discoverSeq;
    const targetUrl = this.serverUrl;
    this.providersLoading = true;
    this.providersError = null;
    try {
      const result = await this.api.getProviders();
      if (requestId !== this.discoverSeq || this.serverUrl !== targetUrl) {
        return null;
      }
      this.providers = result;
      this.providersError = null;
      return result;
    } catch (err) {
      if (requestId !== this.discoverSeq || this.serverUrl !== targetUrl) {
        return null;
      }
      this.providers = null;
      this.providersError =
        err instanceof Error
          ? err.message
          : `Unable to reach OpenDing server at ${targetUrl}.`;
      return null;
    } finally {
      if (requestId === this.discoverSeq) {
        this.providersLoading = false;
      }
    }
  }

  /**
   * Restores an existing server session ONLY if the user previously opted into
   * server authentication, keeping local-only offline cold boots silent and free
   * of 401 console errors.
   */
  async restoreSessionIfPreviouslySignedIn(): Promise<UserProfileResponse | null> {
    const storedMode = readStoredAuthMode();
    if (storedMode !== 'authenticated' && storedMode !== 'auth-expired') {
      return null;
    }
    if (storedMode === 'auth-expired') {
      this.mode = 'auth-expired';
    }
    return this.checkSession();
  }

  async checkSession(): Promise<UserProfileResponse | null> {
    this.loading = true;
    const storedMode = readStoredAuthMode();
    const hadServerSession =
      this.mode === 'authenticated' ||
      this.mode === 'auth-expired' ||
      storedMode === 'authenticated' ||
      storedMode === 'auth-expired';
    try {
      const profile = await this.api.getMe();
      this.user = profile;
      this.mode = 'authenticated';
      this.error = null;
      this.dismissFirstRun();
      persistStorage(AUTH_MODE_KEY, 'authenticated');
      return profile;
    } catch (err) {
      if (err instanceof AuthApiError && err.status === 401) {
        this.user = null;
        this.expiresAtMs = null;
        if (hadServerSession) {
          this.mode = 'auth-expired';
          persistStorage(AUTH_MODE_KEY, 'auth-expired');
        } else {
          this.mode = 'local-only';
          persistStorage(AUTH_MODE_KEY, 'local-only');
        }
      } else if (storedMode === 'auth-expired') {
        this.mode = 'auth-expired';
      }
      return null;
    } finally {
      this.loading = false;
    }
  }

  async login(payload: LoginRequest): Promise<LoginOutcome> {
    this.loading = true;
    this.error = null;
    try {
      const session = await this.api.login(payload);
      this.user = session.user;
      this.expiresAtMs = session.expires_at_ms;
      this.mode = 'authenticated';
      this.authSheetOpen = false;
      this.authSheetReason = 'default';
      this.dismissFirstRun();
      persistStorage(AUTH_MODE_KEY, 'authenticated');
      return { status: 'authenticated', user: session.user };
    } catch (err) {
      if (err instanceof AuthApiError && err.code === 'mfa_required') {
        return { status: 'mfa_required', message: err.message };
      }
      this.error = err instanceof Error ? err.message : 'Sign-in failed.';
      throw err;
    } finally {
      this.loading = false;
    }
  }

  async loginPasskey(email?: string): Promise<UserProfileResponse> {
    if (!AuthStore.isPasskeySupported()) {
      const err = new Error('WebAuthn passkeys are not supported in this browser.');
      this.error = err.message;
      throw err;
    }

    this.loading = true;
    this.error = null;
    try {
      const cleanEmail = email?.trim();
      const start = await this.api.passkeyLoginStart(cleanEmail ? { email: cleanEmail } : {});

      const publicKey: PublicKeyCredentialRequestOptions = {
        challenge: base64UrlToUint8Array(start.challenge) as unknown as BufferSource,
        rpId: start.rp_id,
        userVerification: 'preferred',
        ...(start.allow_credentials.length > 0
          ? {
              allowCredentials: start.allow_credentials.map((id) => ({
                type: 'public-key' as const,
                id: base64UrlToUint8Array(id) as unknown as BufferSource,
              })),
            }
          : {}),
      };

      const credential = (await navigator.credentials.get({
        publicKey,
      })) as PublicKeyCredential | null;
      if (!credential) {
        throw new Error('Passkey sign-in was canceled.');
      }

      const assertion = credential.response as AuthenticatorAssertionResponse;
      const credentialId =
        credential.rawId && credential.rawId.byteLength > 0
          ? arrayBufferToBase64Url(credential.rawId)
          : credential.id;

      const session = await this.api.passkeyLoginFinish({
        challenge_id: start.challenge_id,
        credential_id: credentialId,
        client_data_json: arrayBufferToBase64Url(assertion.clientDataJSON),
        authenticator_data: arrayBufferToBase64Url(assertion.authenticatorData),
        signature: arrayBufferToBase64Url(assertion.signature),
      });

      this.user = session.user;
      this.expiresAtMs = session.expires_at_ms;
      this.mode = 'authenticated';
      this.authSheetOpen = false;
      this.authSheetReason = 'default';
      this.dismissFirstRun();
      persistStorage(AUTH_MODE_KEY, 'authenticated');
      return session.user;
    } catch (err) {
      const formatted = formatPasskeyError(err, 'Passkey sign-in failed.');
      this.error = formatted.message;
      throw formatted;
    } finally {
      this.loading = false;
    }
  }

  async register(payload: RegisterRequest): Promise<UserProfileResponse> {
    this.loading = true;
    this.error = null;
    try {
      const session = await this.api.register(payload);
      this.user = session.user;
      this.expiresAtMs = session.expires_at_ms;
      this.mode = 'authenticated';
      this.authSheetOpen = false;
      this.authSheetReason = 'default';
      this.dismissFirstRun();
      persistStorage(AUTH_MODE_KEY, 'authenticated');
      return session.user;
    } catch (err) {
      this.error = err instanceof Error ? err.message : 'Account creation failed.';
      throw err;
    } finally {
      this.loading = false;
    }
  }

  async beginOidcLogin(): Promise<string> {
    this.loading = true;
    this.error = null;
    try {
      const res = await this.api.getOidcLoginUrl();
      if (!isValidServerUrl(res.authorization_url)) {
        throw new Error('Server returned an invalid or unsafe OIDC authorization URL.');
      }
      if (this.providers?.oidc.display_name) {
        this.oidcLinkedProvider = this.providers.oidc.display_name;
      }
      return res.authorization_url;
    } catch (err) {
      this.error = err instanceof Error ? err.message : 'Could not start OIDC sign-in.';
      throw err;
    } finally {
      this.loading = false;
    }
  }

  async logout(options: {
    wipeLocalCache?: boolean;
    onWipeLocalCache?: () => Promise<void> | void;
  } = {}): Promise<void> {
    this.loading = true;
    this.error = null;
    try {
      await this.api.logout().catch(() => {
        // Best-effort server logout even if offline
      });
      this.user = null;
      this.expiresAtMs = null;
      this.tokens = [];
      this.oidcLinkedProvider = null;
      this.mode = 'local-only';
      this.authSheetReason = 'default';
      persistStorage(AUTH_MODE_KEY, 'local-only');
      this.notifySessionCleared();
      if (options.wipeLocalCache && options.onWipeLocalCache) {
        await options.onWipeLocalCache();
      }
    } finally {
      this.loading = false;
    }
  }

  async setupTotp(): Promise<TotpSetupResponse> {
    this.error = null;
    return this.api.setupTotp();
  }

  async verifyTotp(code: string): Promise<TotpVerifyResponse> {
    this.error = null;
    const res = await this.api.verifyTotp({ code });
    if (res.verified && res.enabled && this.user) {
      this.user = { ...this.user, totp_enabled: true };
    }
    if (res.expires_at_ms !== undefined) {
      this.expiresAtMs = res.expires_at_ms;
    }
    return res;
  }

  async registerPasskey(label?: string): Promise<void> {
    this.error = null;
    const start = await this.api.passkeyRegisterStart();

    if (
      typeof navigator === 'undefined' ||
      !navigator.credentials ||
      typeof navigator.credentials.create !== 'function'
    ) {
      throw new Error('WebAuthn passkeys are not supported in this browser.');
    }

    const publicKey: PublicKeyCredentialCreationOptions = {
      challenge: base64UrlToUint8Array(start.challenge) as unknown as BufferSource,
      rp: { id: start.rp.id, name: start.rp.name },
      user: {
        id: new TextEncoder().encode(start.user.id) as unknown as BufferSource,
        name: start.user.name,
        displayName: start.user.display_name,
      },
      pubKeyCredParams: start.pub_key_cred_params.map((p) => ({
        type: 'public-key' as const,
        alg: p.alg,
      })),
      excludeCredentials: start.exclude_credentials.map((id) => ({
        type: 'public-key' as const,
        id: base64UrlToUint8Array(id) as unknown as BufferSource,
      })),
    };

    const credential = (await navigator.credentials.create({
      publicKey,
    })) as PublicKeyCredential | null;
    if (!credential) {
      throw new Error('Passkey registration was canceled.');
    }
    const attestation = credential.response as AuthenticatorAttestationResponse;

    const finish = await this.api.passkeyRegisterFinish({
      challenge_id: start.challenge_id,
      label: label?.trim() || undefined,
      client_data_json: arrayBufferToBase64Url(attestation.clientDataJSON),
      attestation_object: arrayBufferToBase64Url(attestation.attestationObject),
    });

    if (this.user) {
      this.user = { ...this.user, passkey_count: this.user.passkey_count + 1 };
    }
    if (finish.expires_at_ms !== undefined) {
      this.expiresAtMs = finish.expires_at_ms;
    }
  }

  async loadTokens(): Promise<PersonalTokenSummary[]> {
    if (!this.isAuthenticated) {
      this.tokens = [];
      return [];
    }
    this.tokensLoading = true;
    try {
      const res = await this.api.listTokens();
      this.tokens = res.items;
      return res.items;
    } finally {
      this.tokensLoading = false;
    }
  }

  async createToken(payload: CreateTokenRequest): Promise<CreatedTokenResponse> {
    const created = await this.api.createToken(payload);
    // Store ONLY the safe non-secret summary in reactive state; caller holds 1-time plaintext.
    this.tokens = [created.summary, ...this.tokens];
    return created;
  }

  async revokeToken(tokenId: string): Promise<void> {
    await this.api.revokeToken(tokenId);
    this.tokens = this.tokens.filter((t) => t.id !== tokenId);
  }

  /** Test helper to reset store to clean local-only defaults. */
  reset(serverUrl = getDefaultServerUrl()): void {
    this.discoverSeq += 1;
    this.mode = 'local-only';
    this.serverUrl = normalizeServerUrl(serverUrl);
    this.hasRememberedServerUrl = hasStoredServerUrl();
    this.hasCompletedFirstRun = readStoredFirstRunCompleted();
    this.user = null;
    this.expiresAtMs = null;
    this.providers = null;
    this.tokens = [];
    this.loading = false;
    this.providersLoading = false;
    this.providersError = null;
    this.tokensLoading = false;
    this.error = null;
    this.oidcLinkedProvider = null;
    this.authSheetOpen = false;
    this.authSheetInitialTab = 'signin';
    this.authSheetReason = 'default';
  }
}

export const authStore = new AuthStore();
