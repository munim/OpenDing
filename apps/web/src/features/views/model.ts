import type {
  Area,
  PlanningBucket,
  Project,
  Task,
  TaskParent,
  UserTaskPlan,
} from '../../lib/engine/client';

export type LogMode = 'manual' | 'immediate';
export type LogbookFilter = 'all' | 'completed' | 'canceled';

export interface TagEntity {
  id: string;
  name: string;
  parent_id: string | null;
  shortcut_slot: number | null;
}

export interface HeadingEntity {
  id: string;
  project_id: string;
  title: string;
  archived_at: number | null;
  trashed_at?: number | null;
  created_at?: number;
}

export interface RepeatTemplateEntity {
  id: string;
  title: string;
  target_kind: string;
  cadence: unknown;
  mode: unknown;
  paused: boolean;
  stopped_at: number | null;
  parent: TaskParent | null;
}

export interface CalendarEvent {
  id: string;
  dayOffset: number;
  time: string;
  title: string;
  calendar?: string;
}

export interface CarriedOverBadge {
  /** Number of calendar days past the scheduled start date (>= 1). */
  startDaysOverdue: number;
  /** Scheduled start date ISO string (YYYY-MM-DD). */
  scheduledIso: string;
  /** Human-readable age label: "Yesterday" for 1 day, "Nd overdue" for >= 2 days. */
  label: string;
  /** Compact overdue age label: "1d", "2d", "5d". */
  compactAgeLabel: string;
  /** Relative sub-line age label: "Yesterday" for 1 day, "2d ago" for >= 2 days. */
  relativeAgeLabel: string;
  /** Carried-over date label: "Yesterday" for 1 day, short date (e.g. "Nov 30") for >= 2 days. */
  dateLabel: string;
  /** Accessible screen-reader description including the scheduled date. */
  ariaLabel: string;
}

export interface TaskOverdueState {
  /** Carried-over scheduled start date info (scheduled < todayIso on open task), or null. */
  carriedOver: CarriedOverBadge | null;
  /** Number of days past scheduled start date (0 if not carried over). */
  startDaysOverdue: number;
  /** Whether the task has a missed deadline (deadline < todayIso on open task). */
  isDeadlineOverdue: boolean;
  /** Number of days past deadline (0 if deadline not missed). */
  deadlineDaysOverdue: number;
  /** True when either start date is carried over or deadline is missed (open task only). */
  isOverdue: boolean;
}

export interface TaskRowContext {
  task: Task;
  plan?: UserTaskPlan;
  project?: Project;
  area?: Area;
  tags: TagEntity[];
  isEvening: boolean;
  isOverdue: boolean;
  isToday: boolean;
  todayIso?: string;
  showTodayStar?: boolean;
  showProjectBadge?: boolean;
  showStartPrefix?: boolean;
  showStopDate?: boolean;
  isInbox?: boolean;
}

export interface NaturalDateResult {
  planning: PlanningBucket;
  evening: boolean;
  label: string;
}

export interface GroupedTaskSection {
  kind: 'area' | 'project';
  id: string;
  title: string;
  areaName?: string;
  progress?: number;
  tasks: Task[];
}

export function parseIsoDate(iso: string): Date {
  const [y, m, d] = iso.split('-').map((n) => Number.parseInt(n, 10));
  return new Date(y || 2026, (m || 1) - 1, d || 1, 12, 0, 0, 0);
}

export function toIsoDate(date: Date): string {
  const year = date.getFullYear().toString().padStart(4, '0');
  const month = (date.getMonth() + 1).toString().padStart(2, '0');
  const day = date.getDate().toString().padStart(2, '0');
  return `${year}-${month}-${day}`;
}

export function offsetIsoDate(baseIso: string, deltaDays: number): string {
  const d = parseIsoDate(baseIso);
  d.setDate(d.getDate() + deltaDays);
  return toIsoDate(d);
}

/**
 * Returns the ISO date (`YYYY-MM-DD`) of the upcoming Monday strictly after `todayIso`.
 * Monday -> +7d, Tuesday -> +6d, ..., Sunday -> +1d.
 */
