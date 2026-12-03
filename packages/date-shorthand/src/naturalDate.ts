import {
  addDaysIso,
  addMonthsClampedIso,
  daysInMonth,
  isValidIsoDate,
  makeIsoDate,
  parseIsoDateParts,
  weekdayFromMonday,
} from './date';

export type ParsedWhen =
  | { planning: { scheduled: string }; evening_intent: boolean }
  | { planning: 'active' | 'someday'; evening_intent: false };

const WEEKDAYS = [
  ['mon', 'monday'], ['tue', 'tues', 'tuesday'], ['wed', 'weds', 'wednesday'],
  ['thu', 'thur', 'thurs', 'thursday'], ['fri', 'friday'], ['sat', 'saturday'], ['sun', 'sunday'],
];
const MONTHS = [
  'january', 'february', 'march', 'april', 'may', 'june', 'july', 'august',
  'september', 'october', 'november', 'december',
];

function monthNumber(token: string): number {
  return token === 'sept' ? 9 : MONTHS.findIndex((month) => token === month || token === month.slice(0, 3)) + 1;
}

function dayOfMonth(token: string): number {
  const match = /^(\d{1,2})(st|nd|rd|th)?$/.exec(token);
  if (!match) return 0;
  const day = Number(match[1]);
  const suffix = day >= 11 && day <= 13 ? 'th' : (['th', 'st', 'nd', 'rd'][day % 10] ?? 'th');
  return day >= 1 && day <= 31 && (!match[2] || match[2] === suffix) ? day : 0;
}

function monthDay(tokens: string[], todayIso: string, todayYear: number): string | null {
  const [first, second, year] = tokens;
  if (year !== undefined && !/^\d{4}$/.test(year)) return null;
  const secondWord = year === undefined ? second : second.replace(/,$/, '');
  const firstMonth = monthNumber(first);
  const month = firstMonth || monthNumber(secondWord);
  const day = dayOfMonth(firstMonth ? secondWord : first);
  if (!month || !day) return null;
  if (year !== undefined) return makeIsoDate(Number(year), month, day);

  const date = makeIsoDate(todayYear, month, day);
  if (date && date >= todayIso) return date;
  if (month !== 2 || day !== 29) return date && makeIsoDate(todayYear + 1, month, day);
  // Feb 29 can skip eight years across a non-leap century.
  for (let year = todayYear + 1; year <= Math.min(todayYear + 8, 9999); year += 1) {
    const leapDay = makeIsoDate(year, 2, 29);
    if (leapDay) return leapDay;
  }
  return null;
}

function scheduled(date: string | null, evening = false): ParsedWhen | null {
  return date === null ? null : { planning: { scheduled: date }, evening_intent: evening };
}

/**
 * Date-only preview grammar from opending-core::parser. Reminder wall times
 * and commit-time interpretation remain in Rust; UI aliases belong in adapters.
 */
export function parseNaturalDate(input: string, todayIso: string): ParsedWhen | null {
  const today = parseIsoDateParts(todayIso);
  if (!today) return null;
  const text = input.trim().toLowerCase().replace(/\s+/g, ' ');
  switch (text) {
    case 'today': return scheduled(todayIso);
    case 'tonight':
    case 'this evening': return scheduled(todayIso, true);
    case 'tomorrow':
    case 'tmr':
    case 'tmrw': return scheduled(addDaysIso(todayIso, 1));
    case 'someday': return { planning: 'someday', evening_intent: false };
    case 'anytime': return { planning: 'active', evening_intent: false };
    case 'eom': return scheduled(makeIsoDate(today.year, today.month, daysInMonth(today.year, today.month)));
    case 'next month': return scheduled(addMonthsClampedIso(todayIso, 1));
  }
  if (isValidIsoDate(text)) return scheduled(text);

  const offset = /^(?:\+|in )(\d+)([dwm])$/.exec(text) ??
    /^in (\d+) (d(?:ays?)?|w(?:ks?|eeks?)?|m(?:os?|onths?)?)$/.exec(text);
  if (offset) {
    const count = Number(offset[1]);
    if (offset[2][0] === 'm') return scheduled(addMonthsClampedIso(todayIso, count));
    return scheduled(addDaysIso(todayIso, offset[2][0] === 'w' ? count * 7 : count));
  }

  const tokens = text.split(' ');
  const [first, second] = tokens;
  const weekday = WEEKDAYS.findIndex((names) => names.includes(second ?? first));
  const todayIndex = weekdayFromMonday(todayIso) ?? 0;
  if (text === 'eow') return scheduled(addDaysIso(todayIso, (4 + 7 - todayIndex) % 7));
  if (tokens.length === 1 && weekday !== -1) {
    return scheduled(addDaysIso(todayIso, (weekday + 7 - todayIndex) % 7 || 7));
  }
  if (tokens.length === 2) {
    const day = second === 'weekend' ? 5 : weekday;
    if (first === 'this' && day !== -1) return scheduled(addDaysIso(todayIso, (day + 7 - todayIndex) % 7));
    if (first === 'next' && (second === 'week' || day !== -1)) {
      return scheduled(addDaysIso(todayIso, 7 - todayIndex + (second === 'week' ? 0 : day)));
    }
  }
  return tokens.length === 2 || tokens.length === 3 ? scheduled(monthDay(tokens, todayIso, today.year)) : null;
}
