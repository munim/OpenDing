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

function pad2(n: number): string {
  return String(n).padStart(2, '0');
}

export function formatLocalIsoDate(date: Date): string {
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}`;
}

export function addDaysToLocalDate(base: Date, days: number): string {
  const d = new Date(base.getFullYear(), base.getMonth(), base.getDate() + days);
  return formatLocalIsoDate(d);
}

function isValidIsoDate(iso: string): boolean {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso);
  if (!match) {
    return false;
  }
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  if (month < 1 || month > 12 || day < 1 || day > 31) {
    return false;
  }
  const d = new Date(Date.UTC(year, month - 1, day));
  return (
    d.getUTCFullYear() === year &&
    d.getUTCMonth() === month - 1 &&
    d.getUTCDate() === day
  );
}

function parseDurationToken(raw: string): number | null {
  const lower = raw.toLowerCase();
  const compound = /^~(\d+)h(\d+)m$/.exec(lower);
  if (compound) {
    const hours = Number(compound[1]);
    const mins = Number(compound[2]);
    const total = hours * 60 + mins;
    return total > 0 && total <= 24 * 60 ? total : null;
  }

  const single = /^~(\d+(?:\.\d+)?)(m|min|mins|h|hr|hrs)$/.exec(lower);
  if (!single) {
    return null;
  }
  const amount = Number(single[1]);
  if (!Number.isFinite(amount) || amount <= 0) {
    return null;
  }
  const unit = single[2];
  const minutes = unit.startsWith('h') ? Math.round(amount * 60) : Math.round(amount);
  return minutes > 0 && minutes <= 24 * 60 ? minutes : null;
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
 * Non-token words (including URLs and emails like user@example.com) remain untouched.
 */
export function parseInlineShorthand(
  rawInput: string,
  referenceDate: Date = new Date(),
): ParsedClipShorthand {
  const trimmed = rawInput.trim();
  if (!trimmed) {
    return {
      title: '',
      when: null,
      deadline: null,
      tags: [],
      project: null,
      estimateMinutes: null,
    };
  }

  let working = trimmed;
  let project: string | null = null;

  // Handle quoted project names first: @"Q4 Launch"
  working = working.replace(/(^|\s)@"([^"]{1,64})"(?=\s|$)/g, (match, prefix: string, name: string) => {
    const clean = name.trim();
    if (!clean) {
      return match;
    }
    project = clean;
    return prefix;
  });

  const tokens = working.split(/\s+/).filter(Boolean);
  const kept: string[] = [];
  let when: ParsedWhen | null = null;
  let deadline: string | null = null;
  const tags: string[] = [];
  const seenTags = new Set<string>();
  let estimateMinutes: number | null = null;

  const todayIso = formatLocalIsoDate(referenceDate);
  const tomorrowIso = addDaysToLocalDate(referenceDate, 1);

  for (const token of tokens) {
    const lower = token.toLowerCase();

    if (lower === 'tomorrow' || lower === 'tmr') {
      when = { kind: 'tomorrow', date: tomorrowIso, evening: false, token };
      continue;
    }

    if (lower === 'tonight') {
      when = { kind: 'tonight', date: todayIso, evening: true, token };
      continue;
    }

    if (lower === 'today') {
      when = { kind: 'today', date: todayIso, evening: false, token };
      continue;
    }

    if (lower === 'someday') {
      when = { kind: 'someday', date: null, evening: false, token };
      continue;
    }

    if (token.startsWith('!')) {
      const candidate = token.slice(1);
      if (isValidIsoDate(candidate)) {
        deadline = candidate;
        continue;
      }
    }

    if (token.startsWith('~')) {
      const parsedMinutes = parseDurationToken(token);
      if (parsedMinutes !== null) {
        estimateMinutes = parsedMinutes;
        continue;
      }
    }

    if (/^#[\p{L}\p{N}_/-]{1,48}$/u.test(token)) {
      const tagName = token.slice(1);
      const key = tagName.toLowerCase();
      if (!seenTags.has(key)) {
        seenTags.add(key);
        tags.push(tagName);
      }
      continue;
    }

    if (/^@[\p{L}\p{N}_/-]{1,64}$/u.test(token)) {
      project = token.slice(1);
      continue;
    }

    kept.push(token);
  }

  return {
    title: kept.join(' ').trim(),
    when,
    deadline,
    tags,
    project,
    estimateMinutes,
  };
}
