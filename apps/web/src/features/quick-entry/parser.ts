/**
 * Deterministic, boundary-safe Quick Entry token absorber, natural-language date
 * parser, and multi-line paste splitter matching `opending-core::parser`.
 *
 * Key invariants:
 * - Zero premature absorption while typing: live mode only absorbs whitespace-terminated tokens.
 * - Preserves double-quoted literals (`"..."`) and URLs (`https://example.com#anchor`) verbatim.
 * - Deterministic local calendar math (`YYYY-MM-DD`, never UTC timestamps).
 */

import {
  addDaysIso,
  addMonthsClampedIso,
  daysInMonth,
  isLeapYear,
  makeIsoDate,
  parseIsoDate,
  weekdayFromMonday,
} from './dateUtils';
import type {
  AreaMatchRef,
  CaptureAbsorptionResult,
  ExtractedCaptureToken,
  ProjectMatchRef,
  QuickEntryDefaultDest,
  QuickEntryWhen,
} from './types';

interface RawSegment {
  text: string;
  start: number;
  end: number;
  quoted: boolean;
  terminatedByWhitespace: boolean;
}

const WEEKDAY_MAP: Record<string, number> = {
  mon: 0,
  monday: 0,
  tue: 1,
  tues: 1,
  tuesday: 1,
  wed: 2,
  weds: 2,
  wednesday: 2,
  thu: 3,
  thur: 3,
  thurs: 3,
  thursday: 3,
  fri: 4,
  friday: 4,
  sat: 5,
  saturday: 5,
  sun: 6,
  sunday: 6,
};

const MONTH_MAP: Record<string, number> = {
  jan: 1,
  january: 1,
  feb: 2,
  february: 2,
  mar: 3,
  march: 3,
  apr: 4,
  april: 4,
  may: 5,
  jun: 6,
  june: 6,
  jul: 7,
  july: 7,
  aug: 8,
  august: 8,
  sep: 9,
  sept: 9,
  september: 9,
  oct: 10,
  october: 10,
  nov: 11,
  november: 11,
  dec: 12,
  december: 12,
};

function isWhitespace(ch: string): boolean {
  return /\s/.test(ch);
}

function isUrlLike(token: string): boolean {
  const lower = token.toLowerCase();
  if (
    lower.startsWith('http://') ||
    lower.startsWith('https://') ||
    lower.startsWith('ftp://') ||
    lower.startsWith('ftps://') ||
    lower.startsWith('file://') ||
    lower.startsWith('mailto:') ||
    lower.startsWith('www.')
  ) {
    return true;
  }
  const idx = lower.indexOf('://');
  if (idx > 0 && idx + 3 < lower.length) {
    const scheme = lower.slice(0, idx);
    return /^[a-z0-9+.-]+$/.test(scheme);
  }
  return false;
}

function scanSegments(input: string): RawSegment[] {
  const segments: RawSegment[] = [];
  let i = 0;
  const len = input.length;

  while (i < len) {
    while (i < len && isWhitespace(input[i])) {
      i += 1;
    }
    if (i >= len) break;

    const start = i;

    // Double-quoted literal: `"..."`
    if (input[i] === '"') {
      i += 1;
      let closed = false;
      while (i < len) {
        const ch = input[i];
        i += 1;
        if (ch === '"') {
          closed = true;
          break;
        }
      }
      if (closed) {
        while (i < len && !isWhitespace(input[i])) {
          i += 1;
        }
      }
      const end = i;
      const terminatedByWhitespace = i < len && isWhitespace(input[i]);
      segments.push({
        text: input.slice(start, end),
        start,
        end,
        quoted: true,
        terminatedByWhitespace,
      });
      continue;
    }

    // Quoted project form: `@"Project Name"`
    if (input[i] === '@' && i + 1 < len && input[i + 1] === '"') {
      i += 2;
      while (i < len) {
        const ch = input[i];
        i += 1;
        if (ch === '"') break;
      }
      while (i < len && !isWhitespace(input[i])) {
        i += 1;
      }
      const end = i;
      const terminatedByWhitespace = i < len && isWhitespace(input[i]);
      segments.push({
        text: input.slice(start, end),
        start,
        end,
        quoted: false,
        terminatedByWhitespace,
      });
      continue;
    }

    while (i < len && !isWhitespace(input[i])) {
      i += 1;
    }
    const end = i;
    const terminatedByWhitespace = i < len && isWhitespace(input[i]);
    segments.push({
      text: input.slice(start, end),
      start,
      end,
      quoted: false,
      terminatedByWhitespace,
    });
  }

  return segments;
}