export function getNextMondayIso(todayIso: string): string {
  const currentDay = parseIsoDate(todayIso).getDay();
  const delta = (8 - currentDay) % 7 || 7;
  return offsetIsoDate(todayIso, delta);
}

export function formatFullDate(iso: string): string {
  return parseIsoDate(iso).toLocaleDateString(undefined, {
    weekday: 'long',
    month: 'short',
    day: 'numeric',
  });
}

export function formatShortDate(iso: string): string {
  return parseIsoDate(iso).toLocaleDateString(undefined, {
    month: 'short',
    day: 'numeric',
  });
}

export function formatWeekdayShort(iso: string): string {
  return parseIsoDate(iso).toLocaleDateString(undefined, { weekday: 'short' });
}

export function formatDayHeading(iso: string, offset: number): string {
  const dt = parseIsoDate(iso);
  if (offset === 1) {
    return `Tomorrow · ${dt.toLocaleDateString(undefined, { weekday: 'long' })}`;
  }
  return dt.toLocaleDateString(undefined, { weekday: 'long', month: 'short' });
}

export function formatMonthYear(iso: string): string {
  return parseIsoDate(iso).toLocaleDateString(undefined, {
    month: 'long',
    year: 'numeric',
  });
}

export function formatTimestampDate(epochMs: number): string {
  return toIsoDate(new Date(epochMs));
}

export function formatEffort(minutes: number): string {
  if (!Number.isFinite(minutes) || minutes <= 0) return '';
  if (minutes < 60) return `${Math.round(minutes)}m`;
  const hrs = Math.floor(minutes / 60);
  const rem = Math.round(minutes % 60);
  return rem > 0 ? `${hrs}h ${rem}m` : `${hrs}h`;
}

const WEEKDAY_MAP: Record<string, number> = {
  sun: 0,
  sunday: 0,
  mon: 1,
  monday: 1,
  tue: 2,
  tues: 2,
  tuesday: 2,
  wed: 3,
  wednesday: 3,
  thu: 4,
  thur: 4,
  thurs: 4,
  thursday: 4,
  fri: 5,
  friday: 5,
  sat: 6,
  saturday: 6,
};

export function parseNaturalDateHint(
  rawInput: string,
  todayIso: string,
): NaturalDateResult | null {
  const s = rawInput.trim().toLowerCase();
  if (!s) return null;

  if (s === 'today' || s === 'tod') {
    return {
      planning: { scheduled: todayIso },
      evening: false,
      label: `Today · ${formatShortDate(todayIso)}`,
    };
  }

  if (s === 'tonight' || s === 'evening' || s === 'this evening' || s === 'eve') {
    return {
      planning: { scheduled: todayIso },
      evening: true,
      label: `This Evening · ${formatShortDate(todayIso)}`,
    };
  }

  if (s === 'tomorrow' || s === 'tmr' || s === 'tom') {
    const d = offsetIsoDate(todayIso, 1);
    return {
      planning: { scheduled: d },
      evening: false,
      label: `Tomorrow · ${formatShortDate(d)}`,
    };
  }

  if (s === 'someday' || s === 'later') {
    return {
      planning: 'someday',
      evening: false,
      label: 'Someday',
    };
  }

  if (s === 'anytime' || s === 'active') {
    return {
      planning: 'active',
      evening: false,
      label: 'Anytime',
    };
  }

  if (s === 'next week') {
    const d = offsetIsoDate(todayIso, 7);
    return {
      planning: { scheduled: d },
      evening: false,
      label: formatShortDate(d),
    };
  }

  const inDaysMatch = /^in\s+(\d+)\s*d(?:ays?)?$/.exec(s);
  if (inDaysMatch) {
    const days = Number.parseInt(inDaysMatch[1] ?? '0', 10);
    if (days >= 0 && days <= 3650) {
      const d = offsetIsoDate(todayIso, days);
      return {
        planning: { scheduled: d },
        evening: false,
        label: formatShortDate(d),
      };
    }
  }

  const nextWdMatch = /^(?:next\s+)?([a-z]+)$/.exec(s);
  if (nextWdMatch) {
    const wdKey = nextWdMatch[1] ?? '';
    const targetDay = WEEKDAY_MAP[wdKey];
    if (targetDay !== undefined) {
      const base = parseIsoDate(todayIso);
      const currentDay = base.getDay();
      let delta = (targetDay - currentDay + 7) % 7;
      if (delta === 0) delta = 7;
      const d = offsetIsoDate(todayIso, delta);
      return {
        planning: { scheduled: d },
        evening: false,
        label: `${formatWeekdayShort(d)} · ${formatShortDate(d)}`,
      };
    }
  }

  if (/^\d{4}-\d{2}-\d{2}$/.test(s)) {
    return {
      planning: { scheduled: s },
      evening: false,
      label: formatShortDate(s),
    };
  }

  return null;
}

