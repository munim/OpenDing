import { normalizeSelectionText } from './selection';
import { parseInlineShorthand, type ParsedClipShorthand } from './shorthand';
import { sanitizeClipUrl, validateServerUrl } from './url';

export type DeliveryMode = 'pat' | 'desktop';

export interface ClipperSettings {
  serverUrl: string;
  pat: string;
  stripTracking: boolean;
  deliveryMode: DeliveryMode;
}

export interface ClipDraft {
  rawTitle: string;
  notes: string;
  sourceUrl: string | null;
  stripTracking?: boolean;
  referenceDate?: Date;
}

export interface InboxCapturePayload {
  title: string;
  notes?: string;
  source_url?: string;
  when?: string;
  evening?: boolean;
  deadline?: string;
  tags?: string[];
  project?: string;
  estimate_minutes?: number;
  source: 'web-clipper';
}

export interface BuiltCaptureRequest {
  url: string;
  headers: Record<string, string>;
  payload: InboxCapturePayload;
  parsed: ParsedClipShorthand;
}

export type DeliveryErrorKind =
  | 'config'
  | 'validation'
  | 'auth'
  | 'forbidden'
  | 'not_found'
  | 'server'
  | 'network';

export type CaptureResult =
  | { ok: true; status: number; taskId?: string; message: string }
  | { ok: false; kind: DeliveryErrorKind; status?: number; message: string };

export type ConnectionTestResult =
  | {
      ok: true;
      userLabel: string;
      scopes: string[];
      message: string;
    }
  | {
      ok: false;
      kind: DeliveryErrorKind;
      status?: number;
      message: string;
    };

export type FetchLike = (input: string, init?: RequestInit) => Promise<Response>;

export function buildInboxCapturePayload(draft: ClipDraft): {
  payload: InboxCapturePayload;
  parsed: ParsedClipShorthand;
} {
  const parsed = parseInlineShorthand(draft.rawTitle, draft.referenceDate);
  const effectiveTitle = parsed.title || draft.rawTitle.trim();
  const cleanNotes = normalizeSelectionText(draft.notes);
  const cleanUrl = draft.sourceUrl
    ? sanitizeClipUrl(draft.sourceUrl, draft.stripTracking ?? true).url
    : null;

  const payload: InboxCapturePayload = {
    title: effectiveTitle,
    source: 'web-clipper',
  };

  if (cleanNotes) {
    payload.notes = cleanNotes;
  }
  if (cleanUrl) {
    payload.source_url = cleanUrl;
  }
  if (parsed.when) {
    payload.when = parsed.when.date ?? parsed.when.kind;
    if (parsed.when.evening) {
      payload.evening = true;
    }
  }
  if (parsed.deadline) {
    payload.deadline = parsed.deadline;
  }
  if (parsed.tags.length > 0) {
    payload.tags = [...parsed.tags];
  }
  if (parsed.project) {
    payload.project = parsed.project;
  }
  if (parsed.estimateMinutes !== null) {
    payload.estimate_minutes = parsed.estimateMinutes;
  }

  return { payload, parsed };
}

export function buildInboxCaptureRequest(
  settings: Pick<ClipperSettings, 'serverUrl' | 'pat' | 'stripTracking'>,
  draft: ClipDraft,
): { ok: true; request: BuiltCaptureRequest } | { ok: false; kind: DeliveryErrorKind; message: string } {
  const serverValidation = validateServerUrl(settings.serverUrl);
  if (!serverValidation.ok) {
    return { ok: false, kind: 'config', message: serverValidation.error };
  }

  const token = settings.pat.trim();
  if (!token) {
    return {
      ok: false,
      kind: 'config',
      message: 'Personal Access Token is not configured. Add a capture_inbox PAT in Options.',
    };
  }

  const { payload, parsed } = buildInboxCapturePayload({
    ...draft,
    stripTracking: draft.stripTracking ?? settings.stripTracking,
  });

  if (!payload.title) {
    return { ok: false, kind: 'validation', message: 'Enter a title before saving.' };
  }

  return {
    ok: true,
    request: {
      url: `${serverValidation.baseUrl}/api/v1/inbox/capture`,
      headers: {
        'Content-Type': 'application/json',
        Accept: 'application/json',
        Authorization: `Bearer ${token}`,
      },
      payload,
      parsed,
    },
  };
}