function parseTagToken(token: string): string | null {
  if (!token.startsWith('#') || token.length < 2) return null;
  const name = token.slice(1);
  if (/^[\p{L}\p{N}_/-]+$/u.test(name)) {
    return name;
  }
  return null;
}

export function parseEffortToken(token: string): number | null {
  if (!token.startsWith('~') || token.length < 2) return null;
  const lower = token.slice(1).toLowerCase();

  const hIdx = lower.indexOf('h');
  if (hIdx !== -1) {
    const hoursStr = lower.slice(0, hIdx);
    if (!/^\d+$/.test(hoursStr)) return null;
    const hours = Number(hoursStr);
    let afterH = lower.slice(hIdx + 1);
    if (afterH.startsWith('rs')) afterH = afterH.slice(2);
    else if (afterH.startsWith('r')) afterH = afterH.slice(1);

    let mins = 0;
    if (afterH.length > 0) {
      let mPart: string | null = null;
      if (afterH.endsWith('mins')) mPart = afterH.slice(0, -4);
      else if (afterH.endsWith('min')) mPart = afterH.slice(0, -3);
      else if (afterH.endsWith('m')) mPart = afterH.slice(0, -1);
      if (!mPart || !/^\d+$/.test(mPart)) return null;
      mins = Number(mPart);
    }

    const total = hours * 60 + mins;
    if (total <= 0 || total > 65535) return null;
    return total;
  }

  let minsStr: string | null = null;
  if (lower.endsWith('mins')) minsStr = lower.slice(0, -4);
  else if (lower.endsWith('min')) minsStr = lower.slice(0, -3);
  else if (lower.endsWith('m')) minsStr = lower.slice(0, -1);
  if (!minsStr || !/^\d+$/.test(minsStr)) return null;
  const mins = Number(minsStr);
  if (mins <= 0 || mins > 65535) return null;
  return mins;
}

function parseDayOfMonth(token: string, allowTrailingComma: boolean): number | null {
  const trimmed = allowTrailingComma && token.endsWith(',') ? token.slice(0, -1) : token;
  if (!trimmed) return null;

  let digits = trimmed;
  let suffix: string | null = null;
  for (const s of ['st', 'nd', 'rd', 'th']) {
    if (trimmed.endsWith(s)) {
      digits = trimmed.slice(0, -2);
      suffix = s;
      break;
    }
  }

  if (!/^\d{1,2}$/.test(digits)) return null;
  const day = Number(digits);
  if (day < 1 || day > 31) return null;

  if (suffix) {
    const expected =
      day === 1 || day === 21 || day === 31
        ? 'st'
        : day === 2 || day === 22
          ? 'nd'
          : day === 3 || day === 23
            ? 'rd'
            : 'th';
    if (suffix !== expected) return null;
  }

  return day;
}

function parseYear(token: string): number | null {
  if (!/^\d{4}$/.test(token)) return null;
  return Number(token);
}

function resolveMonthDayRollover(month: number, day: number, todayIso: string): string | null {
  const today = parseIsoDate(todayIso);
  if (!today) return null;

  if (month === 2 && day === 29) {
    for (let offset = 0; offset <= 8; offset++) {
      const candidateYear = today.year + offset;
      if (isLeapYear(candidateYear)) {
        const candidate = makeIsoDate(candidateYear, 2, 29);
        if (candidate && candidate >= todayIso) return candidate;
      }
    }
    return null;
  }

  const thisYear = makeIsoDate(today.year, month, day);
  if (!thisYear) return null;
  if (thisYear >= todayIso) return thisYear;
  return makeIsoDate(today.year + 1, month, day);
}