export function buildPlanMap(
  plans: readonly UserTaskPlan[],
  userId?: string,
): Map<string, UserTaskPlan> {
  const map = new Map<string, UserTaskPlan>();
  for (const plan of plans) {
    if (!userId || plan.user_id === userId) {
      map.set(plan.task_id, plan);
    }
  }
  return map;
}

export function getTaskScheduledDate(plan?: UserTaskPlan): string | null {
  if (!plan) return null;
  if (typeof plan.planning === 'object' && plan.planning !== null && 'scheduled' in plan.planning) {
    return plan.planning.scheduled;
  }
  return null;
}

export function getTaskProjectId(task: Task): string | null {
  if (task.parent && 'project' in task.parent) {
    return task.parent.project.project_id;
  }
  return null;
}

export function getTaskHeadingId(task: Task): string | null {
  if (task.parent && 'project' in task.parent) {
    return task.parent.project.heading_id;
  }
  return null;
}

export function buildArchivedHeadingIdSet(headings: readonly HeadingEntity[]): Set<string> {
  const ids = new Set<string>();
  for (const heading of headings) {
    if (heading.archived_at !== null) {
      ids.add(heading.id);
    }
  }
  return ids;
}

export function isTaskInArchivedHeading(
  task: Task,
  archivedHeadingIds?: ReadonlySet<string>,
): boolean {
  if (!archivedHeadingIds || archivedHeadingIds.size === 0) return false;
  const headingId = getTaskHeadingId(task);
  return headingId !== null && archivedHeadingIds.has(headingId);
}

export function getTaskAreaId(task: Task): string | null {
  if (task.parent && 'area' in task.parent) {
    return task.parent.area;
  }
  return null;
}

export function isTaskOpen(task: Task): boolean {
  return !task.trashed_at && !task.logged_at && task.lifecycle.status === 'open';
}

export function isTaskCompleted(task: Task): boolean {
  return task.lifecycle.status === 'completed';
}

export function isTaskCanceled(task: Task): boolean {
  return task.lifecycle.status === 'canceled';
}

export function isTaskClosed(task: Task): boolean {
  return task.lifecycle.status !== 'open';
}

export function isTaskUnloggedClosed(task: Task): boolean {
  return !task.trashed_at && !task.logged_at && task.lifecycle.status !== 'open';
}

export function isTaskInInbox(task: Task, archivedHeadingIds?: ReadonlySet<string>): boolean {
  if (isTaskInArchivedHeading(task, archivedHeadingIds)) return false;
  return !task.trashed_at && !task.logged_at && task.processing === 'inbox';
}

export function isTaskInToday(
  task: Task,
  plan: UserTaskPlan | undefined,
  todayIso: string,
  archivedHeadingIds?: ReadonlySet<string>,
): boolean {
  if (task.trashed_at || task.logged_at || isTaskInArchivedHeading(task, archivedHeadingIds)) {
    return false;
  }
  const scheduled = getTaskScheduledDate(plan);
  return scheduled !== null && scheduled <= todayIso;
}

const STRICT_ISO_DATE_RE = /^(\d{4})-(\d{2})-(\d{2})$/;

