import { normalizeServerUrl, type FetchLike } from '../auth/api';
import type {
  ImportCommitResponse,
  ImportPreviewResponse,
  ImportRequest,
} from './types';

export class ImportApiError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = 'ImportApiError';
    this.status = status;
    this.code = code;
  }
}

export interface ImportExportApiClientOptions {
  getBaseUrl: () => string;
  fetchImpl?: FetchLike;
}

async function parseError(response: Response): Promise<ImportApiError> {
  const fallbackCode = `http_${response.status}`;
  const fallbackMessage = response.statusText || `Import request failed (${response.status})`;
  try {
    const body = (await response.json()) as {
      code?: string;
      message?: string;
      error?: { code?: string; message?: string };
    };
    return new ImportApiError(
      response.status,
      body.code ?? body.error?.code ?? fallbackCode,
      body.message ?? body.error?.message ?? fallbackMessage,
    );
  } catch {
    return new ImportApiError(response.status, fallbackCode, fallbackMessage);
  }
}

export class ImportExportApiClient {
  private readonly getBaseUrl: () => string;
  private readonly fetchImpl: FetchLike;

  constructor(options: ImportExportApiClientOptions) {
    this.getBaseUrl = options.getBaseUrl;
    this.fetchImpl = options.fetchImpl ?? ((input, init) => globalThis.fetch(input, init));
  }

  private url(path: string): string {
    return `${normalizeServerUrl(this.getBaseUrl())}${path}`;
  }

  private async postJson<T>(path: string, body: ImportRequest): Promise<T> {
    let response: Response;
    try {
      response = await this.fetchImpl(this.url(path), {
        method: 'POST',
        credentials: 'include',
        headers: {
          'Content-Type': 'application/json',
          Accept: 'application/json',
        },
        body: JSON.stringify(body),
      });
    } catch (err) {
      const msg = err instanceof Error ? err.message : 'Network request failed';
      throw new ImportApiError(0, 'network_error', msg);
    }

    if (!response.ok) {
      throw await parseError(response);
    }

    return (await response.json()) as T;
  }

  preview(req: ImportRequest): Promise<ImportPreviewResponse> {
    return this.postJson<ImportPreviewResponse>('/api/v1/import/preview', req);
  }

  commit(req: ImportRequest): Promise<ImportCommitResponse> {
    return this.postJson<ImportCommitResponse>('/api/v1/import/commit', req);
  }
}