function applyOffset(todayIso: string, count: number, unit: 'd' | 'w' | 'm'): string | null {
  if (!Number.isInteger(count) || count < 0 || count > 100_000) return null;
  if (unit === 'd') return addDaysIso(todayIso, count);
  if (unit === 'w') return addDaysIso(todayIso, count * 7);
  return addMonthsClampedIso(todayIso, count);
}

function parseCompactOffset(token: string, todayIso: string): string | null {
  if (token.length < 2) return null;
  const unit = token[token.length - 1];
  if (unit !== 'd' && unit !== 'w' && unit !== 'm') return null;
  const numStr = token.slice(0, -1);
  if (!/^\d+$/.test(numStr)) return null;
  return applyOffset(todayIso, Number(numStr), unit);
}

function parseCountUnitOffset(
  countStr: string,
  unitStr: string,
  todayIso: string,
): string | null {
  if (!/^\d+$/.test(countStr)) return null;
  const count = Number(countStr);
  let unit: 'd' | 'w' | 'm' | null = null;
  if (unitStr === 'd' || unitStr === 'day' || unitStr === 'days') unit = 'd';
  else if (
    unitStr === 'w' ||
    unitStr === 'wk' ||
    unitStr === 'wks' ||
    unitStr === 'week' ||
    unitStr === 'weeks'
  ) {
    unit = 'w';
  } else if (
    unitStr === 'm' ||
    unitStr === 'mo' ||
    unitStr === 'mos' ||
    unitStr === 'month' ||
    unitStr === 'months'
  ) {
    unit = 'm';
  }
  if (!unit) return null;
  return applyOffset(todayIso, count, unit);
}

function parseSingleDateToken(token: string, todayIso: string): QuickEntryWhen | null {
  if (token === 'today') {
    return { planning: { scheduled: todayIso }, evening_intent: false };
  }
  if (token === 'tonight') {
    return { planning: { scheduled: todayIso }, evening_intent: true };
  }
  if (token === 'tomorrow' || token === 'tmr' || token === 'tmrw') {
    const next = addDaysIso(todayIso, 1);
    return next ? { planning: { scheduled: next }, evening_intent: false } : null;
  }
  if (token === 'someday') {
    return { planning: 'someday', evening_intent: false };
  }
  if (token === 'anytime') {
    return { planning: 'active', evening_intent: false };
  }
  if (token === 'eow') {
    const todayIdx = weekdayFromMonday(todayIso);
    const offset = (4 + 7 - todayIdx) % 7;
    const date = addDaysIso(todayIso, offset);
    return date ? { planning: { scheduled: date }, evening_intent: false } : null;
  }
  if (token === 'eom') {
    const parts = parseIsoDate(todayIso);
    if (!parts) return null;
    const date = makeIsoDate(parts.year, parts.month, daysInMonth(parts.year, parts.month));
    return date ? { planning: { scheduled: date }, evening_intent: false } : null;
  }

  if (token.length === 10 && parseIsoDate(token)) {
    return { planning: { scheduled: token }, evening_intent: false };
  }

  if (token.startsWith('+')) {
    const date = parseCompactOffset(token.slice(1), todayIso);
    return date ? { planning: { scheduled: date }, evening_intent: false } : null;
  }

  if (token in WEEKDAY_MAP) {
    const todayIdx = weekdayFromMonday(todayIso);
    const targetIdx = WEEKDAY_MAP[token];
    const delta = (targetIdx + 7 - todayIdx) % 7;
    const offset = delta === 0 ? 7 : delta;
    const date = addDaysIso(todayIso, offset);
    return date ? { planning: { scheduled: date }, evening_intent: false } : null;
  }

  return null;
}

