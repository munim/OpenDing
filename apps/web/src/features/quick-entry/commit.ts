import type {
  EngineClient,
  ProcessingState,
  TaskParent,
} from '../../lib/engine/client';
import { sanitizeSingleLineTitle } from './context';
import { sanitizeSourceUrl } from './dateUtils';
import { finalizeCaptureTokens } from './parser';
import type {
  AreaMatchRef,
  ProjectMatchRef,
  QuickEntryDefaultDest,
  QuickEntryDraft,
  QuickEntryTagOption,
  QuickEntryWhen,
} from './types';

export function generateUuid(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (c) => {
    const r = Math.floor(Math.random() * 16);
    const v = c === 'x' ? r : (r & 0x3) | 0x8;
    return v.toString(16);
  });
}

function destToParent(dest: QuickEntryDefaultDest): TaskParent | null {
  if (dest === 'inbox') return null;
  if ('projectId' in dest) {
    return {
      project: {
        project_id: dest.projectId,
        heading_id: dest.headingId ?? null,
      },
    };
  }
  return { area: dest.areaId };
}

function deriveProcessing(dest: QuickEntryDefaultDest, when: QuickEntryWhen | null): ProcessingState {
  if (dest === 'inbox' && when === null) {
    return 'inbox';
  }
  return 'processed';
}

function composeNotesWithChecklist(
  rawNotes: string,
  checklistTexts: string[],
): string {
  const trimmedNotes = rawNotes.trim();
  const nonEmptySteps = checklistTexts.map((s) => s.trim()).filter(Boolean);
  if (nonEmptySteps.length === 0) {
    return trimmedNotes;
  }
  const checklistBlock = nonEmptySteps.map((step) => `- [ ] ${step}`).join('\n');
  if (!trimmedNotes) {
    return checklistBlock;
  }
  return `${trimmedNotes}\n\n${checklistBlock}`;
}

async function resolveTagIds(
  engine: EngineClient,
  tagNames: string[],
  knownTags: QuickEntryTagOption[],
  createdTagMap: Map<string, string>,
  todayIso: string,
): Promise<string[]> {
  const result: string[] = [];
  const seen = new Set<string>();

  for (const rawName of tagNames) {
    const cleanName = rawName.trim();
    if (!cleanName) continue;
    const key = cleanName.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);

    const existing = knownTags.find((t) => t.name.toLowerCase() === key);
    if (existing) {
      result.push(existing.id);
      continue;
    }

    const alreadyCreated = createdTagMap.get(key);
    if (alreadyCreated) {
      result.push(alreadyCreated);
      continue;
    }

    const tagId = generateUuid();
    await engine.dispatch(
      {
        type: 'upsert_tag',
        tag_id: tagId,
        name: cleanName,
        parent_id: null,
        shortcut_slot: null,
      },
      { today: todayIso },
    );
    createdTagMap.set(key, tagId);
    result.push(tagId);
  }

  return result;
}

export interface CommitContext {
  engine: EngineClient;
  todayIso: string;
  projects: ProjectMatchRef[];
  areas: AreaMatchRef[];
  knownTags: QuickEntryTagOption[];
}

export interface CommitTaskResult {
  taskId: string;
  title: string;
  createdTags: QuickEntryTagOption[];
}

