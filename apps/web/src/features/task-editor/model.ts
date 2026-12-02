import type {
  Area,
  DomainAction,
  PlanningBucket,
  ProcessingState,
  Project,
  Task,
  TaskParent,
  UserTaskPlan,
} from '../../lib/engine/client';
import type { IconName } from '../../lib/icons/icons';
import {
  computeCarriedOverBadge,
  computeTaskOverdueState,
  diffIsoDateDays,
  formatOverdueCompactAge,
  formatOverdueRelativeAge,
  formatShortDate,
  getTaskAreaId,
  getTaskHeadingId,
  getTaskProjectId,
  getTaskScheduledDate,
  offsetIsoDate,
  parseIsoDate,
  parseNaturalDateHint,
  toIsoDate,
  type CarriedOverBadge,
  type HeadingEntity,
  type RepeatTemplateEntity,
  type TagEntity,
  type TaskOverdueState,
} from '../views/model';

export {
  computeCarriedOverBadge,
  computeTaskOverdueState,
  diffIsoDateDays,
  formatOverdueCompactAge,
  formatOverdueRelativeAge,
  type CarriedOverBadge,
  type TaskOverdueState,
};

export interface ChecklistItemEntity {
  id: string;
  task_id: string;
  text: string;
  completed: boolean;
}

export interface ReminderEntity {
  id: string;
  task_id: string;
  time: string;
  timezone: string;
  state: 'pending' | 'delivered' | 'snoozed' | 'dismissed';
}

export type RepeatCadencePreset = 'none' | 'daily' | 'weekly' | 'monthly' | 'yearly';
export type RepeatModeOption = 'after_completion' | 'fixed_schedule';

export interface RepeatConfig {
  cadence: RepeatCadencePreset;
  interval: number;
  mode: RepeatModeOption;
  paused: boolean;
  stopped: boolean;
  templateId?: string;
}

export interface DeadlineBadge {
  label: string;
  iso: string;
  tone: 'overdue' | 'today' | 'soon' | 'normal';
  daysDiff: number;
}

export interface TitleAbsorptionResult {
  title: string;
  absorbedTags: string[];
  absorbedEffortMinutes: number | null;
}

export interface MiniCalCell {
  iso: string;
  day: number;
  inMonth: boolean;
  isToday: boolean;
  isSelected: boolean;
}

export interface MoveDestination {
  kind: 'inbox' | 'area' | 'project' | 'heading';
  id: string;
  label: string;
  sublabel?: string;
  parent: TaskParent | null;
  processing: ProcessingState;
  indent: number;
}

export interface TagTreeNode {
  tag: TagEntity;
  depth: number;
  children: TagTreeNode[];
}

export interface WhenPillDisplay {
  label: string;
  isActiveBlue: boolean;
  isAssigned: boolean;
  icon: IconName;
}

export interface NaturalDateParsed {
  kind: 'date' | 'evening' | 'someday' | 'anytime' | 'clear';
  dateIso?: string;
  planning?: PlanningBucket;
  evening?: boolean;
  label: string;
}

/**
 * Extended engine actions supported by `opending-core` WASM reducer beyond the
 * subset exported in `lib/engine/client.ts` (which is read-only for M1-6).
 */
export type ExtendedDomainAction =
  | DomainAction
  | {
      type: 'upsert_reminder';
      reminder_id: string;
      task_id: string;
      time: string;
      timezone: string;
    }
  | {
      type: 'dismiss_reminder';
      reminder_id: string;
    }
  | {
      type: 'upsert_repeat_template';
      template_id: string;
      target_kind: 'task' | 'project';
      title: string;
      notes: string;
      parent: TaskParent | null;
      mode: RepeatModeOption;
      cadence: Record<string, unknown>;
      deadline_offset_days: number | null;
      reminder_time: string | null;
      end_date: string | null;
    }
  | {
      type: 'pause_repeat_template';
      template_id: string;
      paused: boolean;
    }
  | {
      type: 'stop_repeat_template';
      template_id: string;
    };

export const EFFORT_STOPS: ReadonlyArray<{ minutes: number | null; label: string }> = [
  { minutes: null, label: 'Off' },
  { minutes: 15, label: '15m' },
  { minutes: 30, label: '30m' },
  { minutes: 45, label: '45m' },
  { minutes: 60, label: '1h' },
  { minutes: 90, label: '1h 30m' },
];

