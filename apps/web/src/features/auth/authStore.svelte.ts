import {
  AuthApiClient,
  getDefaultServerUrl,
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
  } catch {
    // Ignore restricted storage
  }
  return 'local-only';
}

function persistStorage(key: string, value: string): void {
  if (typeof window === 'undefined') return;
  try {
    window.localStorage.setItem(key, value);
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

export type LoginOutcome =
  | { status: 'authenticated'; user: UserProfileResponse }
  | { status: 'mfa_required'; message: string };

export class AuthStore {
  mode = $state<AuthMode>('local-only');
  serverUrl = $state<string>(readStoredServerUrl());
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

  private api: AuthApiClient;
  private sessionClearedListeners: Array<() => void> = [];

  constructor(fetchImpl?: FetchLike) {
    this.api = new AuthApiClient({
      getBaseUrl: () => this.serverUrl,
      fetchImpl,
    });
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

  get isLocalOnly(): boolean {
    return !this.isAuthenticated;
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
    this.serverUrl = normalized;
    this.error = null;
    persistStorage(SERVER_URL_KEY, normalized);
    return true;
  }

  openAuthSheet(tab: 'signin' | 'signup' = 'signin'): void {
    this.error = null;
    this.providersError = null;
    this.authSheetInitialTab = tab;
    this.authSheetOpen = true;
  }

  closeAuthSheet(): void {
    this.authSheetOpen = false;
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
    persistStorage(AUTH_MODE_KEY, 'local-only');
    this.notifySessionCleared();
  }

  async discoverProviders(): Promise<AuthProvidersResponse | null> {
    this.providersLoading = true;
    this.providersError = null;
    try {
      const result = await this.api.getProviders();
      this.providers = result;
      this.providersError = null;
      return result;
    } catch (err) {
      this.providers = null;
      this.providersError =
        err instanceof Error
          ? err.message
          : `Unable to reach OpenDing server at ${this.serverUrl}.`;
      return null;
    } finally {
      this.providersLoading = false;
    }
  }

  /**
   * Restores an existing server session ONLY if the user previously opted into
   * server authentication, keeping local-only offline cold boots silent and free
   * of 401 console errors.
   */
  async restoreSessionIfPreviouslySignedIn(): Promise<UserProfileResponse | null> {
    if (readStoredAuthMode() !== 'authenticated') {
      return null;
    }
    return this.checkSession();
  }

  async checkSession(): Promise<UserProfileResponse | null> {
    this.loading = true;
    try {
      const profile = await this.api.getMe();
      this.user = profile;
      this.mode = 'authenticated';
      this.error = null;
      persistStorage(AUTH_MODE_KEY, 'authenticated');
      return profile;
    } catch (err) {
      if (err instanceof AuthApiError && err.status === 401) {
        this.user = null;
        this.mode = 'local-only';
        persistStorage(AUTH_MODE_KEY, 'local-only');
        this.notifySessionCleared();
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

  async register(payload: RegisterRequest): Promise<UserProfileResponse> {
    this.loading = true;
    this.error = null;
    try {
      const session = await this.api.register(payload);
      this.user = session.user;
      this.expiresAtMs = session.expires_at_ms;
      this.mode = 'authenticated';
      this.authSheetOpen = false;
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
    this.mode = 'local-only';
    this.serverUrl = normalizeServerUrl(serverUrl);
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
  }
}

export const authStore = new AuthStore();
