const TRACKING_PARAM_NAMES = new Set([
  'fbclid',
  'gclid',
  'dclid',
  'gbraid',
  'wbraid',
  'msclkid',
  'mc_cid',
  'mc_eid',
  'ref_src',
  'ref_url',
  'igsh',
  'igshid',
  'si',
  'yclid',
  'ttclid',
  'twclid',
  'li_fat_id',
  '_hsenc',
  '_hsmi',
  'mkt_tok',
  'vero_id',
  'oly_enc_id',
  'oly_anon_id',
  's_kwcid',
  'zanpid',
  'epik',
  'spm',
  'scm',
  'scid',
]);

export interface SanitizedUrlResult {
  url: string | null;
  strippedParams: string[];
  rejectedReason?: string;
}

export function isTrackingParam(name: string): boolean {
  const lower = name.trim().toLowerCase();
  if (lower.startsWith('utm_')) {
    return true;
  }
  return TRACKING_PARAM_NAMES.has(lower);
}

/**
 * Validates that a clipped URL uses http: or https: and optionally removes
 * marketing/tracking query parameters while preserving meaningful query params
 * and the #hash fragment.
 */
export function sanitizeClipUrl(
  rawUrl: string | null | undefined,
  stripTracking = true,
): SanitizedUrlResult {
  const trimmed = (rawUrl ?? '').trim();
  if (!trimmed) {
    return { url: null, strippedParams: [], rejectedReason: 'Empty URL' };
  }

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return { url: null, strippedParams: [], rejectedReason: 'Malformed URL' };
  }

  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    return {
      url: null,
      strippedParams: [],
      rejectedReason: `Unsupported URL scheme: ${parsed.protocol}`,
    };
  }

  if (!parsed.hostname) {
    return { url: null, strippedParams: [], rejectedReason: 'Missing hostname' };
  }

  const strippedParams: string[] = [];
  if (stripTracking && parsed.search) {
    const kept = new URLSearchParams();
    for (const [key, value] of parsed.searchParams.entries()) {
      if (isTrackingParam(key)) {
        strippedParams.push(key);
      } else {
        kept.append(key, value);
      }
    }
    const nextSearch = kept.toString();
    parsed.search = nextSearch ? `?${nextSearch}` : '';
  }

  return {
    url: parsed.toString(),
    strippedParams,
  };
}

export type ServerUrlValidation =
  | { ok: true; origin: string; baseUrl: string }
  | { ok: false; error: string };

/**
 * Validates user-configured OpenDing server URL. Strictly permits http: or https:
 * and rejects credentials embedded in the URL.
 */
export function validateServerUrl(rawUrl: string): ServerUrlValidation {
  const trimmed = rawUrl.trim();
  if (!trimmed) {
    return { ok: false, error: 'Server URL is required.' };
  }

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return { ok: false, error: 'Enter a valid http:// or https:// server URL.' };
  }

  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    return {
      ok: false,
      error: `Only http:// and https:// server URLs are allowed (got ${parsed.protocol}).`,
    };
  }

  if (!parsed.hostname) {
    return { ok: false, error: 'Server URL must include a hostname.' };
  }

  if (parsed.username || parsed.password) {
    return { ok: false, error: 'Server URL must not contain embedded credentials.' };
  }

  const cleanPath = parsed.pathname.replace(/\/+$/, '');
  const baseUrl = `${parsed.origin}${cleanPath}`;
  return {
    ok: true,
    origin: parsed.origin,
    baseUrl,
  };
}

/**
 * Returns the WebExtension match pattern for requesting optional_host_permissions
 * for a validated server URL. WebExtension match patterns forbid explicit ports,
 * so the port is stripped while preserving scheme and IPv6 brackets.
 */
export function serverOriginPattern(serverUrl: string): string | null {
  const validated = validateServerUrl(serverUrl);
  if (!validated.ok) {
    return null;
  }
  const parsed = new URL(validated.origin);
  const host =
    parsed.hostname.includes(':') && !parsed.hostname.startsWith('[')
      ? `[${parsed.hostname}]`
      : parsed.hostname;
  return `${parsed.protocol}//${host}/*`;
}