function parseTwoDateTokens(
  first: string,
  second: string,
  todayIso: string,
): QuickEntryWhen | null {
  if (first === 'this') {
    if (second === 'evening') {
      return { planning: { scheduled: todayIso }, evening_intent: true };
    }
    if (second === 'weekend') {
      const todayIdx = weekdayFromMonday(todayIso);
      const offset = (5 + 7 - todayIdx) % 7;
      const date = addDaysIso(todayIso, offset);
      return date ? { planning: { scheduled: date }, evening_intent: false } : null;
    }
    if (second in WEEKDAY_MAP) {
      const todayIdx = weekdayFromMonday(todayIso);
      const offset = (WEEKDAY_MAP[second] + 7 - todayIdx) % 7;
      const date = addDaysIso(todayIso, offset);
      return date ? { planning: { scheduled: date }, evening_intent: false } : null;
    }
  }

  if (first === 'next') {
    const todayIdx = weekdayFromMonday(todayIso);
    const daysToNextMon = 7 - todayIdx;
    if (second === 'week') {
      const date = addDaysIso(todayIso, daysToNextMon);
      return date ? { planning: { scheduled: date }, evening_intent: false } : null;
    }
    if (second === 'month') {
      const date = addMonthsClampedIso(todayIso, 1);
      return date ? { planning: { scheduled: date }, evening_intent: false } : null;
    }
    if (second === 'weekend') {
      const date = addDaysIso(todayIso, daysToNextMon + 5);
      return date ? { planning: { scheduled: date }, evening_intent: false } : null;
    }
    if (second in WEEKDAY_MAP) {
      const date = addDaysIso(todayIso, daysToNextMon + WEEKDAY_MAP[second]);
      return date ? { planning: { scheduled: date }, evening_intent: false } : null;
    }
  }

  if (first === 'in') {
    const date = parseCompactOffset(second, todayIso);
    if (date) return { planning: { scheduled: date }, evening_intent: false };
  }

  if (first in MONTH_MAP) {
    const day = parseDayOfMonth(second, false);
    if (day !== null) {
      const date = resolveMonthDayRollover(MONTH_MAP[first], day, todayIso);
      if (date) return { planning: { scheduled: date }, evening_intent: false };
    }
  }

  if (second in MONTH_MAP) {
    const day = parseDayOfMonth(first, false);
    if (day !== null) {
      const date = resolveMonthDayRollover(MONTH_MAP[second], day, todayIso);
      if (date) return { planning: { scheduled: date }, evening_intent: false };
    }
  }

  return null;
}

function parseThreeDateTokens(
  first: string,
  second: string,
  third: string,
  todayIso: string,
): QuickEntryWhen | null {
  if (first === 'in') {
    const date = parseCountUnitOffset(second, third, todayIso);
    if (date) return { planning: { scheduled: date }, evening_intent: false };
  }

  if (first in MONTH_MAP) {
    const day = parseDayOfMonth(second, true);
    const year = parseYear(third);
    if (day !== null && year !== null) {
      const date = makeIsoDate(year, MONTH_MAP[first], day);
      if (date) return { planning: { scheduled: date }, evening_intent: false };
    }
  }

  const cleanSecond = second.endsWith(',') ? second.slice(0, -1) : second;
  if (cleanSecond in MONTH_MAP) {
    const day = parseDayOfMonth(first, false);
    const year = parseYear(third);
    if (day !== null && year !== null) {
      const date = makeIsoDate(year, MONTH_MAP[cleanSecond], day);
      if (date) return { planning: { scheduled: date }, evening_intent: false };
    }
  }

  return null;
}

function parseNaturalTokens(tokens: string[], todayIso: string): QuickEntryWhen | null {
  if (tokens.length === 1) return parseSingleDateToken(tokens[0], todayIso);
  if (tokens.length === 2) return parseTwoDateTokens(tokens[0], tokens[1], todayIso);
  if (tokens.length === 3) return parseThreeDateTokens(tokens[0], tokens[1], tokens[2], todayIso);
  return null;
}

/**
 * Parses a natural-language schedule expression (`tonight`, `tomorrow`, `next fri`,
 * `+3d`, `dec 2`, `2026-12-02`, `someday`, `anytime`) against `todayIso`.
 */
export function parseNaturalDate(input: string, todayIso: string): QuickEntryWhen | null {
  const tokens = input
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean);
  if (tokens.length === 0) return null;
  return parseNaturalTokens(tokens, todayIso);
}

function normalizeTitleForMatch(text: string): string {
  return text
    .trim()
    .toLowerCase()
    .replace(/[-_]+/g, ' ')
    .replace(/\s+/g, ' ');
}