function parseStrictIsoDayNumber(iso: string | null | undefined): number | null {
  if (!iso) return null;
  const match = STRICT_ISO_DATE_RE.exec(iso.trim());
  if (!match) return null;
  const year = Number.parseInt(match[1]!, 10);
  const month = Number.parseInt(match[2]!, 10);
  const day = Number.parseInt(match[3]!, 10);
  if (month < 1 || month > 12 || day < 1 || day > 31) return null;
  const utcMs = Date.UTC(year, month - 1, day);
  const check = new Date(utcMs);
  if (
    check.getUTCFullYear() !== year ||
    check.getUTCMonth() !== month - 1 ||
    check.getUTCDate() !== day
  ) {
    return null;
  }
  return Math.floor(utcMs / 86_400_000);
}

/**
 * Timezone- and DST-safe calendar day difference (`targetIso - baseIso`) for
 * strict `YYYY-MM-DD` strings. Returns `null` if either date is invalid.
 */
export function diffIsoDateDays(targetIso: string, baseIso: string): number | null {
  const targetDay = parseStrictIsoDayNumber(targetIso);
  const baseDay = parseStrictIsoDayNumber(baseIso);
  if (targetDay === null || baseDay === null) return null;
  return targetDay - baseDay;
}

export function formatOverdueCompactAge(days: number): string {
  const normalized = Math.floor(days);
  if (!Number.isFinite(normalized) || normalized < 1) return '';
  return `${normalized}d`;
}

export function formatOverdueRelativeAge(days: number): string {
  const normalized = Math.floor(days);
  if (!Number.isFinite(normalized) || normalized < 1) return '';
  return normalized === 1 ? 'Yesterday' : `${normalized}d ago`;
}

/**
 * Formats a carried-over start date relative to `todayIso`:
 * - Returns `"Yesterday"` when exactly 1 calendar day before `todayIso`.
 * - Returns short month + day (matching `formatShortDate`, e.g. `"Nov 30"`) for 2+ days overdue.
 * - Returns `""` when not overdue or either date is invalid.
 */
export function formatCarriedOverDate(scheduledIso: string, todayIso: string): string {
  const daysOverdue = diffIsoDateDays(todayIso, scheduledIso);
  if (daysOverdue === null || daysOverdue < 1) return '';
  if (daysOverdue === 1) return 'Yesterday';
  return formatShortDate(scheduledIso);
}

export function computeCarriedOverBadge(
  task: Task,
  plan: UserTaskPlan | undefined,
  todayIso: string,
): CarriedOverBadge | null {
  if (!isTaskOpen(task)) return null;
  const scheduledIso = getTaskScheduledDate(plan);
  if (!scheduledIso) return null;
  const daysOverdue = diffIsoDateDays(todayIso, scheduledIso);
  if (daysOverdue === null || daysOverdue < 1) return null;
  const label = daysOverdue === 1 ? 'Yesterday' : `${daysOverdue}d overdue`;
  const compactAgeLabel = formatOverdueCompactAge(daysOverdue);
  const relativeAgeLabel = formatOverdueRelativeAge(daysOverdue);
  const dateLabel = formatCarriedOverDate(scheduledIso, todayIso);
  const ariaLabel =
    daysOverdue === 1
      ? `Carried over from yesterday (${scheduledIso})`
      : `Carried over ${daysOverdue} days from ${scheduledIso}`;
  return {
    startDaysOverdue: daysOverdue,
    scheduledIso,
    label,
    compactAgeLabel,
    relativeAgeLabel,
    dateLabel,
    ariaLabel,
  };
}

export function computeTaskOverdueState(
  task: Task,
  plan: UserTaskPlan | undefined,
  todayIso: string,
): TaskOverdueState {
  if (!isTaskOpen(task)) {
    return {
      carriedOver: null,
      startDaysOverdue: 0,
      isDeadlineOverdue: false,
      deadlineDaysOverdue: 0,
      isOverdue: false,
    };
  }
  const carriedOver = computeCarriedOverBadge(task, plan, todayIso);
  const deadlineDiff = task.deadline ? diffIsoDateDays(todayIso, task.deadline) : null;
  const deadlineDaysOverdue = deadlineDiff !== null && deadlineDiff >= 1 ? deadlineDiff : 0;
  const isDeadlineOverdue = deadlineDaysOverdue > 0;
  return {
    carriedOver,
    startDaysOverdue: carriedOver?.startDaysOverdue ?? 0,
    isDeadlineOverdue,
    deadlineDaysOverdue,
    isOverdue: carriedOver !== null || isDeadlineOverdue,
  };
}

