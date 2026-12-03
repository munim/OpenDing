import {
  addDaysIso as addCalendarDays,
  addMonthsClampedIso as addCalendarMonths,
  buildMiniCalendarMonth as buildCalendarMonth,
  formatHumanDate as formatCalendarDate,
  makeIsoDate as makeCalendarDate,
  parseIsoDateParts as parseIsoDate,
  weekdayFromMonday as calendarWeekday,
} from '@opending/date-shorthand';
import type { MiniCalendarMonth } from '@opending/date-shorthand';

export { daysInMonth, formatEffortMinutes, formatIsoDate, isLeapYear } from '@opending/date-shorthand';
export type { CalendarDateParts, MiniCalendarCell, MiniCalendarMonth } from '@opending/date-shorthand';
export { parseIsoDate };

export function makeIsoDate(year: number, month: number, day: number): string | null {
  return year < 1 ? null : makeCalendarDate(year, month, day);
}

/** 0 = Monday .. 6 = Sunday; defaults to Monday for invalid input. */
export function weekdayFromMonday(iso: string): number {
  return calendarWeekday(iso) ?? 0;
}

export function addDaysIso(iso: string, deltaDays: number): string | null {
  const date = addCalendarDays(iso, deltaDays);
  return date?.startsWith('0000-') ? null : date;
}

export function addMonthsClampedIso(iso: string, deltaMonths: number): string | null {
  const date = addCalendarMonths(iso, deltaMonths);
  return date?.startsWith('0000-') ? null : date;
}

export function formatHumanDate(iso: string, todayIso: string): string {
  return iso === todayIso ? 'Today' : formatCalendarDate(iso, todayIso);
}

export function buildMiniCalendarMonth(
  todayIso: string,
  monthOffset: number,
  selectedIso: string | null,
): MiniCalendarMonth {
  const baseIso = parseIsoDate(todayIso) ? todayIso : '2026-01-01';
  const month = buildCalendarMonth(baseIso, monthOffset, selectedIso)
    ?? buildCalendarMonth(baseIso, 0, selectedIso)!;
  if (baseIso !== todayIso) {
    for (const cell of month.cells) cell.isToday = false;
  }
  return month;
}

const DISALLOWED_URL_SCHEMES = new Set([
  'javascript',
  'data',
  'vbscript',
  'blob',
  'file',
  'filesystem',
]);

const ALLOWED_URL_SCHEMES = new Set([
  'http',
  'https',
  'mailto',
  'obsidian',
  'context',
  'things',
  'opending',
  'notion',
  'linear',
  'slack',
]);

export interface SanitizedUrlResult {
  ok: boolean;
  url: string | null;
  error: string | null;
}

/**
 * Validates and normalizes an attached source URL.
 * Rejects dangerous schemes (`javascript:`, `data:`, `vbscript:`, etc.) even with
 * whitespace or control character obfuscation.
 */
export function sanitizeSourceUrl(raw: string): SanitizedUrlResult {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { ok: true, url: null, error: null };
  }

  // Strip ASCII control characters & whitespace before scheme inspection to block obfuscated payloads
  // eslint-disable-next-line no-control-regex
  const schemeProbe = trimmed.replace(/[\u0000-\u0020\u007f]+/g, '');
  const schemeMatch = /^([a-zA-Z][a-zA-Z0-9+.-]*):/.exec(schemeProbe);

  if (schemeMatch) {
    const scheme = schemeMatch[1].toLowerCase();
    if (DISALLOWED_URL_SCHEMES.has(scheme)) {
      return {
        ok: false,
        url: null,
        error: `Blocked unsafe "${scheme}:" link scheme`,
      };
    }
    if (!ALLOWED_URL_SCHEMES.has(scheme)) {
      return {
        ok: false,
        url: null,
        error: `Unsupported "${scheme}:" link scheme`,
      };
    }
    return { ok: true, url: trimmed, error: null };
  }

  // Bare domain like `example.com/docs` -> normalize to `https://`
  if (/^[a-z0-9.-]+\.[a-z]{2,}(\/|$|\?|#)/i.test(trimmed)) {
    return { ok: true, url: `https://${trimmed}`, error: null };
  }

  return {
    ok: false,
    url: null,
    error: 'Enter a valid http(s):// URL',
  };
}

export function formatSourceUrlLabel(url: string): string {
  try {
    const parsed = new URL(url);
    if (parsed.protocol === 'http:' || parsed.protocol === 'https:') {
      return parsed.hostname.replace(/^www\./i, '') || 'Link';
    }
    return parsed.protocol.replace(/:$/, '') || 'Link';
  } catch {
    return 'Link';
  }
}