function findProjectMatch(
  projects: ProjectMatchRef[],
  candidate: string,
): ProjectMatchRef | null {
  const norm = normalizeTitleForMatch(candidate);
  if (!norm) return null;
  return projects.find((p) => normalizeTitleForMatch(p.title) === norm) ?? null;
}

function findAreaMatch(areas: AreaMatchRef[], candidate: string): AreaMatchRef | null {
  const norm = normalizeTitleForMatch(candidate);
  if (!norm) return null;
  return areas.find((a) => normalizeTitleForMatch(a.name) === norm) ?? null;
}

function tryMatchDestination(
  input: string,
  segments: RawSegment[],
  start: number,
  projects: ProjectMatchRef[],
  areas: AreaMatchRef[],
  maxWords: number,
  requireWhitespaceTermination: boolean,
): { consumed: number; token: ExtractedCaptureToken } | null {
  if (projects.length === 0 && areas.length === 0) return null;
  const first = segments[start];

  // Quoted form `@"OpenDing Core"`
  if (first.text.startsWith('@"') && first.text.endsWith('"') && first.text.length > 3) {
    if (requireWhitespaceTermination && !first.terminatedByWhitespace) return null;
    const body = first.text.slice(2, -1);
    const proj = findProjectMatch(projects, body);
    if (proj) {
      return {
        consumed: 1,
        token: {
          start: first.start,
          end: first.end,
          raw: input.slice(first.start, first.end),
          payload: { kind: 'project', projectId: proj.id, title: proj.title },
        },
      };
    }
    const area = findAreaMatch(areas, body);
    if (area) {
      return {
        consumed: 1,
        token: {
          start: first.start,
          end: first.end,
          raw: input.slice(first.start, first.end),
          payload: { kind: 'area', areaId: area.id, name: area.name },
        },
      };
    }
    return null;
  }

  const firstRest = first.text.slice(1);
  if (!firstRest) return null;

  const maxLen = Math.min(maxWords, segments.length - start);
  for (let len = maxLen; len >= 1; len--) {
    const end = start + len - 1;
    if (requireWhitespaceTermination && !segments[end].terminatedByWhitespace) continue;
    let invalid = false;
    for (let k = start + 1; k <= end; k++) {
      if (segments[k].quoted || isUrlLike(segments[k].text)) {
        invalid = true;
        break;
      }
    }
    if (invalid) continue;

    const candidate =
      len === 1
        ? firstRest
        : `${firstRest} ${segments
            .slice(start + 1, end + 1)
            .map((s) => s.text)
            .join(' ')}`;

    const proj = findProjectMatch(projects, candidate);
    if (proj) {
      const spanEnd = segments[end].end;
      return {
        consumed: len,
        token: {
          start: first.start,
          end: spanEnd,
          raw: input.slice(first.start, spanEnd),
          payload: { kind: 'project', projectId: proj.id, title: proj.title },
        },
      };
    }

    const area = findAreaMatch(areas, candidate);
    if (area) {
      const spanEnd = segments[end].end;
      return {
        consumed: len,
        token: {
          start: first.start,
          end: spanEnd,
          raw: input.slice(first.start, spanEnd),
          payload: { kind: 'area', areaId: area.id, name: area.name },
        },
      };
    }
  }

  return null;
}

function tryMatchDeadline(
  input: string,
  segments: RawSegment[],
  start: number,
  todayIso: string,
  requireWhitespaceTermination: boolean,
): { consumed: number; token: ExtractedCaptureToken } | null {
  const firstRest = segments[start].text.slice(1);
  if (!firstRest) return null;

  const maxLen = Math.min(3, segments.length - start);
  for (let len = maxLen; len >= 1; len--) {
    const end = start + len - 1;
    if (requireWhitespaceTermination && !segments[end].terminatedByWhitespace) continue;
    let invalid = false;
    for (let k = start + 1; k <= end; k++) {
      if (segments[k].quoted || isUrlLike(segments[k].text)) {
        invalid = true;
        break;
      }
    }
    if (invalid) continue;

    const tokens = [
      firstRest.toLowerCase(),
      ...segments.slice(start + 1, end + 1).map((s) => s.text.toLowerCase()),
    ];
    const parsed = parseNaturalTokens(tokens, todayIso);
    if (
      parsed &&
      !parsed.evening_intent &&
      typeof parsed.planning === 'object' &&
      'scheduled' in parsed.planning
    ) {
      const spanStart = segments[start].start;
      const spanEnd = segments[end].end;
      return {
        consumed: len,
        token: {
          start: spanStart,
          end: spanEnd,
          raw: input.slice(spanStart, spanEnd),
          payload: { kind: 'deadline', date: parsed.planning.scheduled },
        },
      };
    }
  }

  return null;
}