export function isTaskOverdue(
  task: Task,
  plan: UserTaskPlan | undefined,
  todayIso: string,
): boolean {
  return computeTaskOverdueState(task, plan, todayIso).isOverdue;
}

export function isTaskEvening(
  task: Task,
  plan: UserTaskPlan | undefined,
  todayIso: string,
  archivedHeadingIds?: ReadonlySet<string>,
): boolean {
  return isTaskInToday(task, plan, todayIso, archivedHeadingIds) && Boolean(plan?.evening_intent);
}

export function isTaskInUpcoming(
  task: Task,
  plan: UserTaskPlan | undefined,
  todayIso: string,
  archivedHeadingIds?: ReadonlySet<string>,
): boolean {
  if (task.trashed_at || task.logged_at || isTaskInArchivedHeading(task, archivedHeadingIds)) {
    return false;
  }
  const scheduled = getTaskScheduledDate(plan);
  return scheduled !== null && scheduled > todayIso;
}

export function isTaskInSomeday(
  task: Task,
  plan: UserTaskPlan | undefined,
  archivedHeadingIds?: ReadonlySet<string>,
): boolean {
  if (task.trashed_at || task.logged_at || isTaskInArchivedHeading(task, archivedHeadingIds)) {
    return false;
  }
  return plan?.planning === 'someday';
}

export function isTaskInAnytime(
  task: Task,
  plan: UserTaskPlan | undefined,
  todayIso: string,
  archivedHeadingIds?: ReadonlySet<string>,
): boolean {
  if (
    task.trashed_at ||
    task.logged_at ||
    task.processing !== 'processed' ||
    isTaskInArchivedHeading(task, archivedHeadingIds)
  ) {
    return false;
  }
  if (!plan || plan.planning === 'active') return true;
  if (plan.planning === 'someday') return false;
  return plan.planning.scheduled <= todayIso;
}

export function isProjectActive(project: Project): boolean {
  return (
    !project.trashed_at &&
    !project.logged_at &&
    project.lifecycle.status === 'open' &&
    project.planning !== 'someday'
  );
}

export function isProjectSomeday(project: Project): boolean {
  return (
    !project.trashed_at &&
    !project.logged_at &&
    project.lifecycle.status === 'open' &&
    project.planning === 'someday'
  );
}

export function isProjectLogged(project: Project): boolean {
  return !project.trashed_at && (project.logged_at !== null || project.lifecycle.status !== 'open');
}

export function computeProjectProgress(
  projectId: string,
  tasks: readonly Task[],
  archivedHeadingIds?: ReadonlySet<string>,
): { completed: number; open: number; total: number; ratio: number } {
  let completed = 0;
  let open = 0;
  for (const task of tasks) {
    if (task.trashed_at) continue;
    if (getTaskProjectId(task) !== projectId) continue;
    if (isTaskInArchivedHeading(task, archivedHeadingIds)) continue;
    if (task.lifecycle.status === 'completed') {
      completed += 1;
    } else if (task.lifecycle.status === 'open') {
      open += 1;
    }
  }
  const total = completed + open;
  return {
    completed,
    open,
    total,
    ratio: total > 0 ? completed / total : 0,
  };
}

export function extractTags(raw: ReadonlyArray<Record<string, unknown>>): TagEntity[] {
  const result: TagEntity[] = [];
  for (const item of raw) {
    if (typeof item.id === 'string' && typeof item.name === 'string') {
      result.push({
        id: item.id,
        name: item.name,
        parent_id: typeof item.parent_id === 'string' ? item.parent_id : null,
        shortcut_slot: typeof item.shortcut_slot === 'number' ? item.shortcut_slot : null,
      });
    }
  }
  return result;
}

