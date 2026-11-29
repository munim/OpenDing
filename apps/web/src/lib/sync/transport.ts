import { fetchViaTauriHttpProxy, hasTauriHttpProxy } from '../engine/tauri-http-proxy';
import {
  DEFAULT_CLIENT_PULL_LIMIT,
  type ApiErrorBody,
  type PullResponse,
  type PushRequest,
  type PushResponse,
  type RemoteSyncConfig,
  type SyncSnapshotResponse,
} from './types';

export class SyncAuthError extends Error {
  readonly status = 401;
  readonly code: string;

  constructor(message = 'Session expired or unauthorized', code = 'unauthorized') {
    super(message);
    this.name = 'SyncAuthError';
    this.code = code;
  }
}

export class SyncGoneError extends Error {
  readonly status = 410;
  readonly code: string;
  readonly compactionWatermark: number;
  readonly latestSeq: number;

  constructor(
    message = 'Sync cursor compacted; resync required',
    code = 'resync_required',
    compactionWatermark = 0,
    latestSeq = 0,
  ) {
    super(message);
    this.name = 'SyncGoneError';
    this.code = code;
    this.compactionWatermark = compactionWatermark;
    this.latestSeq = latestSeq;
  }
}

export class SyncHttpError extends Error {
  readonly status: number;
  readonly code: string;
  readonly retryable: boolean;

  constructor(status: number, message: string, code = 'http_error') {
    super(message);
    this.name = 'SyncHttpError';
    this.status = status;
    this.code = code;
    this.retryable = status >= 500 || status === 429 || status === 408;
  }
}

export class SyncNetworkError extends Error {
  readonly retryable = true;

  constructor(message = 'Network unavailable', cause?: unknown) {
    super(message);
    this.name = 'SyncNetworkError';
    if (cause !== undefined) {
      (this as { cause?: unknown }).cause = cause;
    }
  }
}

export type FetchLike = (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>;

export interface SyncHttpTransportOptions {
  fetch?: FetchLike;
}

export function normalizeBaseUrl(baseUrl: string): string {
  return baseUrl.trim().replace(/\/+$/, '');
}

function buildHeaders(config: RemoteSyncConfig, hasJsonBody: boolean): HeadersInit {
  const headers: Record<string, string> = {
    Accept: 'application/json',
  };
  if (hasJsonBody) {
    headers['Content-Type'] = 'application/json';
  }
  const token = config.accessToken?.trim();
  if (token) {
    headers.Authorization = `Bearer ${token}`;
  }
  return headers;
}

async function parseErrorBody(response: Response): Promise<ApiErrorBody | null> {
  try {
    const data = (await response.json()) as Partial<ApiErrorBody> | null;
    if (data && typeof data === 'object') {
      return {
        code: typeof data.code === 'string' ? data.code : `http_${response.status}`,
        message: typeof data.message === 'string' ? data.message : response.statusText || 'Sync error',
        details:
          data.details && typeof data.details === 'object'
            ? (data.details as Record<string, unknown>)
            : null,
      };
    }
  } catch {
    // Non-JSON error body
  }
  return null;
}

async function handleResponse<T>(response: Response): Promise<T> {
  if (response.ok) {
    return (await response.json()) as T;
  }

  const parsed = await parseErrorBody(response);
  const code = parsed?.code ?? `http_${response.status}`;
  const message = parsed?.message ?? (response.statusText || `HTTP ${response.status}`);

  if (response.status === 401) {
    throw new SyncAuthError(message, code);
  }

  if (response.status === 410) {
    const details = parsed?.details ?? {};
    const watermark =
      typeof details.compaction_watermark === 'number' ? details.compaction_watermark : 0;
    const latestSeq = typeof details.latest_seq === 'number' ? details.latest_seq : 0;
    throw new SyncGoneError(message, code, watermark, latestSeq);
  }

  throw new SyncHttpError(response.status, message, code);
}

export class SyncHttpTransport {
  private readonly fetchImpl: FetchLike;
  private readonly hasCustomFetch: boolean;

  constructor(options: SyncHttpTransportOptions = {}) {
    this.hasCustomFetch = Boolean(options.fetch);
    this.fetchImpl = options.fetch ?? ((input, init) => globalThis.fetch(input, init));
  }

  private async requestJson<T>(
    config: RemoteSyncConfig,
    path: string,
    init: { method: 'GET' | 'POST'; body?: unknown },
  ): Promise<T> {
    const url = `${normalizeBaseUrl(config.baseUrl)}${path}`;
    const serializedBody = init.body !== undefined ? JSON.stringify(init.body) : undefined;

    let response: Response;
    try {
      if (!this.hasCustomFetch && !config.accessToken?.trim() && hasTauriHttpProxy()) {
        const proxied = await fetchViaTauriHttpProxy(url, {
          method: init.method,
          body: serializedBody,
        });
        if (!proxied) {
          throw new Error('Tauri HTTP proxy unavailable');
        }
        response = proxied;
      } else {
        response = await this.fetchImpl(url, {
          method: init.method,
          headers: buildHeaders(config, init.body !== undefined),
          body: serializedBody,
          credentials: config.credentials ?? 'include',
        });
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err || 'Network request failed');
      throw new SyncNetworkError(msg, err);
    }

    return handleResponse<T>(response);
  }

  fetchSnapshot(config: RemoteSyncConfig): Promise<SyncSnapshotResponse> {
    return this.requestJson<SyncSnapshotResponse>(config, '/api/v1/sync/snapshot', {
      method: 'GET',
    });
  }

  pushOps(config: RemoteSyncConfig, payload: PushRequest): Promise<PushResponse> {
    return this.requestJson<PushResponse>(config, '/api/v1/sync/push', {
      method: 'POST',
      body: payload,
    });
  }

  pullOps(
    config: RemoteSyncConfig,
    since: number,
    limit: number = DEFAULT_CLIENT_PULL_LIMIT,
  ): Promise<PullResponse> {
    const safeSince = Math.max(0, Math.floor(since));
    const safeLimit = Math.max(1, Math.min(500, Math.floor(limit)));
    return this.requestJson<PullResponse>(
      config,
      `/api/v1/sync/pull?since=${safeSince}&limit=${safeLimit}`,
      { method: 'GET' },
    );
  }
}