async function readErrorBodyMessage(response: Response): Promise<string | null> {
  try {
    const data = (await response.json()) as { message?: unknown; error?: unknown };
    if (typeof data?.message === 'string' && data.message.trim()) {
      return data.message.trim();
    }
    if (typeof data?.error === 'string' && data.error.trim()) {
      return data.error.trim();
    }
  } catch {
    // Non-JSON error body; fall back to status-based message.
  }
  return null;
}

export async function submitInboxCapture(
  settings: Pick<ClipperSettings, 'serverUrl' | 'pat' | 'stripTracking'>,
  draft: ClipDraft,
  fetchImpl: FetchLike = fetch,
): Promise<CaptureResult> {
  const built = buildInboxCaptureRequest(settings, draft);
  if (!built.ok) {
    return { ok: false, kind: built.kind, message: built.message };
  }

  let response: Response;
  try {
    response = await fetchImpl(built.request.url, {
      method: 'POST',
      headers: built.request.headers,
      body: JSON.stringify(built.request.payload),
    });
  } catch {
    return {
      ok: false,
      kind: 'network',
      message: 'Unable to reach OpenDing server. Check connectivity or use Desktop handoff.',
    };
  }

  if (response.ok) {
    let taskId: string | undefined;
    try {
      const body = (await response.json()) as { id?: unknown; task_id?: unknown };
      if (typeof body?.id === 'string') {
        taskId = body.id;
      } else if (typeof body?.task_id === 'string') {
        taskId = body.task_id;
      }
    } catch {
      // 204 or empty 201 body is still valid.
    }
    return {
      ok: true,
      status: response.status,
      taskId,
      message: 'Saved to Inbox.',
    };
  }

  const serverMessage = await readErrorBodyMessage(response);

  if (response.status === 401) {
    return {
      ok: false,
      kind: 'auth',
      status: 401,
      message: serverMessage ?? 'Unauthorized (401). Check your Personal Access Token in Options.',
    };
  }

  if (response.status === 403) {
    return {
      ok: false,
      kind: 'forbidden',
      status: 403,
      message:
        serverMessage ??
        'Forbidden (403). Ensure your PAT grants the capture_inbox scope.',
    };
  }

  if (response.status === 404) {
    return {
      ok: false,
      kind: 'not_found',
      status: 404,
      message: 'Inbox capture endpoint not found (404). Verify your OpenDing Server URL.',
    };
  }

  if (response.status >= 400 && response.status < 500) {
    return {
      ok: false,
      kind: 'validation',
      status: response.status,
      message: serverMessage ?? `Request rejected (${response.status}).`,
    };
  }

  return {
    ok: false,
    kind: 'server',
    status: response.status,
    message: serverMessage ?? `OpenDing server error (${response.status}).`,
  };
}

const CAPTURE_CAPABLE_SCOPES = new Set(['capture_inbox', 'write_tasks', 'admin']);