export function extractHeadings(raw: ReadonlyArray<Record<string, unknown>>): HeadingEntity[] {
  const result: HeadingEntity[] = [];
  for (const item of raw) {
    if (
      typeof item.id === 'string' &&
      typeof item.project_id === 'string' &&
      typeof item.title === 'string'
    ) {
      result.push({
        id: item.id,
        project_id: item.project_id,
        title: item.title,
        archived_at: typeof item.archived_at === 'number' ? item.archived_at : null,
        trashed_at: typeof item.trashed_at === 'number' ? item.trashed_at : null,
        ...(typeof item.created_at === 'number' ? { created_at: item.created_at } : {}),
      });
    }
  }
  return result;
}

export function extractRepeatTemplates(
  raw: ReadonlyArray<Record<string, unknown>>,
): RepeatTemplateEntity[] {
  const result: RepeatTemplateEntity[] = [];
  for (const item of raw) {
    if (typeof item.id === 'string' && typeof item.title === 'string') {
      result.push({
        id: item.id,
        title: item.title,
        target_kind: typeof item.target_kind === 'string' ? item.target_kind : 'task',
        cadence: item.cadence ?? null,
        mode: item.mode ?? null,
        paused: Boolean(item.paused),
        stopped_at: typeof item.stopped_at === 'number' ? item.stopped_at : null,
        parent: (item.parent as TaskParent | null) ?? null,
      });
    }
  }
  return result;
}

export function getEffectiveTagIds(
  task: Task,
  projectById: ReadonlyMap<string, Project>,
  areaById: ReadonlyMap<string, Area>,
): string[] {
  const set = new Set<string>(task.tag_ids);
  const projectId = getTaskProjectId(task);
  if (projectId) {
    const project = projectById.get(projectId);
    if (project) {
      for (const id of project.tag_ids) set.add(id);
      if (project.area_id) {
        const area = areaById.get(project.area_id);
        if (area) {
          for (const id of area.tag_ids) set.add(id);
        }
      }
    }
  } else {
    const areaId = getTaskAreaId(task);
    if (areaId) {
      const area = areaById.get(areaId);
      if (area) {
        for (const id of area.tag_ids) set.add(id);
      }
    }
  }
  return [...set];
}

export function matchesAllTags(
  task: Task,
  selectedTagIds: readonly string[],
  projectById: ReadonlyMap<string, Project>,
  areaById: ReadonlyMap<string, Area>,
): boolean {
  if (selectedTagIds.length === 0) return true;
  const effective = new Set(getEffectiveTagIds(task, projectById, areaById));
  return selectedTagIds.every((id) => effective.has(id));
}

export function collectScopeTags(
  tasks: readonly Task[],
  allTags: readonly TagEntity[],
  projectById: ReadonlyMap<string, Project>,
  areaById: ReadonlyMap<string, Area>,
): TagEntity[] {
  const tagById = new Map(allTags.map((t) => [t.id, t]));
  const seen = new Set<string>();
  const result: TagEntity[] = [];
  for (const task of tasks) {
    for (const tagId of getEffectiveTagIds(task, projectById, areaById)) {
      if (seen.has(tagId)) continue;
      seen.add(tagId);
      const entity = tagById.get(tagId);
      if (entity) result.push(entity);
    }
  }
  return result.sort((a, b) => a.name.localeCompare(b.name));
}

export function formatCadenceLabel(cadence: unknown): string {
  if (!cadence) return 'Repeating';
  if (typeof cadence === 'string') return cadence;
  if (typeof cadence === 'object') {
    const obj = cadence as Record<string, unknown>;
    if ('daily' in obj) {
      const interval = (obj.daily as { interval?: number })?.interval ?? 1;
      return interval === 1 ? 'Daily' : `Every ${interval} days`;
    }
    if ('weekly' in obj) {
      const interval = (obj.weekly as { interval?: number })?.interval ?? 1;
      return interval === 1 ? 'Weekly' : `Every ${interval} weeks`;
    }
    if ('monthly_by_day' in obj || 'monthly_by_weekday' in obj) {
      return 'Monthly';
    }
    if ('yearly' in obj) {
      return 'Yearly';
    }
  }
  return 'Repeating';
}

