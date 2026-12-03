import { parseNaturalDate } from './naturalDate';
import type { ParsedWhen } from './naturalDate';

export interface ProjectMatchRef {
  id: string;
  title: string;
}

export interface AreaMatchRef {
  id: string;
  name: string;
}

type DestinationPayload =
  | { kind: 'project'; projectId: string; title: string }
  | { kind: 'area'; areaId: string; name: string };

export type AbsorbedTokenPayload = DestinationPayload
  | { kind: 'tag'; name: string }
  | { kind: 'effort'; minutes: number }
  | { kind: 'deadline'; date: string }
  | { kind: 'when'; when: ParsedWhen };

export interface ExtractedCaptureToken {
  /** Inclusive start and exclusive end in JS UTF-16 string indices. */
  start: number;
  end: number;
  raw: string;
  payload: AbsorbedTokenPayload;
}

export interface CaptureAbsorptionResult {
  cleanTitle: string;
  extractedTokens: ExtractedCaptureToken[];
  tags: string[];
  effortMinutes: number | null;
  dest: { projectId: string } | { areaId: string } | null;
  deadline: string | null;
  when: ParsedWhen | null;
}

export interface ShorthandSegment {
  text: string;
  start: number;
  end: number;
  kind: 'word' | 'literal' | 'url' | 'quoted-destination';
  terminatedByWhitespace: boolean;
}