function tryMatchWhen(
  input: string,
  segments: RawSegment[],
  start: number,
  todayIso: string,
  requireWhitespaceTermination: boolean,
): { consumed: number; token: ExtractedCaptureToken } | null {
  const maxLen = Math.min(3, segments.length - start);
  for (let len = maxLen; len >= 1; len--) {
    const end = start + len - 1;
    if (requireWhitespaceTermination && !segments[end].terminatedByWhitespace) continue;
    let invalid = false;
    for (let k = start; k <= end; k++) {
      if (segments[k].quoted || isUrlLike(segments[k].text)) {
        invalid = true;
        break;
      }
    }
    if (invalid) continue;

    const tokens = segments.slice(start, end + 1).map((s) => s.text.toLowerCase());
    const parsed = parseNaturalTokens(tokens, todayIso);
    if (parsed) {
      const spanStart = segments[start].start;
      const spanEnd = segments[end].end;
      return {
        consumed: len,
        token: {
          start: spanStart,
          end: spanEnd,
          raw: input.slice(spanStart, spanEnd),
          payload: { kind: 'when', when: parsed },
        },
      };
    }
  }

  return null;
}

function absorbWithMode(
  title: string,
  todayIso: string,
  projects: ProjectMatchRef[],
  areas: AreaMatchRef[],
  requireWhitespaceTermination: boolean,
): CaptureAbsorptionResult {
  const segments = scanSegments(title);
  let maxDestWords = 1;
  for (const p of projects) {
    maxDestWords = Math.max(maxDestWords, p.title.trim().split(/\s+/).length);
  }
  for (const a of areas) {
    maxDestWords = Math.max(maxDestWords, a.name.trim().split(/\s+/).length);
  }

  const cleanParts: string[] = [];
  const extractedTokens: ExtractedCaptureToken[] = [];
  const tags: string[] = [];
  let effortMinutes: number | null = null;
  let dest: QuickEntryDefaultDest | null = null;
  let deadline: string | null = null;
  let when: QuickEntryWhen | null = null;

  let i = 0;
  while (i < segments.length) {
    const seg = segments[i];
    if (seg.quoted || isUrlLike(seg.text)) {
      cleanParts.push(seg.text);
      i += 1;
      continue;
    }

    const canAbsorbSingle = !requireWhitespaceTermination || seg.terminatedByWhitespace;
    let matched: { consumed: number; token: ExtractedCaptureToken } | null = null;

    if (seg.text.startsWith('#')) {
      const name = canAbsorbSingle ? parseTagToken(seg.text) : null;
      if (name) {
        matched = {
          consumed: 1,
          token: {
            start: seg.start,
            end: seg.end,
            raw: title.slice(seg.start, seg.end),
            payload: { kind: 'tag', name },
          },
        };
      }
    } else if (seg.text.startsWith('~')) {
      const minutes = canAbsorbSingle ? parseEffortToken(seg.text) : null;
      if (minutes !== null) {
        matched = {
          consumed: 1,
          token: {
            start: seg.start,
            end: seg.end,
            raw: title.slice(seg.start, seg.end),
            payload: { kind: 'effort', minutes },
          },
        };
      }
    } else if (seg.text.startsWith('@')) {
      matched = tryMatchDestination(
        title,
        segments,
        i,
        projects,
        areas,
        maxDestWords,
        requireWhitespaceTermination,
      );
    } else if (seg.text.startsWith('!')) {
      matched = tryMatchDeadline(title, segments, i, todayIso, requireWhitespaceTermination);
    } else {
      matched = tryMatchWhen(title, segments, i, todayIso, requireWhitespaceTermination);
    }

    if (matched) {
      const { consumed, token } = matched;
      switch (token.payload.kind) {
        case 'tag': {
          const lower = token.payload.name.toLowerCase();
          if (!tags.some((t) => t.toLowerCase() === lower)) {
            tags.push(token.payload.name);
          }
          break;
        }
        case 'effort':
          effortMinutes = token.payload.minutes;
          break;
        case 'project':
          dest = { projectId: token.payload.projectId };
          break;
        case 'area':
          dest = { areaId: token.payload.areaId };
          break;
        case 'deadline':
          deadline = token.payload.date;
          break;
        case 'when':
          when = token.payload.when;
          break;
      }
      extractedTokens.push(token);
      i += consumed;
    } else {
      cleanParts.push(seg.text);
      i += 1;
    }
  }

  return {
    cleanTitle: cleanParts.join(' '),
    extractedTokens,
    tags,
    effortMinutes,
    dest,
    deadline,
    when,
  };
}

