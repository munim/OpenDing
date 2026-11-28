import { describe, expect, it } from 'vitest';
import {
  isTrackingParam,
  sanitizeClipUrl,
  serverOriginPattern,
  validateServerUrl,
} from '../lib/url';

describe('URL tracking-param sanitizer', () => {
  it('strips utm_*, fbclid, gclid, mc_cid, mc_eid, ref_src, and igsh while preserving legitimate params and #anchor', () => {
    const raw =
      'https://docs.example.com/guide?id=42&utm_source=newsletter&utm_medium=email&fbclid=abc123&gclid=xyz&mc_cid=m1&mc_eid=m2&ref_src=twsrc&igsh=ig99&tab=api#install-steps';

    const result = sanitizeClipUrl(raw, true);

    expect(result.url).toBe('https://docs.example.com/guide?id=42&tab=api#install-steps');
    expect(result.strippedParams).toEqual([
      'utm_source',
      'utm_medium',
      'fbclid',
      'gclid',
      'mc_cid',
      'mc_eid',
      'ref_src',
      'igsh',
    ]);
  });

  it('matches tracking parameter names case-insensitively', () => {
    expect(isTrackingParam('UTM_CAMPAIGN')).toBe(true);
    expect(isTrackingParam('FbClId')).toBe(true);
    expect(isTrackingParam('page')).toBe(false);

    const res = sanitizeClipUrl('https://example.org/post?UTM_TERM=rust&q=opending#top', true);
    expect(res.url).toBe('https://example.org/post?q=opending#top');
    expect(res.strippedParams).toEqual(['UTM_TERM']);
  });

  it('preserves all query params when stripTracking is disabled', () => {
    const raw = 'https://example.com/article?utm_source=hn&id=7#comments';
    const res = sanitizeClipUrl(raw, false);

    expect(res.url).toBe(raw);
    expect(res.strippedParams).toEqual([]);
  });

  it('preserves hash anchors when all query parameters are removed', () => {
    const res = sanitizeClipUrl('https://example.com/page?utm_source=x&fbclid=1#section-2', true);
    expect(res.url).toBe('https://example.com/page#section-2');
    expect(res.strippedParams).toHaveLength(2);
  });

  it('rejects javascript:, chrome:, about:, data:, file:, and malformed URLs', () => {
    const dangerous = [
      'javascript:alert(1)',
      'JAVASCRIPT:void(0)',
      'chrome://extensions/',
      'chrome-extension://abcdef/popup.html',
      'about:blank',
      'data:text/html,<script>alert(1)</script>',
      'file:///etc/passwd',
      'not a url',
      '',
    ];

    for (const candidate of dangerous) {
      const res = sanitizeClipUrl(candidate, true);
      expect(res.url, `expected rejection for ${candidate}`).toBeNull();
      expect(res.rejectedReason).toBeTruthy();
    }
  });
});

describe('Server URL validation', () => {
  it('accepts clean http:// and https:// URLs, trims trailing slashes, and strips ports in match patterns', () => {
    const res = validateServerUrl('https://tasks.example.com/opending///');
    expect(res).toEqual({
      ok: true,
      origin: 'https://tasks.example.com',
      baseUrl: 'https://tasks.example.com/opending',
    });
    expect(serverOriginPattern('http://localhost:8080/')).toBe('http://localhost/*');
    expect(serverOriginPattern('https://tasks.example.com:8443/api')).toBe(
      'https://tasks.example.com/*',
    );
    expect(serverOriginPattern('http://127.0.0.1:3000')).toBe('http://127.0.0.1/*');
    expect(serverOriginPattern('http://[::1]:8080/')).toBe('http://[::1]/*');
  });

  it('rejects non-http(s) schemes and embedded credentials', () => {
    expect(validateServerUrl('javascript:alert(1)').ok).toBe(false);
    expect(validateServerUrl('ftp://tasks.example.com').ok).toBe(false);
    expect(validateServerUrl('https://user:pass@tasks.example.com').ok).toBe(false);
    expect(serverOriginPattern('chrome://settings')).toBeNull();
  });
});
