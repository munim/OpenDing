import {
  parseEffortToken as parseCaptureEffort,
  parseNaturalDate as parseCaptureDate,
  parseTagToken,
  scanShorthandSegments,
} from '@opending/date-shorthand';
import type { ShorthandSegment } from '@opending/date-shorthand';
import type {
  AbsorbedTokenPayload,
  AreaMatchRef,
  CaptureAbsorptionResult,
  ProjectMatchRef,
  QuickEntryWhen,
} from './types';

export { splitPasteLines } from '@opending/date-shorthand';

export function parseEffortToken(token: string): number | null {
  return /\s/.test(token) ? null : parseCaptureEffort(token);
}

export function parseNaturalDate(input: string, todayIso: string): QuickEntryWhen | null {
  const offset = /^\s*(?:\+|in\s+)(\d+)/i.exec(input);
  if (offset && Number(offset[1]) > 100_000) return null;
  return parseCaptureDate(input, todayIso);
}

function destinationKey(text: string): string {
  return text.trim().toLowerCase().replace(/[-_]+/g, ' ').replace(/\s+/g, ' ');
}

type Destination = Extract<AbsorbedTokenPayload, { kind: 'area' | 'project' }>;

function matchPhrase(
  title: string,
  segments: ShorthandSegment[],
  index: number,
  prefix: number,
  maxWords: number,
  live: boolean,
  parse: (text: string) => AbsorbedTokenPayload | null | undefined,
): { lastIndex: number; payload: AbsorbedTokenPayload } | null {
  const start = segments[index].start + prefix;
  let lastIndex = index;
  while (lastIndex + 1 < Math.min(index + maxWords, segments.length)
    && segments[lastIndex + 1].kind === 'word') {
    lastIndex += 1;
  }
  // In live mode prefer the longest *completed* match, not a trailing partial phrase.
  for (; lastIndex >= index; lastIndex -= 1) {
    const segment = segments[lastIndex];
    if (live && !segment.terminatedByWhitespace) continue;
    const payload = parse(title.slice(start, segment.end));
    if (payload) return { lastIndex, payload };
  }
  return null;
}

// The shared scanner and token parsers provide the grammar. Quick Entry keeps
// its own precedence: @ is destination-only, ! is deadline-only, and unmarked
// dates are scheduling hints. Rust remains the authoritative capture parser.
function absorbWithMode(
  title: string,
  todayIso: string,
  projects: ProjectMatchRef[],
  areas: AreaMatchRef[],
  live: boolean,
): CaptureAbsorptionResult {
  const destinations = new Map<string, Destination>();
  let maxDestinationWords = 1;
  function addDestination(name: string, payload: Destination): void {
    const key = destinationKey(name);
    maxDestinationWords = Math.max(maxDestinationWords, name.trim().split(/\s+/).length);
    if (key && !destinations.has(key)) destinations.set(key, payload);
  }
  for (const { id, title } of projects) addDestination(title, { kind: 'project', projectId: id, title });
  for (const { id, name } of areas) addDestination(name, { kind: 'area', areaId: id, name });
  const findDestination = (name: string) => destinations.get(destinationKey(name));

  const segments = scanShorthandSegments(title);
  const kept: string[] = [];
  const result: CaptureAbsorptionResult = {
    cleanTitle: '', extractedTokens: [], tags: [], effortMinutes: null, dest: null, deadline: null, when: null,
  };
  for (let index = 0; index < segments.length; index += 1) {
    const { text, start, kind, terminatedByWhitespace } = segments[index];
    const marker = text[0];
    let lastIndex = index;
    let payload: AbsorbedTokenPayload | null | undefined;
    if (!live || terminatedByWhitespace) {
      if (kind === 'quoted-destination') {
        payload = findDestination(text.slice(2, -1).replace(/\\(["\\])/g, '$1'));
      } else if (kind === 'word') {
        if (marker === '#') {
          const name = parseTagToken(text);
          if (name) payload = { kind: 'tag', name };
        } else if (marker === '~') {
          const minutes = parseEffortToken(text);
          if (minutes !== null) payload = { kind: 'effort', minutes };
        } else if (text !== '!' && text !== '@') {
          const match = marker === '@'
            ? (destinations.size ? matchPhrase(title, segments, index, 1, maxDestinationWords, live, findDestination) : null)
            : matchPhrase(title, segments, index, marker === '!' ? 1 : 0, 3, live, (phrase) => {
              const when = parseNaturalDate(phrase, todayIso);
              if (!when) return null;
              if (marker !== '!') return { kind: 'when', when };
              return typeof when.planning === 'object' && !when.evening_intent
                ? { kind: 'deadline', date: when.planning.scheduled }
                : null;
            });
          if (match) ({ lastIndex, payload } = match);
        }
      }
    }

    if (!payload) {
      kept.push(text);
      continue;
    }
    const end = segments[lastIndex].end;
    result.extractedTokens.push({ start, end, raw: title.slice(start, end), payload });
    switch (payload.kind) {
      case 'tag': {
        const { name } = payload;
        if (!result.tags.some((tag) => tag.toLowerCase() === name.toLowerCase())) result.tags.push(name);
        break;
      }
      case 'effort': result.effortMinutes = payload.minutes; break;
      case 'project': result.dest = { projectId: payload.projectId }; break;
      case 'area': result.dest = { areaId: payload.areaId }; break;
      case 'deadline': result.deadline = payload.date; break;
      case 'when': result.when = payload.when; break;
    }
    index = lastIndex;
  }
  result.cleanTitle = kept.join(' ');
  return result;
}

/** Live capture only absorbs matches terminated by whitespace. */
export function absorbCaptureTokens(
  title: string,
  todayIso: string,
  projects: ProjectMatchRef[] = [],
  areas: AreaMatchRef[] = [],
): CaptureAbsorptionResult {
  return absorbWithMode(title, todayIso, projects, areas, true);
}

/** Completed text treats end-of-input as a token boundary. */
export function finalizeCaptureTokens(
  title: string,
  todayIso: string,
  projects: ProjectMatchRef[] = [],
  areas: AreaMatchRef[] = [],
): CaptureAbsorptionResult {
  return absorbWithMode(title, todayIso, projects, areas, false);
}
