import { fetchViaTauriHttpProxy, hasTauriHttpProxy } from '../../lib/engine/tauri-http-proxy';
import {
  AuthApiError,
  type ApiErrorBody,
  type AuthProvidersResponse,
  type AuthSessionResponse,
  type CreatedTokenResponse,
  type CreateTokenRequest,
  type ListTokensResponse,
  type LoginRequest,
  type OidcLoginJsonResponse,
  type PasskeyLoginFinishRequest,
  type PasskeyLoginStartRequest,
  type PasskeyLoginStartResponse,
  type PasskeyRegisterFinishRequest,
  type PasskeyRegisterFinishResponse,
  type PasskeyRegisterStartResponse,
  type RegisterRequest,
  type TotpSetupResponse,
  type TotpVerifyRequest,
  type TotpVerifyResponse,
  type UserProfileResponse,
} from './types';

export type FetchLike = typeof fetch;

export interface AuthApiClientOptions {
  getBaseUrl: () => string;
  fetchImpl?: FetchLike;
}

export function normalizeServerUrl(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) {
    return getDefaultServerUrl();
  }
  return trimmed.replace(/\/+$/, '');
}

export function hasAutoDetectedServerUrl(): boolean {
  if (typeof window !== 'undefined' && window.location?.origin) {
    const origin = window.location.origin;
    if (
      origin &&
      origin !== 'null' &&
      /^https?:\/\//i.test(origin) &&
      !/^https?:\/\/tauri\.localhost(?::\d+)?$/i.test(origin)
    ) {
      return true;
    }
  }
  return false;
}

export function getDefaultServerUrl(): string {
  if (hasAutoDetectedServerUrl() && typeof window !== 'undefined' && window.location?.origin) {
    return window.location.origin.replace(/\/+$/, '');
  }
  return 'http://127.0.0.1:8080';
}

export function isValidServerUrl(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed) return false;
  try {
    const parsed = new URL(trimmed);
    return parsed.protocol === 'http:' || parsed.protocol === 'https:';
  } catch {
    return false;
  }
}

async function parseErrorResponse(response: Response): Promise<AuthApiError> {
  const fallbackCode = `http_${response.status}`;
  const fallbackMessage = response.statusText || `Request failed (${response.status})`;
  try {
    const body = (await response.json()) as Partial<ApiErrorBody> & {
      error?: Partial<ApiErrorBody>;
    };
    const code = body.code ?? body.error?.code ?? fallbackCode;
    const message = body.message ?? body.error?.message ?? fallbackMessage;
    const details = body.details ?? body.error?.details;
    return new AuthApiError(response.status, code, message, details);
  } catch {
    return new AuthApiError(response.status, fallbackCode, fallbackMessage);
  }
}

export class AuthApiClient {
  private readonly getBaseUrl: () => string;
  private readonly fetchImpl: FetchLike;
  private readonly hasCustomFetch: boolean;

  constructor(options: AuthApiClientOptions) {
    this.getBaseUrl = options.getBaseUrl;
    this.hasCustomFetch = Boolean(options.fetchImpl);
    this.fetchImpl = options.fetchImpl ?? ((input, init) => globalThis.fetch(input, init));
  }

  private buildUrl(path: string): string {
    const base = normalizeServerUrl(this.getBaseUrl());
    return `${base}${path}`;
  }

