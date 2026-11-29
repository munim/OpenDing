/**
 * Shared Tauri v2 native HTTP proxy bridge (`auth_http_request`).
 *
 * Routes desktop HTTP calls through Rust `reqwest` with origin-scoped OS keyring
 * session cookies so WebView CORS / SameSite restrictions never block self-hosted servers.
 */

export interface DesktopHttpProxyPayload {
  method: string;
  url: string;
  body?: string;
  headers?: Record<string, string>;
}

export interface DesktopHttpProxyResponse {
  status: number;
  status_text: string;
  body: string;
}

type TauriProxyInvoke = (
  cmd: string,
  args: Record<string, unknown>,
) => Promise<DesktopHttpProxyResponse>;

function getTauriProxyInvoke(): TauriProxyInvoke | null {
  if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) {
    return null;
  }
  const internals = (
    window as unknown as {
      __TAURI_INTERNALS__?: {
        invoke?: TauriProxyInvoke;
      };
    }
  ).__TAURI_INTERNALS__;
  return typeof internals?.invoke === 'function' ? internals.invoke.bind(internals) : null;
}

export function hasTauriHttpProxy(): boolean {
  return getTauriProxyInvoke() !== null;
}

function headersToRecord(headers?: HeadersInit): Record<string, string> | undefined {
  if (!headers) return undefined;
  const out: Record<string, string> = {};
  new Headers(headers).forEach((value, key) => {
    out[key] = value;
  });
  return Object.keys(out).length > 0 ? out : undefined;
}

export async function fetchViaTauriHttpProxy(
  url: string,
  init: { method?: string; body?: string; headers?: HeadersInit } = {},
): Promise<Response | null> {
  const invoke = getTauriProxyInvoke();
  if (!invoke) return null;

  const proxied = await invoke('auth_http_request', {
    payload: {
      method: (init.method ?? 'GET').toUpperCase(),
      url,
      body: init.body,
      headers: headersToRecord(init.headers),
    } satisfies DesktopHttpProxyPayload,
  });

  if (proxied.status < 200 || proxied.status > 599) {
    throw new Error(proxied.status_text || `Invalid HTTP status ${proxied.status}`);
  }

  const isNullBodyStatus =
    proxied.status === 204 || proxied.status === 205 || proxied.status === 304;
  return new Response(isNullBodyStatus ? null : proxied.body, {
    status: proxied.status,
    statusText: proxied.status_text,
    headers: { 'Content-Type': 'application/json' },
  });
}
