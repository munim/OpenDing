/** Gregorian calendar dates, not instants. The ISO wire range is 0000..9999. */
export interface CalendarDateParts {
  year: number;
  month: number;
  day: number;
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
  month: number;
  cells: MiniCalendarCell[];
}

export function isLeapYear(year: number): boolean {
  return year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
}

export function daysInMonth(year: number, month: number): number {
  if (!Number.isInteger(month) || month < 1 || month > 12) return 0;
  if (month === 2) return isLeapYear(year) ? 29 : 28;
  return [4, 6, 9, 11].includes(month) ? 30 : 31;
}

function isValidDateParts(year: number, month: number, day: number): boolean {
  return (
    Number.isInteger(year) && year >= 0 && year <= 9999 &&
    Number.isInteger(day) && day >= 1 && day <= daysInMonth(year, month)
  );
}

export function parseIsoDateParts(iso: string): CalendarDateParts | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso);
  if (!match) return null;
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  return isValidDateParts(year, month, day) ? { year, month, day } : null;
}

export function isValidIsoDate(iso: string): boolean {
  return parseIsoDateParts(iso) !== null;
}

/** Formats already validated parts. Use makeIsoDate to validate raw components. */
export function formatIsoDate({ year, month, day }: CalendarDateParts): string {
  return `${String(year).padStart(4, '0')}-${String(month).padStart(2, '0')}-${String(day).padStart(2, '0')}`;
}

export function makeIsoDate(year: number, month: number, day: number): string | null {
  return isValidDateParts(year, month, day) ? formatIsoDate({ year, month, day }) : null;
}

/** Reads the user's local calendar day from an instant. */
export function formatLocalIsoDate(date: Date): string | null {
  return makeIsoDate(date.getFullYear(), date.getMonth() + 1, date.getDate());
}

export function addDaysToLocalDate(date: Date, deltaDays: number): string | null {
  const iso = formatLocalIsoDate(date);
  return iso === null ? null : addDaysIso(iso, deltaDays);
}

// UTC is only an arithmetic frame. setUTCFullYear avoids Date.UTC's 1900 offset for years 0–99.
function utcCalendarDate({ year, month, day }: CalendarDateParts): Date {
  const date = new Date(0);
  date.setUTCFullYear(year, month - 1, day);
  return date;
}

/** 0 = Monday, 6 = Sunday. Invalid ISO dates return null. */
export function weekdayFromMonday(iso: string): number | null {
  const parts = parseIsoDateParts(iso);
  return parts ? (utcCalendarDate(parts).getUTCDay() + 6) % 7 : null;
}

export function addDaysIso(iso: string, deltaDays: number): string | null {
  const parts = parseIsoDateParts(iso);
  if (!parts || !Number.isSafeInteger(deltaDays)) return null;
  const date = utcCalendarDate(parts);
  date.setUTCDate(parts.day + deltaDays);
  return makeIsoDate(date.getUTCFullYear(), date.getUTCMonth() + 1, date.getUTCDate());
}

export function addMonthsClampedIso(iso: string, deltaMonths: number): string | null {
  const parts = parseIsoDateParts(iso);
  if (!parts || !Number.isSafeInteger(deltaMonths)) return null;
  const totalMonths = parts.year * 12 + parts.month - 1 + deltaMonths;
  if (totalMonths < 0 || totalMonths >= 120_000) return null;
  const year = Math.floor(totalMonths / 12);
  const month = totalMonths % 12 + 1;
  return makeIsoDate(year, month, Math.min(parts.day, daysInMonth(year, month)));
}

/** Signed calendar-day difference (target - base), independent of DST. */
export function diffIsoDateDays(targetIso: string, baseIso: string): number | null {
  const target = parseIsoDateParts(targetIso);
  const base = parseIsoDateParts(baseIso);
  if (!target || !base) return null;
  return (utcCalendarDate(target).getTime() - utcCalendarDate(base).getTime()) / 86_400_000;
}

export function formatShortDate(iso: string, locales?: string | string[]): string {
  const parts = parseIsoDateParts(iso);
  return parts ? utcCalendarDate(parts).toLocaleDateString(locales, {
    timeZone: 'UTC', month: 'short', day: 'numeric',
  }) : iso;
}

export function formatHumanDate(iso: string, todayIso: string): string {
  const parts = parseIsoDateParts(iso);
  if (!parts) return iso;
  if (iso === todayIso) return 'Today';
  if (iso === addDaysIso(todayIso, 1)) return 'Tomorrow';
  if (iso === addDaysIso(todayIso, -1)) return 'Yesterday';
  const short = formatShortDate(iso, 'en-US');
  return parts.year === parseIsoDateParts(todayIso)?.year ? short : `${short}, ${parts.year}`;
}

/** Monday-first six-week grid; omits cells outside the ISO wire range. */
export function buildMiniCalendarMonth(
  todayIso: string,
  monthOffset: number,
  selectedIso: string | null,
): MiniCalendarMonth | null {
  if (!isValidIsoDate(todayIso)) return null;
  const firstIso = addMonthsClampedIso(`${todayIso.slice(0, 7)}-01`, monthOffset);
  if (!firstIso) return null;
  const parts = parseIsoDateParts(firstIso)!;
  const start = -(weekdayFromMonday(firstIso) ?? 0);
  const monthPrefix = firstIso.slice(0, 7);
  const cells: MiniCalendarCell[] = [];
  for (let offset = start; offset < start + 42; offset += 1) {
    const iso = addDaysIso(firstIso, offset);
    if (!iso) continue;
    cells.push({
      iso,
      day: Number(iso.slice(8)),
      inMonth: iso.startsWith(monthPrefix),
      isToday: iso === todayIso,
      isSelected: iso === selectedIso,
    });
  }
  const month = utcCalendarDate(parts).toLocaleDateString('en-US', { timeZone: 'UTC', month: 'long' });
  return { label: `${month} ${parts.year}`, year: parts.year, month: parts.month, cells };
}
