import { addDaysIso, parseIsoDate } from './dateUtils';
import type {
  QuickEntryDefaultDest,
  QuickEntryInitialContext,
  QuickEntryRouteContextOptions,
  QuickEntryRouteLike,
  QuickEntryTagOption,
  QuickEntryWhen,
} from './types';

/**
 * Normalizes any CR/LF line breaks in a task title into single spaces so task
 * titles stay clean single-paragraph strings while still wrapping visually.
 */
export function sanitizeSingleLineTitle(raw: string): string {
  if (!/[\r\n]/.test(raw)) return raw;
  return raw
    .replace(/^[ \t]*[\r\n]+[ \t]*/, '')
    .replace(/[ \t]*[\r\n]+[ \t]*$/, '')
    .replace(/[ \t]*[\r\n]+[ \t]*/g, ' ');
}

export function cloneQuickEntryDest(dest: QuickEntryDefaultDest): QuickEntryDefaultDest {
  if (dest === 'inbox') return 'inbox';
  if ('areaId' in dest) return { areaId: dest.areaId };
  return dest.headingId
    ? { projectId: dest.projectId, headingId: dest.headingId }
    : { projectId: dest.projectId };
}

export function cloneQuickEntryWhen(when: QuickEntryWhen | null): QuickEntryWhen | null {
  if (!when) return null;
  return {
    planning:
      typeof when.planning === 'object' ? { scheduled: when.planning.scheduled } : when.planning,
    evening_intent: when.evening_intent,
  };
}

export function resolveInitialContextDest(
  ctx: QuickEntryInitialContext | undefined,
): QuickEntryDefaultDest {
  if (!ctx) return 'inbox';
  if (ctx.defaultDest) return cloneQuickEntryDest(ctx.defaultDest);
  if (ctx.projectId) {
    return ctx.headingId
      ? { projectId: ctx.projectId, headingId: ctx.headingId }
      : { projectId: ctx.projectId };
  }
  if (ctx.areaId) {
    return { areaId: ctx.areaId };
  }
  return 'inbox';
}

export function resolveInitialContextWhen(
  ctx: QuickEntryInitialContext | undefined,
  todayIso: string,
): QuickEntryWhen | null {
  if (!ctx) return null;

  if (ctx.when !== undefined) {
    if (ctx.when === null) return null;
    if (typeof ctx.when === 'object') {
      return cloneQuickEntryWhen(ctx.when);
    }
    const normalized = ctx.when.trim().toLowerCase();
    if (!normalized) return null;
    if (normalized === 'today') {
      return { planning: { scheduled: todayIso }, evening_intent: false };
    }
    if (
      normalized === 'evening' ||
      normalized === 'this-evening' ||
      normalized === 'this evening'
    ) {
      return { planning: { scheduled: todayIso }, evening_intent: true };
    }
    if (normalized === 'tomorrow') {
      const tomorrow = addDaysIso(todayIso, 1) ?? todayIso;
      return { planning: { scheduled: tomorrow }, evening_intent: false };
    }
    if (normalized === 'anytime' || normalized === 'active') {
      return { planning: 'active', evening_intent: false };
    }
    if (normalized === 'someday') {
      return { planning: 'someday', evening_intent: false };
    }
    if (parseIsoDate(normalized)) {
      return { planning: { scheduled: normalized }, evening_intent: false };
    }
    return null;
  }

  if (ctx.evening) {
    return { planning: { scheduled: todayIso }, evening_intent: true };
  }
  if (ctx.inToday) {
    return { planning: { scheduled: todayIso }, evening_intent: false };
  }
  return null;
}

export function resolveInitialContextTags(
  ctx: QuickEntryInitialContext | undefined,
  knownTags: QuickEntryTagOption[] = [],
): string[] {
  if (!ctx) return [];
  const result: string[] = [];
  const seen = new Set<string>();

  const pushTag = (rawName: string): void => {
    const clean = rawName.trim();
    if (!clean) return;
    const key = clean.toLowerCase();
    if (seen.has(key)) return;
    seen.add(key);
    result.push(clean);
  };

  if (Array.isArray(ctx.tagIds) && ctx.tagIds.length > 0) {
    const byId = new Map(knownTags.map((tag) => [tag.id, tag.name]));
    for (const id of ctx.tagIds) {
      const matched = byId.get(id);
      if (matched) pushTag(matched);
    }
  }

  if (Array.isArray(ctx.tags) && ctx.tags.length > 0) {
    for (const name of ctx.tags) {
      pushTag(name);
    }
  }

  return result;
}

/**
 * Builds a context-aware QuickEntryInitialContext from the active application route
 * so Quick Entry pre-populates destination, schedule, and tags cleanly.
 */
export function buildQuickEntryContextForRoute(
  route: QuickEntryRouteLike,
  options: QuickEntryRouteContextOptions = {},
): QuickEntryInitialContext {
  switch (route.kind) {
    case 'project': {
      const headingId = options.headingId ?? route.headingId;
      const defaultDest: QuickEntryDefaultDest = headingId
        ? { projectId: route.id, headingId }
        : { projectId: route.id };
      return {
        defaultDest,
        projectId: route.id,
        ...(headingId ? { headingId } : {}),
      };
    }

    case 'area':
      return {
        defaultDest: { areaId: route.id },
        areaId: route.id,
      };

    case 'today':
      return {
        defaultDest: 'inbox',
        when: options.evening ? 'evening' : 'today',
        inToday: true,
        ...(options.evening ? { evening: true } : {}),
      };

    case 'tomorrow': {
      const tomorrowIso = options.todayIso
        ? (addDaysIso(options.todayIso, 1) ?? 'tomorrow')
        : 'tomorrow';
      return {
        defaultDest: 'inbox',
        when: tomorrowIso,
      };
    }

    case 'upcoming': {
      const scheduledDate =
        options.scheduledDate && parseIsoDate(options.scheduledDate.trim())
          ? options.scheduledDate.trim()
          : undefined;
      return scheduledDate
        ? { defaultDest: 'inbox', when: scheduledDate }
        : { defaultDest: 'inbox' };
    }

    case 'anytime':
      return {
        defaultDest: 'inbox',
        when: 'anytime',
      };

    case 'someday':
      return {
        defaultDest: 'inbox',
        when: 'someday',
      };

    case 'global-tag': {
      const cleanTag = route.tag.trim();
      if (!cleanTag) return { defaultDest: 'inbox' };
      const matched = options.knownTags?.find(
        (t) => t.name.trim().toLowerCase() === cleanTag.toLowerCase(),
      );
      return {
        defaultDest: 'inbox',
        ...(matched ? { tagIds: [matched.id] } : {}),
        tags: [matched ? matched.name : cleanTag],
      };
    }

    default:
      return { defaultDest: 'inbox' };
  }
}