export async function testServerConnection(
  serverUrl: string,
  pat: string,
  fetchImpl: FetchLike = fetch,
): Promise<ConnectionTestResult> {
  const serverValidation = validateServerUrl(serverUrl);
  if (!serverValidation.ok) {
    return { ok: false, kind: 'config', message: serverValidation.error };
  }

  const token = pat.trim();
  if (!token) {
    return {
      ok: false,
      kind: 'config',
      message: 'Enter a capture_inbox Personal Access Token first.',
    };
  }

  let response: Response;
  try {
    response = await fetchImpl(`${serverValidation.baseUrl}/api/v1/auth/me`, {
      method: 'GET',
      headers: {
        Accept: 'application/json',
        Authorization: `Bearer ${token}`,
      },
    });
  } catch {
    return {
      ok: false,
      kind: 'network',
      message: 'Cannot reach server. Check URL, TLS certificate, or host permissions.',
    };
  }

  if (response.status === 401) {
    return {
      ok: false,
      kind: 'auth',
      status: 401,
      message: 'Token rejected (401). Verify or regenerate your PAT.',
    };
  }

  if (response.status === 403) {
    return {
      ok: false,
      kind: 'forbidden',
      status: 403,
      message: 'Token forbidden (403). Ensure it includes the capture_inbox scope.',
    };
  }

  if (!response.ok) {
    const serverMessage = await readErrorBodyMessage(response);
    return {
      ok: false,
      kind: response.status >= 500 ? 'server' : 'not_found',
      status: response.status,
      message: serverMessage ?? `Unexpected server response (${response.status}).`,
    };
  }

  let userLabel = 'authenticated user';
  let scopes: string[] = [];
  try {
    const body = (await response.json()) as {
      display_name?: unknown;
      username?: unknown;
      email?: unknown;
      scopes?: unknown;
    };
    if (typeof body.display_name === 'string' && body.display_name.trim()) {
      userLabel = body.display_name.trim();
    } else if (typeof body.username === 'string' && body.username.trim()) {
      userLabel = body.username.trim();
    } else if (typeof body.email === 'string' && body.email.trim()) {
      userLabel = body.email.trim();
    }
    if (Array.isArray(body.scopes)) {
      scopes = body.scopes.filter((s): s is string => typeof s === 'string');
    }
  } catch {
    // Minimal 200 response still counts as reachable + authenticated.
  }

  if (scopes.length > 0 && !scopes.some((s) => CAPTURE_CAPABLE_SCOPES.has(s))) {
    return {
      ok: false,
      kind: 'forbidden',
      status: 403,
      message: `Connected as ${userLabel}, but token scopes [${scopes.join(', ')}] lack capture_inbox.`,
    };
  }

  const scopeNote = scopes.length > 0 ? ` (${scopes.join(', ')})` : '';
  return {
    ok: true,
    userLabel,
    scopes,
    message: `Connected as ${userLabel}${scopeNote}.`,
  };
}

function encodeQueryPairs(pairs: Array<[string, string]>): string {
  return pairs
    .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`)
    .join('&');
}

/**
 * Formats an offline desktop handoff deep-link:
 * `opending://add?title=...&notes=...&url=...&when=...&tags=...`
 * Uses strict RFC 3986 percent-encoding (`%20` for spaces).
 */
export function buildDesktopDeepLink(draft: ClipDraft): string {
  const { payload, parsed } = buildInboxCapturePayload(draft);
  const pairs: Array<[string, string]> = [];

  if (payload.title) {
    pairs.push(['title', payload.title]);
  }
  if (payload.notes) {
    pairs.push(['notes', payload.notes]);
  }
  if (payload.source_url) {
    pairs.push(['url', payload.source_url]);
  }
  if (parsed.when) {
    const whenValue =
      parsed.when.kind === 'tonight'
        ? 'tonight'
        : parsed.when.kind === 'someday'
          ? 'someday'
          : parsed.when.date;
    pairs.push(['when', whenValue]);
  }
  if (payload.tags && payload.tags.length > 0) {
    pairs.push(['tags', payload.tags.join(',')]);
  }
  if (payload.deadline) {
    pairs.push(['deadline', payload.deadline]);
  }
  if (payload.project) {
    pairs.push(['project', payload.project]);
  }
  if (payload.estimate_minutes !== undefined) {
    pairs.push(['estimate', `${payload.estimate_minutes}m`]);
  }

  const query = encodeQueryPairs(pairs);
  return query ? `opending://add?${query}` : 'opending://add';
}
