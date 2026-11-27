/**
 * Pure local calendar date helpers (`YYYY-MM-DD`, never UTC timestamps),
 * effort formatting, and safe source URL validation.
 */

export interface CalendarDateParts {
  year: number;
  month: number; // 1..=12
  day: number; // 1..=31
}

export interface MiniCalendarCell {
  iso: string;
  day: number;
  inMonth: boolean;
  isToday: boolean;
  isSelected: boolean;
}

export interface MiniCalendarMonth {
  label: string;
  year: number;
  month: number; // 1..=12
  cells: MiniCalendarCell[];
}

const MONTH_SHORT = [
  'Jan',
  'Feb',
  'Mar',
  'Apr',
  'May',
  'Jun',
  'Jul',
  'Aug',
  'Sep',
  'Oct',
  'Nov',
  'Dec',
] as const;

const MONTH_LONG = [
  'January',
  'February',
  'March',
  'April',
  'May',
  'June',
  'July',
  'August',
  'September',
  'October',
  'November',
  'December',
] as const;

export function isLeapYear(year: number): boolean {
  return (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
}

export function daysInMonth(year: number, month: number): number {
  switch (month) {
    case 1:
    case 3:
    case 5:
    case 7:
    case 8:
    case 10:
    case 12:
      return 31;
    case 4:
    case 6:
    case 9:
    case 11:
      return 30;
    case 2:
      return isLeapYear(year) ? 29 : 28;
    default:
      return 0;
  }
}

export function parseIsoDate(iso: string): CalendarDateParts | null {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(iso)) return null;
  const year = Number(iso.slice(0, 4));
  const month = Number(iso.slice(5, 7));
  const day = Number(iso.slice(8, 10));
  if (month < 1 || month > 12) return null;
  const maxDay = daysInMonth(year, month);
  if (day < 1 || day > maxDay) return null;
  return { year, month, day };
}

export function formatIsoDate(parts: CalendarDateParts): string {
  const y = String(parts.year).padStart(4, '0');
  const m = String(parts.month).padStart(2, '0');
  const d = String(parts.day).padStart(2, '0');
  return `${y}-${m}-${d}`;
}

export function makeIsoDate(year: number, month: number, day: number): string | null {
  if (!Number.isInteger(year) || !Number.isInteger(month) || !Number.isInteger(day)) return null;
  if (year < 1 || year > 9999 || month < 1 || month > 12) return null;
  if (day < 1 || day > daysInMonth(year, month)) return null;
  return formatIsoDate({ year, month, day });
}

/** 0 = Monday .. 6 = Sunday (ISO weekday index, matching `opending-core`). */
export function weekdayFromMonday(iso: string): number {
  const parts = parseIsoDate(iso);
  if (!parts) return 0;
  const dt = new Date(Date.UTC(parts.year, parts.month - 1, parts.day));
  const sun0 = dt.getUTCDay(); // 0 = Sun, 1 = Mon, ..., 6 = Sat
  return (sun0 + 6) % 7;
}

export function addDaysIso(iso: string, deltaDays: number): string | null {
  const parts = parseIsoDate(iso);
  if (!parts || !Number.isFinite(deltaDays)) return null;
  if (Math.abs(deltaDays) > 3_650_000) return null;
  const dt = new Date(Date.UTC(parts.year, parts.month - 1, parts.day + deltaDays));
  const year = dt.getUTCFullYear();
  if (year < 1 || year > 9999) return null;
  return formatIsoDate({
    year,
    month: dt.getUTCMonth() + 1,
    day: dt.getUTCDate(),
  });
}

export function addMonthsClampedIso(iso: string, deltaMonths: number): string | null {
  const parts = parseIsoDate(iso);
  if (!parts || !Number.isFinite(deltaMonths)) return null;
  if (Math.abs(deltaMonths) > 120_000) return null;
  const totalMonths = parts.year * 12 + (parts.month - 1) + deltaMonths;
  const year = Math.floor(totalMonths / 12);
  const month = ((totalMonths % 12) + 12) % 12 + 1;
  if (year < 1 || year > 9999) return null;
  const day = Math.min(parts.day, daysInMonth(year, month));
  return formatIsoDate({ year, month, day });
}

export function formatHumanDate(iso: string, todayIso: string): string {
  if (iso === todayIso) return 'Today';
  const tomorrow = addDaysIso(todayIso, 1);
  if (tomorrow && iso === tomorrow) return 'Tomorrow';
  const yesterday = addDaysIso(todayIso, -1);
  if (yesterday && iso === yesterday) return 'Yesterday';

  const parts = parseIsoDate(iso);
  const todayParts = parseIsoDate(todayIso);
  if (!parts) return iso;

  const monthLabel = MONTH_SHORT[parts.month - 1] ?? '';
  if (todayParts && parts.year === todayParts.year) {
    return `${monthLabel} ${parts.day}`;
  }
  return `${monthLabel} ${parts.day}, ${parts.year}`;
}

export function formatEffortMinutes(minutes: number | null): string {
  if (!minutes || minutes <= 0) return '';
  const hours = Math.floor(minutes / 60);
  const rem = minutes % 60;
  if (hours > 0 && rem > 0) return `${hours}h ${rem}m`;
  if (hours > 0) return `${hours}h`;
  return `${rem}m`;
}

export function buildMiniCalendarMonth(
  todayIso: string,
  monthOffset: number,
  selectedIso: string | null,
): MiniCalendarMonth {
  const baseParts = parseIsoDate(todayIso) ?? { year: 2026, month: 1, day: 1 };
  const totalMonths = baseParts.year * 12 + (baseParts.month - 1) + monthOffset;
  const year = Math.floor(totalMonths / 12);
  const month = ((totalMonths % 12) + 12) % 12 + 1;
  const firstIso = formatIsoDate({ year, month, day: 1 });
  const startDow = weekdayFromMonday(firstIso); // 0=Mon..6=Sun

  const cells: MiniCalendarCell[] = [];
  const startIso = addDaysIso(firstIso, -startDow) ?? firstIso;

  for (let i = 0; i < 42; i++) {
    const iso = addDaysIso(startIso, i) ?? firstIso;
    const parts = parseIsoDate(iso);
    cells.push({
      iso,
      day: parts?.day ?? 1,
      inMonth: parts?.month === month && parts?.year === year,
      isToday: iso === todayIso,
      isSelected: selectedIso === iso,
    });
  }

  return {
    label: `${MONTH_LONG[month - 1]} ${year}`,
    year,
    month,
    cells,
  };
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