const WHITESPACE = /\s/;
const URL_PREFIX = /^(?:[a-z][a-z\d+.-]*:\/\/|mailto:|www\.)/i;
const TOKEN_MARKER = /^[#~!@]/;

/** Scans whitespace-delimited tokens, retaining quotes, URLs, and exact spans. */
export function scanShorthandSegments(input: string): ShorthandSegment[] {
  const segments: ShorthandSegment[] = [];
  let end = 0;
  while (end < input.length) {
    if (WHITESPACE.test(input[end])) {
      end += 1;
      continue;
    }
    const start = end;
    const quotedDestination = input.startsWith('@"', start);
    let kind: ShorthandSegment['kind'] = 'word';
    if (input[start] === '"' || quotedDestination) {
      kind = 'literal';
      end += quotedDestination ? 2 : 1;
      while (end < input.length) {
        const ch = input[end++];
        if (ch === '\\' && (input[end] === '"' || input[end] === '\\')) {
          end += 1;
        } else if (ch === '"') {
          if (quotedDestination && (end === input.length || WHITESPACE.test(input[end]))) {
            kind = 'quoted-destination';
          }
          break;
        }
      }
    }
    while (end < input.length && !WHITESPACE.test(input[end])) end += 1;
    const text = input.slice(start, end);
    if (kind === 'word' && URL_PREFIX.test(text)) kind = 'url';
    segments.push({ text, start, end, kind, terminatedByWhitespace: end < input.length });
  }
  return segments;
}

export function parseTagToken(token: string): string | null {
  return /^#[\p{L}\p{N}_/-]+$/u.test(token) ? token.slice(1) : null;
}

/** Capture uses integer input and Rust's u16 limit; clipper allows decimals up to 24h. */
export function parseDurationToken(token: string, style: 'capture' | 'clipper' = 'capture'): number | null {
  const match = /^~(\d+(?:\.\d+)?)(h(?:rs?)?|m(?:ins?)?)(?:(\d+)(m(?:ins?)?))?$/i.exec(token);
  if (!match) return null;
  const [, amount, unit, extraMinutes, minuteUnit] = match;
  const hours = unit[0].toLowerCase() === 'h';
  const fractional = amount.includes('.');
  if (style === 'capture' && fractional) return null;
  if (extraMinutes && (!hours || fractional)) return null;
  if (style === 'clipper' && extraMinutes && (unit.toLowerCase() !== 'h' || minuteUnit.toLowerCase() !== 'm')) {
    return null;
  }
  const minutes = Math.round(Number(amount) * (hours ? 60 : 1)) + Number(extraMinutes ?? 0);
  return minutes > 0 && minutes <= (style === 'capture' ? 65_535 : 1_440) ? minutes : null;
}

export function parseEffortToken(token: string): number | null {
  return parseDurationToken(token);
}

export function formatEffortMinutes(minutes: number | null): string {
  if (minutes === null || !Number.isFinite(minutes) || minutes <= 0) return '';
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return [hours ? `${hours}h` : '', rest ? `${rest}m` : ''].filter(Boolean).join(' ');
}

function normalizeDestination(text: string): string {
  return text.toLowerCase().replace(/[-_\s]+/g, ' ').trim();
}

interface Match {
  lastIndex: number;
  payload: AbsorbedTokenPayload;
}

function matchPhrase(
  input: string,
  segments: ShorthandSegment[],
  index: number,
  prefixLength: number,
  maxWords: number,
  parse: (text: string) => AbsorbedTokenPayload | null | undefined,
): Match | null {
  const start = segments[index].start + prefixLength;
  let lastIndex = index;
  while (lastIndex + 1 < Math.min(index + maxWords, segments.length)) {
    const next = segments[lastIndex + 1];
    if (next.kind !== 'word' || TOKEN_MARKER.test(next.text)) break;
    lastIndex += 1;
  }
  for (; lastIndex >= index; lastIndex -= 1) {
    const payload = parse(input.slice(start, segments[lastIndex].end));
    if (payload) return { payload, lastIndex };
  }
  return null;
}

function absorbWithMode(
  input: string,
  todayIso: string,
  projects: readonly ProjectMatchRef[],
  areas: readonly AreaMatchRef[],
  live: boolean,
): CaptureAbsorptionResult {
  const destinations = new Map<string, DestinationPayload>();
  let maxDestinationWords = 1;
  function addDestination(name: string, payload: DestinationPayload): void {
    const key = normalizeDestination(name);
    if (!key || destinations.has(key)) return;
    destinations.set(key, payload);
    maxDestinationWords = Math.max(maxDestinationWords, key.split(' ').length);
  }
  for (const { id, title } of projects) addDestination(title, { kind: 'project', projectId: id, title });
  for (const { id, name } of areas) addDestination(name, { kind: 'area', areaId: id, name });
  const findDestination = (name: string) => destinations.get(normalizeDestination(name));

  const segments = scanShorthandSegments(input);
  const extractedTokens: ExtractedCaptureToken[] = [];
  const kept: string[] = [];
  const tags = new Map<string, string>();
  let effortMinutes: number | null = null;
  let dest: CaptureAbsorptionResult['dest'] = null;
  let deadline: string | null = null;
  let when: ParsedWhen | null = null;

  for (let index = 0; index < segments.length; index += 1) {
    const { text, start, kind } = segments[index];
    let match: Match | null = null;
    if (kind === 'quoted-destination') {
      const payload = findDestination(text.slice(2, -1).replace(/\\(["\\])/g, '$1'));
      if (payload) match = { lastIndex: index, payload };
    } else if (kind === 'word') {
      const marker = text[0];
      if (marker === '#') {
        const name = parseTagToken(text);
        if (name) match = { lastIndex: index, payload: { kind: 'tag', name } };
      } else if (marker === '~') {
        const minutes = parseEffortToken(text);
        if (minutes !== null) match = { lastIndex: index, payload: { kind: 'effort', minutes } };
      } else if (text !== '!' && text !== '@') {
        if (marker === '@' && destinations.size > 0) {
          match = matchPhrase(input, segments, index, 1, maxDestinationWords, findDestination);
        }
        // @when is explicit. A matching @project/@area takes precedence.
        match ??= matchPhrase(input, segments, index, marker === '@' || marker === '!' ? 1 : 0, 3, (phrase) => {
          const parsed = parseNaturalDate(phrase, todayIso);
          if (!parsed) return null;
          if (marker !== '!') return { kind: 'when', when: parsed };
          return typeof parsed.planning === 'object' && !parsed.evening_intent
            ? { kind: 'deadline', date: parsed.planning.scheduled }
            : null;
        });
      }
    }

    if (!match) {
      kept.push(text);
      continue;
    }
    const { lastIndex, payload } = match;
    // Leave the entire recognized phrase untouched until its last word is complete.
    if (live && !segments[lastIndex].terminatedByWhitespace) {
      for (; index <= lastIndex; index += 1) kept.push(segments[index].text);
      break;
    }
    const end = segments[lastIndex].end;
    extractedTokens.push({ start, end, raw: input.slice(start, end), payload });
    switch (payload.kind) {
      case 'tag': {
        const key = payload.name.toLowerCase();
        if (!tags.has(key)) tags.set(key, payload.name);
        break;
      }
      case 'effort': effortMinutes = payload.minutes; break;
      case 'project': dest = { projectId: payload.projectId }; break;
      case 'area': dest = { areaId: payload.areaId }; break;
      case 'deadline': deadline = payload.date; break;
      case 'when': when = payload.when; break;
    }
    index = lastIndex;
  }
  return { cleanTitle: kept.join(' '), extractedTokens, tags: [...tags.values()], effortMinutes, dest, deadline, when };
}

/** Live preview only absorbs whole phrases followed by whitespace. */
export function absorbCaptureTokens(
  title: string,
  todayIso: string,
  projects: readonly ProjectMatchRef[] = [],
  areas: readonly AreaMatchRef[] = [],
): CaptureAbsorptionResult {
  return absorbWithMode(title, todayIso, projects, areas, true);
}

/** Preview for completed text. Rust remains authoritative on task commit. */
export function finalizeCaptureTokens(
  title: string,
  todayIso: string,
  projects: readonly ProjectMatchRef[] = [],
  areas: readonly AreaMatchRef[] = [],
): CaptureAbsorptionResult {
  return absorbWithMode(title, todayIso, projects, areas, false);
}

/** Strips leading list markers (and then a checkbox) per pasted line. */
export function splitPasteLines(text: string): string[] {
  return text.split(/\r\n?|\n/).map((line) => line.trim()
    .replace(/^(?:[-*+•◦▪]|\d+[.)])(?=\s|$)\s*/u, '')
    .replace(/^(?:\[[ xX]?\]|[☐☑✓])(?=\s|$)\s*/u, ''))
    .filter(Boolean);
}