  private async requestJson<T>(path: string, init: RequestInit = {}): Promise<T> {
    const url = this.buildUrl(path);
    const headers = new Headers(init.headers);
    if (init.body !== undefined && !headers.has('Content-Type')) {
      headers.set('Content-Type', 'application/json');
    }
    headers.set('Accept', 'application/json');

    let response: Response;
    try {
      if (!this.hasCustomFetch && hasTauriHttpProxy()) {
        const proxied = await fetchViaTauriHttpProxy(url, {
          method: init.method ?? 'GET',
          body: typeof init.body === 'string' ? init.body : undefined,
          headers,
        });
        if (!proxied) {
          throw new Error('Tauri HTTP proxy unavailable');
        }
        response = proxied;
      } else {
        response = await this.fetchImpl(url, {
          ...init,
          credentials: 'include',
          headers,
        });
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err || 'Unable to reach server');
      throw new AuthApiError(0, 'network_error', msg);
    }

    if (!response.ok) {
      throw await parseErrorResponse(response);
    }

    if (response.status === 204) {
      return undefined as T;
    }

    const text = await response.text();
    if (!text) {
      return undefined as T;
    }
    try {
      return JSON.parse(text) as T;
    } catch {
      throw new AuthApiError(
        response.status,
        'invalid_response',
        `Server at ${normalizeServerUrl(this.getBaseUrl())} did not return a valid OpenDing API response.`,
      );
    }
  }

  getProviders(): Promise<AuthProvidersResponse> {
    return this.requestJson<AuthProvidersResponse>('/api/v1/auth/providers', {
      method: 'GET',
    });
  }

  register(payload: RegisterRequest): Promise<AuthSessionResponse> {
    return this.requestJson<AuthSessionResponse>('/api/v1/auth/register', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  }

  login(payload: LoginRequest): Promise<AuthSessionResponse> {
    return this.requestJson<AuthSessionResponse>('/api/v1/auth/login', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  }

  logout(): Promise<void> {
    return this.requestJson<void>('/api/v1/auth/logout', {
      method: 'POST',
    });
  }

  getMe(): Promise<UserProfileResponse> {
    return this.requestJson<UserProfileResponse>('/api/v1/auth/me', {
      method: 'GET',
    });
  }

  setupTotp(): Promise<TotpSetupResponse> {
    return this.requestJson<TotpSetupResponse>('/api/v1/auth/totp/setup', {
      method: 'POST',
    });
  }

  verifyTotp(payload: TotpVerifyRequest): Promise<TotpVerifyResponse> {
    return this.requestJson<TotpVerifyResponse>('/api/v1/auth/totp/verify', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  }

  passkeyRegisterStart(): Promise<PasskeyRegisterStartResponse> {
    return this.requestJson<PasskeyRegisterStartResponse>(
      '/api/v1/auth/passkeys/register/start',
      { method: 'POST' },
    );
  }

  passkeyRegisterFinish(
    payload: PasskeyRegisterFinishRequest,
  ): Promise<PasskeyRegisterFinishResponse> {
    return this.requestJson<PasskeyRegisterFinishResponse>(
      '/api/v1/auth/passkeys/register/finish',
      {
        method: 'POST',
        body: JSON.stringify(payload),
      },
    );
  }

  passkeyLoginStart(payload: PasskeyLoginStartRequest = {}): Promise<PasskeyLoginStartResponse> {
    return this.requestJson<PasskeyLoginStartResponse>('/api/v1/auth/passkeys/login/start', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  }

  passkeyLoginFinish(payload: PasskeyLoginFinishRequest): Promise<AuthSessionResponse> {
    return this.requestJson<AuthSessionResponse>('/api/v1/auth/passkeys/login/finish', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  }

  getOidcLoginUrl(): Promise<OidcLoginJsonResponse> {
    return this.requestJson<OidcLoginJsonResponse>('/api/v1/auth/oidc/login?format=json', {
      method: 'GET',
    });
  }

  listTokens(): Promise<ListTokensResponse> {
    return this.requestJson<ListTokensResponse>('/api/v1/tokens', {
      method: 'GET',
    });
  }

  createToken(payload: CreateTokenRequest): Promise<CreatedTokenResponse> {
    return this.requestJson<CreatedTokenResponse>('/api/v1/tokens', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  }

  revokeToken(tokenId: string): Promise<void> {
    return this.requestJson<void>(`/api/v1/tokens/${encodeURIComponent(tokenId)}`, {
      method: 'DELETE',
    });
  }
}
