import {
  addDaysToLocalDate as addCalendarDays,
  formatLocalIsoDate as formatCalendarDate,
  parseDurationToken,
  parseIsoDateParts,
  parseNaturalDate,
  parseTagToken,
  scanShorthandSegments,
} from '@opending/date-shorthand';

export type ParsedWhen =
  | { kind: 'today'; date: string; evening: false; token: string }
  | { kind: 'tonight'; date: string; evening: true; token: string }
  | { kind: 'tomorrow'; date: string; evening: false; token: string }
  | { kind: 'someday'; date: null; evening: false; token: string };

export interface ParsedClipShorthand {
  title: string;
  when: ParsedWhen | null;
  deadline: string | null;
  tags: string[];
  project: string | null;
  estimateMinutes: number | null;
}

// Keep the legacy string return type when the shared calendar rejects a date.
const INVALID_DATE = 'NaN-NaN-NaN';

export function formatLocalIsoDate(date: Date): string {
  return formatCalendarDate(date) ?? INVALID_DATE;
}

export function addDaysToLocalDate(base: Date, days: number): string {
  return addCalendarDays(base, days) ?? INVALID_DATE;
}

function parseWhenToken(token: string, todayIso: string): ParsedWhen | null {
  const lower = token.toLowerCase();
  const kind = lower === 'tmr' ? 'tomorrow' : lower;
  if (kind === 'someday') return { kind, date: null, evening: false, token };
  // Clipper only consumes these standalone words, not the Web capture grammar.
  if (kind !== 'today' && kind !== 'tonight' && kind !== 'tomorrow') return null;

  const planning = parseNaturalDate(kind, todayIso)?.planning;
  const date = typeof planning === 'object' ? planning.scheduled : INVALID_DATE;
  return kind === 'tonight'
    ? { kind, date, evening: true, token }
    : { kind, date, evening: false, token };
}

export function formatDuration(minutes: number): string {
  if (minutes < 60) {
    return `${minutes}m`;
  }
  const hrs = Math.floor(minutes / 60);
  const rem = minutes % 60;
  return rem === 0 ? `${hrs}h` : `${hrs}h ${rem}m`;
}

/**
 * Parses inline OpenDing shorthand tokens out of a clip title:
 * - `tomorrow` / `tmr`, `tonight`, `today`, `someday`
 * - `!YYYY-MM-DD` (deadline)
 * - `#tag` (repeatable, deduplicated)
 * - `~15m`, `~1h`, `~1.5h`, `~2h30m` (duration estimate)
 * - `@project` or `@"Project Name"` (destination project)
 *
 * Quoted literals, URLs, emails, and other non-token words remain in the title.
 */
export function parseInlineShorthand(
  rawInput: string,
  referenceDate: Date = new Date(),
): ParsedClipShorthand {
  const kept: string[] = [];
  let when: ParsedWhen | null = null;
  let deadline: string | null = null;
  const tags: string[] = [];
  const seenTags = new Set<string>();
  let estimateMinutes: number | null = null;
  let quotedProject: string | null = null;
  let bareProject: string | null = null;
  const todayIso = formatLocalIsoDate(referenceDate);

  for (const { text: token, kind } of scanShorthandSegments(rawInput.trim())) {
    if (kind === 'quoted-destination') {
      const name = token.slice(2, -1);
      const clean = name.trim();
      if (clean && name.length <= 64 && !name.includes('"')) {
        quotedProject = clean;
        continue;
      }
    }
    if (kind !== 'word') {
      kept.push(token);
      continue;
    }

    const parsedWhen = parseWhenToken(token, todayIso);
    if (parsedWhen) {
      when = parsedWhen;
      continue;
    }

    if (token.startsWith('!')) {
      const candidate = token.slice(1);
      const parts = parseIsoDateParts(candidate);
      // Preserve Clipper's deadline range; the shared calendar also accepts 0000–0099.
      if (parts && parts.year >= 100) {
        deadline = candidate;
        continue;
      }
    }

    if (token.startsWith('~')) {
      const parsedMinutes = parseDurationToken(token, 'clipper');
      if (parsedMinutes !== null) {
        estimateMinutes = parsedMinutes;
        continue;
      }
    }

    const tagName = parseTagToken(token);
    if (tagName && [...tagName].length <= 48) {
      const key = tagName.toLowerCase();
      if (!seenTags.has(key)) {
        seenTags.add(key);
        tags.push(tagName);
      }
      continue;
    }

    if (/^@[\p{L}\p{N}_/-]{1,64}$/u.test(token)) {
      bareProject = token.slice(1);
      continue;
    }

    kept.push(token);
  }

  return {
    title: kept.join(' '),
    when,
    deadline,
    tags,
    // As before, a bare destination takes precedence over a quoted one.
    project: bareProject ?? quotedProject,
    estimateMinutes,
  };
}
