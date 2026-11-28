import { normalizeServerUrl, type FetchLike } from '../auth/api';
import {
  SharingApiError,
  type ChangeRoleRequest,
  type CreateInviteInput,
  type CreateInviteResult,
  type ListMembersResponse,
  type RemoveMemberResponse,
  type ResourceType,
  type ShareGrantResponse,
  type ShareRole,
} from './types';

export interface SharingApiClientOptions {
  getBaseUrl: () => string;
  fetchImpl?: FetchLike;
}

async function parseSharingError(response: Response): Promise<SharingApiError> {
  const fallbackCode = `http_${response.status}`;
  const fallbackMessage = response.statusText || `Sharing request failed (${response.status})`;
  try {
    const body = (await response.json()) as {
      code?: string;
      message?: string;
      error?: { code?: string; message?: string };
    };
    const code = body.error?.code ?? body.code ?? fallbackCode;
    const message = body.error?.message ?? body.message ?? fallbackMessage;
    return new SharingApiError(response.status, code, message);
  } catch {
    return new SharingApiError(response.status, fallbackCode, fallbackMessage);
  }
}

export class SharingApiClient {
  private readonly getBaseUrl: () => string;
  private readonly fetchImpl: FetchLike;

  constructor(options: SharingApiClientOptions) {
    this.getBaseUrl = options.getBaseUrl;
    this.fetchImpl = options.fetchImpl ?? ((input, init) => globalThis.fetch(input, init));
  }

  private buildUrl(path: string): string {
    return `${normalizeServerUrl(this.getBaseUrl())}${path}`;
  }

  private async requestJson<T>(path: string, init: RequestInit = {}): Promise<T> {
    const headers = new Headers(init.headers);
    if (init.body !== undefined && !headers.has('Content-Type')) {
      headers.set('Content-Type', 'application/json');
    }
    headers.set('Accept', 'application/json');

    let response: Response;
    try {
      response = await this.fetchImpl(this.buildUrl(path), {
        ...init,
        credentials: 'include',
        headers,
      });
    } catch (err) {
      const msg = err instanceof Error ? err.message : 'Unable to reach server';
      throw new SharingApiError(0, 'network_error', msg);
    }

    if (!response.ok) {
      throw await parseSharingError(response);
    }

    const text = await response.text();
    if (!text) return undefined as T;
    return JSON.parse(text) as T;
  }

  listMembers(resourceType: ResourceType, resourceId: string): Promise<ListMembersResponse> {
    return this.requestJson<ListMembersResponse>(
      `/api/v1/shares/${encodeURIComponent(resourceType)}/${encodeURIComponent(resourceId)}/members`,
      { method: 'GET' },
    );
  }

  createInvite(
    resourceType: ResourceType,
    resourceId: string,
    input: CreateInviteInput,
  ): Promise<CreateInviteResult> {
    return this.requestJson<CreateInviteResult>(
      `/api/v1/shares/${encodeURIComponent(resourceType)}/${encodeURIComponent(resourceId)}/invites`,
      {
        method: 'POST',
        body: JSON.stringify(input),
      },
    );
  }

  acceptInvite(token: string): Promise<ShareGrantResponse> {
    return this.requestJson<ShareGrantResponse>(
      `/api/v1/shares/invites/${encodeURIComponent(token)}/accept`,
      { method: 'POST' },
    );
  }

  changeMemberRole(
    resourceType: ResourceType,
    resourceId: string,
    userId: string,
    role: ShareRole,
  ): Promise<ShareGrantResponse> {
    const body: ChangeRoleRequest = { role };
    return this.requestJson<ShareGrantResponse>(
      `/api/v1/shares/${encodeURIComponent(resourceType)}/${encodeURIComponent(resourceId)}/members/${encodeURIComponent(userId)}`,
      {
        method: 'PATCH',
        body: JSON.stringify(body),
      },
    );
  }

  removeMemberOrLeave(
    resourceType: ResourceType,
    resourceId: string,
    userId: string,
  ): Promise<RemoveMemberResponse> {
    return this.requestJson<RemoveMemberResponse>(
      `/api/v1/shares/${encodeURIComponent(resourceType)}/${encodeURIComponent(resourceId)}/members/${encodeURIComponent(userId)}`,
      { method: 'DELETE' },
    );
  }
}