export function forecastTemplateDateInWindow(
  template: RepeatTemplateEntity,
  todayIso: string,
  tasks: readonly Task[],
  windowDays = 7,
): string | null {
  if (template.paused || template.stopped_at !== null) return null;

  // Find latest occurrence date for this template if any
  let latestOcc: string | null = null;
  for (const task of tasks) {
    if (task.repeat_occurrence?.template_id === template.id) {
      const occ = task.repeat_occurrence.occurrence_date;
      if (!latestOcc || occ > latestOcc) {
        latestOcc = occ;
      }
    }
  }

  let stepDays = 7;
  if (template.cadence && typeof template.cadence === 'object') {
    const c = template.cadence as Record<string, unknown>;
    if ('daily' in c) {
      stepDays = Math.max(1, Number((c.daily as { interval?: number })?.interval ?? 1));
    } else if ('weekly' in c) {
      stepDays = Math.max(1, Number((c.weekly as { interval?: number })?.interval ?? 1)) * 7;
    } else if ('monthly_by_day' in c || 'monthly_by_weekday' in c) {
      stepDays = 30;
    } else if ('yearly' in c) {
      stepDays = 365;
    }
  }

  let candidate = offsetIsoDate(latestOcc ?? todayIso, stepDays);
  const maxDate = offsetIsoDate(todayIso, windowDays);
  while (candidate <= todayIso) {
    candidate = offsetIsoDate(candidate, stepDays);
  }
  return candidate <= maxDate ? candidate : null;
}

export function groupTasksByHierarchy(
  tasks: readonly Task[],
  areas: readonly Area[],
  projects: readonly Project[],
  allTasksForProgress: readonly Task[] = tasks,
  archivedHeadingIds?: ReadonlySet<string>,
): { loose: Task[]; groups: GroupedTaskSection[] } {
  const loose: Task[] = [];
  const byProject = new Map<string, Task[]>();
  const byArea = new Map<string, Task[]>();

  for (const task of tasks) {
    if (isTaskInArchivedHeading(task, archivedHeadingIds)) continue;
    const projectId = getTaskProjectId(task);
    if (projectId) {
      const bucket = byProject.get(projectId) ?? [];
      bucket.push(task);
      byProject.set(projectId, bucket);
      continue;
    }
    const areaId = getTaskAreaId(task);
    if (areaId) {
      const bucket = byArea.get(areaId) ?? [];
      bucket.push(task);
      byArea.set(areaId, bucket);
      continue;
    }
    loose.push(task);
  }

  const groups: GroupedTaskSection[] = [];
  const emittedProjectIds = new Set<string>();

  // Standalone projects first (matches sidebar order: loose projects then Areas + their projects)
  for (const project of projects) {
    if (project.area_id !== null) continue;
    const pTasks = byProject.get(project.id);
    if (!pTasks || pTasks.length === 0) continue;
    emittedProjectIds.add(project.id);
    groups.push({
      kind: 'project',
      id: project.id,
      title: project.title,
      progress: computeProjectProgress(project.id, allTasksForProgress, archivedHeadingIds).ratio,
      tasks: pTasks,
    });
  }

  // Areas in sidebar order, followed by their child projects
  for (const area of areas) {
    const aTasks = byArea.get(area.id);
    if (aTasks && aTasks.length > 0) {
      groups.push({
        kind: 'area',
        id: area.id,
        title: area.name,
        tasks: aTasks,
      });
    }
    for (const project of projects) {
      if (project.area_id !== area.id) continue;
      const pTasks = byProject.get(project.id);
      if (!pTasks || pTasks.length === 0) continue;
      emittedProjectIds.add(project.id);
      groups.push({
        kind: 'project',
        id: project.id,
        title: project.title,
        areaName: area.name,
        progress: computeProjectProgress(project.id, allTasksForProgress, archivedHeadingIds).ratio,
        tasks: pTasks,
      });
    }
  }

  // Any remaining projects whose area wasn't in `areas`
  for (const project of projects) {
    if (emittedProjectIds.has(project.id)) continue;
    const pTasks = byProject.get(project.id);
    if (!pTasks || pTasks.length === 0) continue;
    groups.push({
      kind: 'project',
      id: project.id,
      title: project.title,
      progress: computeProjectProgress(project.id, allTasksForProgress, archivedHeadingIds).ratio,
      tasks: pTasks,
    });
  }

  return { loose, groups };
}