/**
 * Live boundary-safe token absorber: absorbs only whitespace-terminated tokens
 * so half-typed words at the cursor are never eaten.
 */
export function absorbCaptureTokens(
  title: string,
  todayIso: string,
  projects: ProjectMatchRef[] = [],
  areas: AreaMatchRef[] = [],
): CaptureAbsorptionResult {
  return absorbWithMode(title, todayIso, projects, areas, true);
}

/**
 * Finalize-mode token absorber used at task commit time: treats end-of-input as
 * a completed token boundary.
 */
export function finalizeCaptureTokens(
  title: string,
  todayIso: string,
  projects: ProjectMatchRef[] = [],
  areas: AreaMatchRef[] = [],
): CaptureAbsorptionResult {
  return absorbWithMode(title, todayIso, projects, areas, false);
}

function stripBulletMarker(s: string): string | null {
  if (!s) return null;
  const first = s[0];
  if (
    first === '-' ||
    first === '*' ||
    first === '+' ||
    first === '•' ||
    first === '◦' ||
    first === '▪'
  ) {
    const rest = s.slice(1);
    if (rest === '' || isWhitespace(rest[0])) {
      return rest;
    }
  }
  return null;
}

function stripNumberedMarker(s: string): string | null {
  const match = /^(\d+)([.)])(\s|$)/.exec(s);
  if (!match) return null;
  return s.slice(match[1].length + match[2].length);
}

function stripCheckboxMarker(s: string): string | null {
  for (const prefix of ['[ ]', '[x]', '[X]', '[]']) {
    if (s.startsWith(prefix)) {
      const rest = s.slice(prefix.length);
      if (rest === '' || isWhitespace(rest[0])) {
        return rest;
      }
    }
  }
  const first = s[0];
  if (first === '☐' || first === '☑' || first === '✓') {
    const rest = s.slice(1);
    if (rest === '' || isWhitespace(rest[0])) {
      return rest;
    }
  }
  return null;
}

function stripListMarkers(line: string): string {
  let s = line.trimStart();
  const afterBullet = stripBulletMarker(s);
  if (afterBullet !== null) {
    s = afterBullet.trimStart();
  } else {
    const afterNumber = stripNumberedMarker(s);
    if (afterNumber !== null) {
      s = afterNumber.trimStart();
    }
  }
  const afterCheckbox = stripCheckboxMarker(s);
  if (afterCheckbox !== null) {
    s = afterCheckbox.trimStart();
  }
  return s;
}

/**
 * Splits multi-line pasted text into clean task/step strings, stripping leading
 * bullet (`- `, `* `, `+ `, `• `), checkbox (`[ ] `, `[x] `, `☐ `), and numbered
 * (`1. `, `2) `) markers while preserving negative numbers, decimals, and emphasis.
 */
export function splitPasteLines(text: string): string[] {
  return text
    .split(/\r?\n/)
    .map((raw) => stripListMarkers(raw).trim())
    .filter((line) => line.length > 0);
}
