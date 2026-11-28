export interface BackoffOptions {
  baseMs?: number;
  maxMs?: number;
  jitterRatio?: number;
  random?: () => number;
}

export const DEFAULT_BACKOFF_BASE_MS = 1_000;
export const DEFAULT_BACKOFF_MAX_MS = 30_000;
export const DEFAULT_BACKOFF_JITTER_RATIO = 0.25;

/**
 * Computes jittered exponential backoff delay clamped between `baseMs` and `maxMs`.
 * Attempt 0 -> ~1s, 1 -> ~2s, 2 -> ~4s, 3 -> ~8s, 4 -> ~16s, >=5 -> ~30s.
 */
export function computeBackoffMs(attempt: number, options: BackoffOptions = {}): number {
  const baseMs = Math.max(1, options.baseMs ?? DEFAULT_BACKOFF_BASE_MS);
  const maxMs = Math.max(baseMs, options.maxMs ?? DEFAULT_BACKOFF_MAX_MS);
  const jitterRatio = Math.min(1, Math.max(0, options.jitterRatio ?? DEFAULT_BACKOFF_JITTER_RATIO));
  const random = options.random ?? Math.random;

  const safeAttempt = Math.max(0, Math.floor(attempt));
  const rawDelay = Math.min(maxMs, baseMs * Math.pow(2, safeAttempt));

  if (jitterRatio === 0) {
    return Math.round(rawDelay);
  }

  // Spread evenly in [rawDelay * (1 - jitterRatio), rawDelay] so delay never exceeds maxMs.
  const jitterSpread = rawDelay * jitterRatio;
  const jittered = rawDelay - jitterSpread * random();
  return Math.max(1, Math.round(jittered));
}