export async function commitSingleDraft(
  draft: QuickEntryDraft,
  ctx: CommitContext,
): Promise<CommitTaskResult | null> {
  const rawTitle = sanitizeSingleLineTitle(draft.title).trim();
  if (!rawTitle) return null;

  const finalized = finalizeCaptureTokens(rawTitle, ctx.todayIso, ctx.projects, ctx.areas);
  const finalTitle = finalized.cleanTitle.trim() || rawTitle;
  const finalDest: QuickEntryDefaultDest = finalized.dest ?? draft.dest;
  const finalWhen: QuickEntryWhen | null = finalized.when ?? draft.when;
  const finalDeadline: string | null = finalized.deadline ?? draft.deadline;
  const finalEffort: number | null = finalized.effortMinutes ?? draft.effortMinutes;

  const mergedTagNames = [...draft.tags];
  for (const tag of finalized.tags) {
    if (!mergedTagNames.some((t) => t.toLowerCase() === tag.toLowerCase())) {
      mergedTagNames.push(tag);
    }
  }

  const createdTagMap = new Map<string, string>();
  const tagIds = await resolveTagIds(
    ctx.engine,
    mergedTagNames,
    ctx.knownTags,
    createdTagMap,
    ctx.todayIso,
  );

  const sanitizedUrl = draft.sourceUrl ? sanitizeSourceUrl(draft.sourceUrl) : { ok: true, url: null, error: null };
  const safeSourceUrl = sanitizedUrl.ok ? sanitizedUrl.url : null;

  const notes = composeNotesWithChecklist(
    draft.notes,
    draft.checklist.map((step) => step.text),
  );

  const taskId = generateUuid();
  const parent = destToParent(finalDest);
  const processing = deriveProcessing(finalDest, finalWhen);

  await ctx.engine.dispatch(
    {
      type: 'create_task',
      task_id: taskId,
      title: finalTitle,
      notes,
      processing,
      parent,
      deadline: finalDeadline,
      effort_minutes: finalEffort,
      assignee_id: null,
      source_url: safeSourceUrl,
      tag_ids: tagIds,
    },
    { today: ctx.todayIso },
  );

  if (finalWhen !== null) {
    const userId = ctx.engine.getUserId() || generateUuid();
    await ctx.engine.dispatch(
      {
        type: 'assign_personal_plan',
        user_id: userId,
        task_id: taskId,
        planning: finalWhen.planning,
        evening_intent: finalWhen.evening_intent,
        today_order: 'unchanged',
      },
      { today: ctx.todayIso },
    );
  }

  const createdTags: QuickEntryTagOption[] = [];
  for (const [lower, id] of createdTagMap.entries()) {
    const original = mergedTagNames.find((n) => n.toLowerCase() === lower) ?? lower;
    createdTags.push({ id, name: original, parent_id: null });
  }

  return { taskId, title: finalTitle, createdTags };
}

export async function commitPasteBurstLines(
  lines: string[],
  sharedDraft: QuickEntryDraft,
  ctx: CommitContext,
): Promise<{ count: number; taskIds: string[]; createdTags: QuickEntryTagOption[] }> {
  const taskIds: string[] = [];
  const createdTagMap = new Map<string, string>();
  const createdTags: QuickEntryTagOption[] = [];

  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) continue;

    const finalized = finalizeCaptureTokens(line, ctx.todayIso, ctx.projects, ctx.areas);
    const finalTitle = finalized.cleanTitle.trim() || line;
    const finalDest: QuickEntryDefaultDest = finalized.dest ?? sharedDraft.dest;
    const finalWhen: QuickEntryWhen | null = finalized.when ?? sharedDraft.when;
    const finalDeadline: string | null = finalized.deadline ?? sharedDraft.deadline;
    const finalEffort: number | null = finalized.effortMinutes ?? sharedDraft.effortMinutes;

    const mergedTagNames = [...sharedDraft.tags];
    for (const tag of finalized.tags) {
      if (!mergedTagNames.some((t) => t.toLowerCase() === tag.toLowerCase())) {
        mergedTagNames.push(tag);
      }
    }

    const beforeKeys = new Set(createdTagMap.keys());
    const tagIds = await resolveTagIds(
      ctx.engine,
      mergedTagNames,
      ctx.knownTags,
      createdTagMap,
      ctx.todayIso,
    );
    for (const [lower, id] of createdTagMap.entries()) {
      if (!beforeKeys.has(lower)) {
        const original = mergedTagNames.find((n) => n.toLowerCase() === lower) ?? lower;
        createdTags.push({ id, name: original, parent_id: null });
      }
    }

    const taskId = generateUuid();
    await ctx.engine.dispatch(
      {
        type: 'create_task',
        task_id: taskId,
        title: finalTitle,
        notes: '',
        processing: deriveProcessing(finalDest, finalWhen),
        parent: destToParent(finalDest),
        deadline: finalDeadline,
        effort_minutes: finalEffort,
        assignee_id: null,
        source_url: null,
        tag_ids: tagIds,
      },
      { today: ctx.todayIso },
    );

    if (finalWhen !== null) {
      const userId = ctx.engine.getUserId() || generateUuid();
      await ctx.engine.dispatch(
        {
          type: 'assign_personal_plan',
          user_id: userId,
          task_id: taskId,
          planning: finalWhen.planning,
          evening_intent: finalWhen.evening_intent,
          today_order: 'unchanged',
        },
        { today: ctx.todayIso },
      );
    }

    taskIds.push(taskId);
  }

  return { count: taskIds.length, taskIds, createdTags };
}