export const QUICK_KEY_SLOTS = [1, 2, 3, 4, 5, 6] as const;

export function cleanTagName(raw: string): string {
  return raw.trim().replace(/^#+/, '');
}

export function extractChecklistItems(
  raw: ReadonlyArray<Record<string, unknown>>,
): ChecklistItemEntity[] {
  const out: ChecklistItemEntity[] = [];
  for (const item of raw) {
    if (
      typeof item.id === 'string' &&
      typeof item.task_id === 'string' &&
      typeof item.text === 'string'
    ) {
      out.push({
        id: item.id,
        task_id: item.task_id,
        text: item.text,
        completed: Boolean(item.completed),
      });
    }
  }
  return out;
}

export function extractReminders(
  raw: ReadonlyArray<Record<string, unknown>>,
): ReminderEntity[] {
  const out: ReminderEntity[] = [];
  for (const item of raw) {
    if (
      typeof item.id === 'string' &&
      typeof item.task_id === 'string' &&
      typeof item.time === 'string'
    ) {
      const stateObj = item.state as Record<string, unknown> | undefined;
      const status =
        stateObj && typeof stateObj.status === 'string'
          ? (stateObj.status as ReminderEntity['state'])
          : 'pending';
      out.push({
        id: item.id,
        task_id: item.task_id,
        time: item.time,
        timezone: typeof item.timezone === 'string' ? item.timezone : 'UTC',
        state: status,
      });
    }
  }
  return out;
}

/** Preserve single-line input semantics while allowing titles to soft-wrap. */
export function readTitleField(field: HTMLTextAreaElement): string {
  const title = field.value.replace(/\n/g, '');
  if (title !== field.value) {
    const caret = field.value.slice(0, field.selectionStart).replace(/\n/g, '').length;
    field.value = title;
    field.setSelectionRange(caret, caret);
  }
  return title;
}

export function titleMirrorText(title: string): string {
  return title.replace(/\r\n?/g, '\n') + ' ';
}

function isCaretOnLastTitleLine(title: HTMLTextAreaElement, mirror: HTMLSpanElement | null): boolean {
  const { value, selectionEnd: caret } = title;
  if (title.selectionStart !== caret) return false;
  if (caret === value.length) return true;

  const text = mirror?.firstChild;
  // Measure only when the mirror matches the field and its extra sizing space.
  if (!(text instanceof Text) || text.data !== titleMirrorText(value)) return false;

  const range = document.createRange();
  range.setStart(text, caret);
  range.collapse(true);
  // At a soft-wrap boundary the range can touch both lines. Leave that ArrowDown to the browser.
  const caretRect = range.getBoundingClientRect();
  range.setStart(text, value.length);
  range.collapse(true);
  const lastLineRect = range.getBoundingClientRect();
  return caretRect.height > 0 && lastLineRect.height > 0 && caretRect.top === lastLineRect.top;
}

export function handleTitleArrowDown(
  event: KeyboardEvent & { currentTarget: HTMLTextAreaElement },
  mirror: HTMLSpanElement | null,
  notes: HTMLElement | null,
): void {
  if (
    event.key !== 'ArrowDown' ||
    event.isComposing ||
    event.shiftKey ||
    event.metaKey ||
    event.ctrlKey ||
    event.altKey ||
    !isCaretOnLastTitleLine(event.currentTarget, mirror)
  ) {
    return;
  }

  const editor = notes?.querySelector<HTMLElement>('textarea:not(:disabled), [contenteditable="true"]');
  if (editor) {
    event.preventDefault();
    editor.focus();
    return;
  }

  // The Markdown notes preview opens its textarea through its click handler.
  const preview = notes?.querySelector<HTMLElement>('[role="textbox"], [role="button"], button');
  if (!preview) return;
  event.preventDefault();
  preview.click();
}

/**
 * Live title absorption (v35):
 * Absorbs trailing-whitespace-terminated `#tag ` and `~15m ` / `~1h ` / `~1.5h `
 * tokens while preserving URLs containing `#anchor` fragments (e.g.
 * `https://docs.rs/foo#bar `).
 */
export function absorbLiveTitleTokens(input: string): TitleAbsorptionResult {
  const absorbedTags: string[] = [];
  let absorbedEffortMinutes: number | null = null;

  // Tokenize preserving whitespace segments so URL fragments (`https://...#anchor`)
  // are never mistaken for standalone `#tag` tokens.
  const parts = input.split(/(\s+)/);
  const kept: string[] = [];

  for (let i = 0; i < parts.length; i += 1) {
    const part = parts[i] ?? '';
    const nextPart = parts[i + 1];
    const hasTrailingSpace = typeof nextPart === 'string' && /^\s+$/.test(nextPart);

    // Only absorb when the user has completed the token with whitespace.
    if (!hasTrailingSpace || !part || /^\s+$/.test(part)) {
      kept.push(part);
      continue;
    }

    // Never absorb inside URLs or paths containing protocol / domain markers.
    if (/^(?:https?:\/\/|www\.|mailto:)/i.test(part) || part.includes('://')) {
      kept.push(part);
      continue;
    }

    // Standalone #tag token (must begin with #; URLs like foo.com#anchor do not).
    const tagMatch = /^#([A-Za-z0-9][A-Za-z0-9_-]{0,39})$/.exec(part);
    if (tagMatch) {
      const tagName = tagMatch[1]!;
      if (!absorbedTags.some((t) => t.toLowerCase() === tagName.toLowerCase())) {
        absorbedTags.push(tagName);
      }
      // Consume the trailing whitespace segment too so we don't leave double spaces.
      i += 1;
      // Preserve a single trailing space if user just typed the token at the end.
      if (i === parts.length - 1 && kept.length > 0 && !/\s$/.test(kept[kept.length - 1] ?? '')) {
        kept.push(' ');
      }
      continue;
    }

    // Standalone ~15m / ~1h / ~1.5h effort token.
    const effortMatch = /^~(\d+(?:\.\d+)?)(m|min|mins|h|hr|hrs)$/i.exec(part);
    if (effortMatch) {
      const value = Number.parseFloat(effortMatch[1] ?? '0');
      const unit = (effortMatch[2] ?? 'm').toLowerCase();
      const minutes = unit.startsWith('h') ? Math.round(value * 60) : Math.round(value);
      if (Number.isFinite(minutes) && minutes > 0 && minutes <= 1440) {
        absorbedEffortMinutes = minutes;
        i += 1;
        if (i === parts.length - 1 && kept.length > 0 && !/\s$/.test(kept[kept.length - 1] ?? '')) {
          kept.push(' ');
        }
        continue;
      }
    }

    kept.push(part);
  }

  let title = kept.join('');
  if (absorbedTags.length > 0 || absorbedEffortMinutes !== null) {
    title = title.replace(/\s{2,}/g, ' ').replace(/^\s+/, '');
  }

  return {
    title,
    absorbedTags,
    absorbedEffortMinutes,
  };
}

export function diffIsoDays(targetIso: string, baseIso: string): number {
  const strict = diffIsoDateDays(targetIso, baseIso);
  if (strict !== null) return strict;
  const a = parseIsoDate(targetIso);
  const b = parseIsoDate(baseIso);
  return Math.round((a.getTime() - b.getTime()) / 86_400_000);
}

export function computeDeadlineBadge(
  deadlineIso: string | null,
  todayIso: string,
): DeadlineBadge | null {
  if (!deadlineIso) return null;
  const daysDiff = diffIsoDateDays(deadlineIso, todayIso);
  if (daysDiff === null) return null;
  if (daysDiff < 0) {
    return {
      label: `${Math.abs(daysDiff)}d overdue`,
      iso: deadlineIso,
      tone: 'overdue',
      daysDiff,
    };
  }
  if (daysDiff === 0) {
    return {
      label: 'Today',
      iso: deadlineIso,
      tone: 'today',
      daysDiff,
    };
  }
  if (daysDiff <= 7) {
    return {
      label: `${daysDiff}d left`,
      iso: deadlineIso,
      tone: 'soon',
      daysDiff,
    };
  }
  return {
    label: deadlineIso,
    iso: deadlineIso,
    tone: 'normal',
    daysDiff,
  };
}

const MONTH_NAMES: Record<string, number> = {
  jan: 0,
  january: 0,
  feb: 1,
  february: 1,
  mar: 2,
  march: 2,
  apr: 3,
  april: 3,
  may: 4,
  jun: 5,
  june: 5,
  jul: 6,
  july: 6,
  aug: 7,
  august: 7,
  sep: 8,
  sept: 8,
  september: 8,
  oct: 9,
  october: 9,
  nov: 10,
  november: 10,
  dec: 11,
  december: 11,
};

export function parseNaturalDate(raw: string, todayIso: string): NaturalDateParsed | null {
  const s = raw.trim().toLowerCase();
  if (!s) return null;

  if (s === 'clear' || s === 'none' || s === 'remove') {
    return { kind: 'clear', label: 'Clear' };
  }

  if (s === 'eom' || s === 'end of month') {
    const base = parseIsoDate(todayIso);
    const eom = new Date(base.getFullYear(), base.getMonth() + 1, 0, 12, 0, 0, 0);
    const iso = toIsoDate(eom);
    return {
      kind: 'date',
      dateIso: iso,
      planning: { scheduled: iso },
      evening: false,
      label: formatShortDate(iso),
    };
  }

  const plusDays = /^\+(\d+)\s*d(?:ays?)?$/.exec(s);
  if (plusDays) {
    const n = Number.parseInt(plusDays[1] ?? '0', 10);
    if (n >= 0 && n <= 3650) {
      const iso = offsetIsoDate(todayIso, n);
      return {
        kind: 'date',
        dateIso: iso,
        planning: { scheduled: iso },
        evening: false,
        label: formatShortDate(iso),
      };
    }
  }

  const monthDay = /^([a-z]+)\s+(\d{1,2})(?:\s*,?\s*(\d{4}))?$/.exec(s);
  if (monthDay) {
    const monthIndex = MONTH_NAMES[monthDay[1] ?? ''];
    const day = Number.parseInt(monthDay[2] ?? '0', 10);
    if (monthIndex !== undefined && day >= 1 && day <= 31) {
      const base = parseIsoDate(todayIso);
      let year = monthDay[3] ? Number.parseInt(monthDay[3], 10) : base.getFullYear();
      let candidate = new Date(year, monthIndex, day, 12, 0, 0, 0);
      if (candidate.getMonth() === monthIndex) {
        if (!monthDay[3] && toIsoDate(candidate) < todayIso) {
          year += 1;
          candidate = new Date(year, monthIndex, day, 12, 0, 0, 0);
        }
        const iso = toIsoDate(candidate);
        return {
          kind: 'date',
          dateIso: iso,
          planning: { scheduled: iso },
          evening: false,
          label: formatShortDate(iso),
        };
      }
    }
  }

  const hint = parseNaturalDateHint(s, todayIso);
  if (!hint) return null;

  if (hint.evening) {
    return {
      kind: 'evening',
      dateIso: todayIso,
      planning: hint.planning,
      evening: true,
      label: hint.label,
    };
  }
  if (hint.planning === 'someday') {
    return { kind: 'someday', planning: 'someday', evening: false, label: 'Someday' };
  }
  if (hint.planning === 'active') {
    return { kind: 'anytime', planning: 'active', evening: false, label: 'Anytime' };
  }
  if (typeof hint.planning === 'object' && 'scheduled' in hint.planning) {
    return {
      kind: 'date',
      dateIso: hint.planning.scheduled,
      planning: hint.planning,
      evening: false,
      label: hint.label,
    };
  }
  return null;
}

export function buildMiniCalendar(
  year: number,
  monthIndex: number,
  todayIso: string,
  selectedIso: string | null,
): MiniCalCell[] {
  const firstOfMonth = new Date(year, monthIndex, 1, 12, 0, 0, 0);
  const startDow = firstOfMonth.getDay(); // 0 = Sun
  const start = new Date(year, monthIndex, 1 - startDow, 12, 0, 0, 0);
  const cells: MiniCalCell[] = [];

  for (let i = 0; i < 42; i += 1) {
    const d = new Date(start.getFullYear(), start.getMonth(), start.getDate() + i, 12, 0, 0, 0);
    const iso = toIsoDate(d);
    cells.push({
      iso,
      day: d.getDate(),
      inMonth: d.getMonth() === monthIndex,
      isToday: iso === todayIso,
      isSelected: selectedIso !== null && iso === selectedIso,
    });
  }
  return cells;
}

export function splitDirectAndInheritedTags(
  task: Task,
  allTags: readonly TagEntity[],
  projectById: ReadonlyMap<string, Project>,
  areaById: ReadonlyMap<string, Area>,
): { direct: TagEntity[]; inherited: TagEntity[] } {
  const tagById = new Map(allTags.map((t) => [t.id, t]));
  const directSet = new Set(task.tag_ids);
  const direct: TagEntity[] = [];
  const seenDirect = new Set<string>();

  for (const id of task.tag_ids) {
    if (seenDirect.has(id)) continue;
    const tag = tagById.get(id);
    if (tag) {
      seenDirect.add(id);
      direct.push(tag);
    }
  }

  const inheritedIds: string[] = [];
  if (task.parent) {
    if ('area' in task.parent) {
      const area = areaById.get(task.parent.area);
      if (area) inheritedIds.push(...area.tag_ids);
    } else if ('project' in task.parent) {
      const project = projectById.get(task.parent.project.project_id);
      if (project) {
        inheritedIds.push(...project.tag_ids);
        if (project.area_id) {
          const area = areaById.get(project.area_id);
          if (area) inheritedIds.push(...area.tag_ids);
        }
      }
    }
  }

  const inherited: TagEntity[] = [];
  const seenInherited = new Set<string>();
  for (const id of inheritedIds) {
    if (directSet.has(id) || seenInherited.has(id)) continue;
    const tag = tagById.get(id);
    if (tag) {
      seenInherited.add(id);
      inherited.push(tag);
    }
  }

  return { direct, inherited };
}

export function getDescendantTagIds(
  rootTagId: string,
  tags: readonly TagEntity[],
): Set<string> {
  const childrenByParent = new Map<string, string[]>();
  for (const tag of tags) {
    if (!tag.parent_id || tag.parent_id === tag.id) continue;
    const list = childrenByParent.get(tag.parent_id) ?? [];
    list.push(tag.id);
    childrenByParent.set(tag.parent_id, list);
  }

  const descendants = new Set<string>();
  const queue: string[] = [rootTagId];
  while (queue.length > 0) {
    const current = queue.shift()!;
    const children = childrenByParent.get(current) ?? [];
    for (const childId of children) {
      if (childId === rootTagId || descendants.has(childId)) continue;
      descendants.add(childId);
      queue.push(childId);
    }
  }
  return descendants;
}

export function buildTagTree(tags: readonly TagEntity[]): TagTreeNode[] {
  const byId = new Map(tags.map((t) => [t.id, t]));
  const childrenMap = new Map<string | null, TagEntity[]>();

  for (const tag of tags) {
    const parentKey = tag.parent_id && byId.has(tag.parent_id) && tag.parent_id !== tag.id
      ? tag.parent_id
      : null;
    const list = childrenMap.get(parentKey) ?? [];
    list.push(tag);
    childrenMap.set(parentKey, list);
  }

  for (const list of childrenMap.values()) {
    list.sort((a, b) => cleanTagName(a.name).localeCompare(cleanTagName(b.name)));
  }

  const visited = new Set<string>();

  function buildNodes(parentId: string | null, depth: number): TagTreeNode[] {
    const items = childrenMap.get(parentId) ?? [];
    const nodes: TagTreeNode[] = [];
    for (const tag of items) {
      if (visited.has(tag.id)) continue;
      visited.add(tag.id);
      nodes.push({
        tag,
        depth,
        children: buildNodes(tag.id, depth + 1),
      });
    }
    return nodes;
  }

  const roots = buildNodes(null, 0);

  // Fallback for any pre-existing cyclic tag groups: emit unvisited cycle nodes as roots
  // so no tag ever disappears from TagManagerView or TagPicker.
  const sortedRemaining = [...tags].sort((a, b) =>
    cleanTagName(a.name).localeCompare(cleanTagName(b.name)),
  );
  for (const tag of sortedRemaining) {
    if (visited.has(tag.id)) continue;
    visited.add(tag.id);
    roots.push({
      tag,
      depth: 0,
      children: buildNodes(tag.id, 1),
    });
  }

  return roots;
}

export function flattenTagTree(nodes: readonly TagTreeNode[]): Array<{ tag: TagEntity; depth: number }> {
  const out: Array<{ tag: TagEntity; depth: number }> = [];
  function walk(list: readonly TagTreeNode[]): void {
    for (const node of list) {
      out.push({ tag: node.tag, depth: node.depth });
      walk(node.children);
    }
  }
  walk(nodes);
  return out;
}

export function buildMoveDestinations(
  areas: readonly Area[],
  projects: readonly Project[],
  headings: readonly HeadingEntity[],
  rawQuery: string,
): { items: MoveDestination[]; canCreateProject: boolean; trimmedQuery: string } {
  const trimmedQuery = rawQuery.trim();
  const q = trimmedQuery.toLowerCase();

  const activeProjects = projects.filter(
    (p) => p.trashed_at === null && p.logged_at === null && p.lifecycle.status === 'open',
  );
  const areaById = new Map(areas.map((a) => [a.id, a]));
  const activeHeadingsByProject = new Map<string, HeadingEntity[]>();
  for (const h of headings) {
    if (h.archived_at !== null) continue;
    const list = activeHeadingsByProject.get(h.project_id) ?? [];
    list.push(h);
    activeHeadingsByProject.set(h.project_id, list);
  }

  const all: MoveDestination[] = [
    {
      kind: 'inbox',
      id: 'inbox',
      label: 'Inbox (No List)',
      parent: null,
      processing: 'inbox',
      indent: 0,
    },
  ];

  for (const area of areas) {
    all.push({
      kind: 'area',
      id: area.id,
      label: area.name,
      sublabel: 'Area',
      parent: { area: area.id },
      processing: 'processed',
      indent: 0,
    });
  }

  for (const project of activeProjects) {
    const areaName = project.area_id ? areaById.get(project.area_id)?.name : undefined;
    all.push({
      kind: 'project',
      id: project.id,
      label: project.title,
      sublabel: areaName ? `Project · ${areaName}` : 'Project',
      parent: { project: { project_id: project.id, heading_id: null } },
      processing: 'processed',
      indent: 0,
    });

    const projectHeadings = activeHeadingsByProject.get(project.id) ?? [];
    for (const heading of projectHeadings) {
      all.push({
        kind: 'heading',
        id: heading.id,
        label: `${project.title} › ${heading.title}`,
        sublabel: 'Heading',
        parent: { project: { project_id: project.id, heading_id: heading.id } },
        processing: 'processed',
        indent: 1,
      });
    }
  }

  const items = q
    ? all.filter((dest) => {
        const hay = `${dest.label} ${dest.sublabel ?? ''}`.toLowerCase();
        return hay.includes(q);
      })
    : all;

  const exactProjectMatch = activeProjects.some(
    (p) => p.title.trim().toLowerCase() === q,
  );
  const canCreateProject = trimmedQuery.length > 0 && !exactProjectMatch;

  return { items, canCreateProject, trimmedQuery };
}

export function formatWhenPillLabel(
  task: Task,
  plan: UserTaskPlan | undefined,
  todayIso: string,
): WhenPillDisplay {
  const scheduled = getTaskScheduledDate(plan);
  if (scheduled) {
    if (scheduled <= todayIso) {
      if (plan?.evening_intent) {
        return {
          label: 'This Evening',
          isActiveBlue: false,
          isAssigned: true,
          icon: 'moon',
        };
      }
      return {
        label: 'Today',
        isActiveBlue: true,
        isAssigned: true,
        icon: 'star',
      };
    }
    if (scheduled === offsetIsoDate(todayIso, 1)) {
      return {
        label: 'Tomorrow',
        isActiveBlue: false,
        isAssigned: true,
        icon: 'calendar',
      };
    }
    return {
      label: formatShortDate(scheduled),
      isActiveBlue: false,
      isAssigned: true,
      icon: 'calendar',
    };
  }

  if (plan?.planning === 'someday') {
    return {
      label: 'Someday',
      isActiveBlue: false,
      isAssigned: true,
      icon: 'archive-box',
    };
  }

  if (task.processing === 'processed' || plan?.planning === 'active') {
    return {
      label: 'Anytime',
      isActiveBlue: false,
      isAssigned: false,
      icon: 'layers',
    };
  }

  return {
    label: 'When',
    isActiveBlue: false,
    isAssigned: false,
    icon: 'calendar',
  };
}

export function formatMoveBreadcrumb(
  task: Task,
  projects: readonly Project[],
  areas: readonly Area[],
  headings: readonly HeadingEntity[],
): string | null {
  const projectId = getTaskProjectId(task);
  if (projectId) {
    const project = projects.find((p) => p.id === projectId);
    if (!project) return null;
    const headingId = getTaskHeadingId(task);
    if (headingId) {
      const heading = headings.find((h) => h.id === headingId);
      if (heading) {
        return `${project.title} › ${heading.title}`;
      }
    }
    return project.title;
  }
  const areaId = getTaskAreaId(task);
  if (areaId) {
    const area = areas.find((a) => a.id === areaId);
    return area?.name ?? null;
  }
  return null;
}

const WEEKDAY_KEYS = ['sun', 'mon', 'tue', 'wed', 'thu', 'fri', 'sat'] as const;

export function buildRepeatCadence(
  preset: Exclude<RepeatCadencePreset, 'none'>,
  interval: number,
  todayIso: string,
): Record<string, unknown> {
  const safeInterval = Math.max(1, Math.min(99, Math.round(interval || 1)));
  const dt = parseIsoDate(todayIso);
  switch (preset) {
    case 'daily':
      return { unit: 'daily', interval: safeInterval };
    case 'weekly':
      return {
        unit: 'weekly',
        interval: safeInterval,
        weekdays: [WEEKDAY_KEYS[dt.getDay()] ?? 'mon'],
      };
    case 'monthly':
      return {
        unit: 'monthly',
        interval: safeInterval,
        day_rule: { rule: 'day_of_month', day: dt.getDate() },
      };
    case 'yearly':
      return {
        unit: 'yearly',
        interval: safeInterval,
        month: dt.getMonth() + 1,
        day_rule: { rule: 'day_of_month', day: dt.getDate() },
      };
  }
}

export function parseRepeatConfig(template: RepeatTemplateEntity | undefined): RepeatConfig {
  if (!template || template.stopped_at !== null) {
    return {
      cadence: 'none',
      interval: 1,
      mode: 'after_completion',
      paused: false,
      stopped: Boolean(template?.stopped_at),
      templateId: template?.id,
    };
  }

  let cadence: RepeatCadencePreset = 'daily';
  let interval = 1;
  if (template.cadence && typeof template.cadence === 'object') {
    const obj = template.cadence as Record<string, unknown>;
    if (
      obj.unit === 'daily' ||
      obj.unit === 'weekly' ||
      obj.unit === 'monthly' ||
      obj.unit === 'yearly'
    ) {
      cadence = obj.unit;
    }
    if (typeof obj.interval === 'number' && obj.interval >= 1) {
      interval = obj.interval;
    }
  }

  const mode: RepeatModeOption =
    template.mode === 'fixed_schedule' ? 'fixed_schedule' : 'after_completion';

  return {
    cadence,
    interval,
    mode,
    paused: template.paused,
    stopped: template.stopped_at !== null,
    templateId: template.id,
  };
}

export function getLocalTimezone(): string {
  try {
    const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
    return tz && tz.trim().length > 0 ? tz : 'UTC';
  } catch {
    return 'UTC';
  }
}

export function groupChecklistByTask(
  items: readonly ChecklistItemEntity[],
): Map<string, ChecklistItemEntity[]> {
  const map = new Map<string, ChecklistItemEntity[]>();
  for (const item of items) {
    const list = map.get(item.task_id) ?? [];
    list.push(item);
    map.set(item.task_id, list);
  }
  return map;
}

export function indexRemindersByTask(
  reminders: readonly ReminderEntity[],
): Map<string, ReminderEntity> {
  const map = new Map<string, ReminderEntity>();
  for (const r of reminders) {
    if (r.state !== 'dismissed') {
      map.set(r.task_id, r);
    }
  }
  return map;
}

export function countTagUsage(
  tasks: readonly Task[],
  projects: readonly Project[],
  areas: readonly Area[],
): Map<string, number> {
  const counts = new Map<string, number>();
  for (const t of tasks) {
    if (t.trashed_at) continue;
    for (const id of t.tag_ids) {
      counts.set(id, (counts.get(id) ?? 0) + 1);
    }
  }
  for (const p of projects) {
    if (p.trashed_at) continue;
    for (const id of p.tag_ids) {
      counts.set(id, (counts.get(id) ?? 0) + 1);
    }
  }
  for (const a of areas) {
    for (const id of a.tag_ids) {
      counts.set(id, (counts.get(id) ?? 0) + 1);
    }
  }
  return counts;
}
