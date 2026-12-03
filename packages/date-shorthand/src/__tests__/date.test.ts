import { describe, expect, it } from 'vitest';
import visibility from '../../../../contracts/vectors/01-list-visibility.json';
import recurrence from '../../../../contracts/vectors/03-recurrence.json';
import {
  addDaysIso,
  addDaysToLocalDate,
  addMonthsClampedIso,
  buildMiniCalendarMonth,
  daysInMonth,
  diffIsoDateDays,
  formatHumanDate,
  formatLocalIsoDate,
  formatShortDate,
  isLeapYear,
  isValidIsoDate,
  makeIsoDate,
  parseIsoDateParts,
  parseNaturalDate,
  weekdayFromMonday,
} from '@opending/date-shorthand';

describe('local Gregorian calendar', () => {
  it('uses the captured local day, then does timezone/DST-independent arithmetic', () => {
    const beforeDst = new Date(2024, 2, 9, 23, 45);
    expect(formatLocalIsoDate(beforeDst)).toBe('2024-03-09');
    const afterDst = addDaysToLocalDate(beforeDst, 2);
    expect(afterDst).toBe('2024-03-11');
    expect(diffIsoDateDays(afterDst!, '2024-03-09')).toBe(2);
    expect(diffIsoDateDays('2024-11-02', '2024-11-04')).toBe(-2);
    expect(formatLocalIsoDate(new Date(NaN))).toBeNull();
  });

  it('validates strictly and handles years below 100 without a 1900 offset', () => {
    expect(parseIsoDateParts('0000-02-29')).toEqual({ year: 0, month: 2, day: 29 });
    expect(makeIsoDate(42, 1, 2)).toBe('0042-01-02');
    expect(addDaysIso('0099-12-31', 1)).toBe('0100-01-01');
    expect(weekdayFromMonday('0001-01-01')).toBe(0);
    expect(isLeapYear(1900)).toBe(false);
    expect(daysInMonth(2000, 2)).toBe(29);
    expect(daysInMonth(2000, 13)).toBe(0);
    for (const invalid of ['1900-02-29', '2026-02-30', '2026-2-01', ' 2026-02-01', '2026-02-01\n']) {
      expect(isValidIsoDate(invalid)).toBe(false);
      expect(diffIsoDateDays(invalid, '2026-02-01')).toBeNull();
    }
    expect(addDaysIso('0000-01-01', -1)).toBeNull();
    expect(addDaysIso('9999-12-31', 1)).toBeNull();
    expect(addDaysIso('2024-01-01', 1.5)).toBeNull();
    expect(addMonthsClampedIso('2024-01-01', 0.5)).toBeNull();
    expect(addMonthsClampedIso('2024-03-31', -1)).toBe('2024-02-29');
  });

  it('formats date-only labels and builds a Monday-first 42-cell mini calendar', () => {
    expect(formatShortDate('2026-11-27', 'en-US')).toBe('Nov 27');
    const today = '2026-11-27';
    expect(formatHumanDate(today, today)).toBe('Today');
    expect(formatHumanDate('2026-11-28', today)).toBe('Tomorrow');
    expect(formatHumanDate('2026-11-26', today)).toBe('Yesterday');
    expect(formatHumanDate('2027-01-02', today)).toBe('Jan 2, 2027');
    const calendar = buildMiniCalendarMonth(today, 0, '2026-11-29')!;
    expect(calendar).toMatchObject({ label: 'November 2026', year: 2026, month: 11 });
    expect(calendar.cells).toHaveLength(42);
    expect(calendar.cells[0]).toMatchObject({ iso: '2026-10-26', inMonth: false });
    expect(calendar.cells.find((cell) => cell.isToday)?.iso).toBe(today);
    expect(calendar.cells.find((cell) => cell.isSelected)?.iso).toBe('2026-11-29');
    expect(buildMiniCalendarMonth('not a date', 0, null)).toBeNull();
  });
});

describe('date arithmetic from core contract vectors', () => {
  // Reuse date inputs/outputs only; recurrence and list visibility remain core behavior.
  it.each([
    ['rec-03-monthly-day31-clamping-non-leap', 1],
    ['rec-04-monthly-day31-clamping-leap-year', 1],
    ['rec-05-yearly-leap-day-feb29', 12],
  ])('matches one clamped calendar offset in %s', (id, months) => {
    const { input, expected } = recurrence.cases.find((fixture) => fixture.id === id)!;
    const next = expected.occurrences[1].occurrence_date;
    expect(addMonthsClampedIso(input.anchor_date, months)).toBe(next);
    expect(parseNaturalDate(`in ${months} months`, input.anchor_date)?.planning).toEqual({ scheduled: next });
  });

  it('resolves tomorrow and tonight on either side of the midnight rollover', () => {
    const { input } = visibility.cases.find((fixture) => fixture.id === 'lv-05-midnight-rollover-this-evening')!;
    expect(diffIsoDateDays(input.rollover_to_date!, input.today)).toBe(1);
    expect(parseNaturalDate('tomorrow', input.today)?.planning).toEqual({ scheduled: input.rollover_to_date });
    expect(parseNaturalDate('tonight', input.rollover_to_date!)).toEqual({
      planning: { scheduled: input.rollover_to_date }, evening_intent: true,
    });
  });
});

describe('natural date preview', () => {
  const today = '2026-11-25'; // Wednesday
  it.each([
    ['today', today], ['tmrw', '2026-11-26'], ['fri', '2026-11-27'], ['WEDS', '2026-12-02'],
    ['this wed', today], ['next fri', '2026-12-04'], ['next week', '2026-11-30'],
    ['this weekend', '2026-11-28'], ['next weekend', '2026-12-05'],
    ['+3d', '2026-11-28'], ['in 2w', '2026-12-09'], ['in 2 weeks', '2026-12-09'],
    ['eow', '2026-11-27'], ['eom', '2026-11-30'], ['next month', '2026-12-25'],
    ['Dec 2nd', '2026-12-02'], ['15 Nov', '2027-11-15'], ['Feb 29', '2028-02-29'],
    ['Nov 15th, 2025', '2025-11-15'], ['15th November, 2025', '2025-11-15'],
    ['2027-04-04', '2027-04-04'],
  ])('resolves %s', (text, iso) => {
    expect(parseNaturalDate(text, today)).toEqual({ planning: { scheduled: iso }, evening_intent: false });
  });

  it('distinguishes evening and planning buckets from invalid input', () => {
    expect(parseNaturalDate('  This\tEvening ', today)).toEqual({ planning: { scheduled: today }, evening_intent: true });
    expect(parseNaturalDate('someday', today)).toEqual({ planning: 'someday', evening_intent: false });
    expect(parseNaturalDate('anytime', today)).toEqual({ planning: 'active', evening_intent: false });
    expect(parseNaturalDate('feb 29', '2096-03-01')?.planning).toEqual({ scheduled: '2104-02-29' });
    for (const invalid of ['', 'constructor', 'next constructor', 'dec 2th', '2026-02-29', 'feb 29 2027', 'tomorrow 9am']) {
      expect(parseNaturalDate(invalid, today)).toBeNull();
    }
    expect(parseNaturalDate('today', '2026-02-30')).toBeNull();
  });
});
