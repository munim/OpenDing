import type { Area, Project } from '../../lib/engine/client';
import type { IconName } from '../../lib/icons/icons';
import type { OverdueStyle } from '../../lib/ui/overdueStyle.svelte';
import {
  cleanTagName,
  computeDeadlineBadge,
  formatMoveBreadcrumb,
  parseRepeatConfig,
  splitDirectAndInheritedTags,
  type ChecklistItemEntity,
  type ReminderEntity,
} from '../task-editor/model';
import {
  computeTaskOverdueState,
  formatEffort,
  formatShortDate,
  formatTimestampDate,
  getTaskAreaId,
  getTaskProjectId,
  getTaskScheduledDate,
  isTaskOpen,
  type HeadingEntity,
  type RepeatTemplateEntity,
  type TagEntity,
  type TaskRowContext,
} from '../views/model';

export type TaskRowVariant = 'editor' | 'mobile' | 'views';
export type TaskMetaPlacement = 'title' | 'subline' | 'trailing';

export interface TaskRowInput {
  context: TaskRowContext;
  variant: TaskRowVariant;
  overdueStyle: OverdueStyle;
  todayIso?: string;
  allTags?: readonly TagEntity[];
  projects?: readonly Project[];
  areas?: readonly Area[];
  headings?: readonly HeadingEntity[];
  checklistItems?: readonly Pick<ChecklistItemEntity, 'completed'>[];
  reminder?: ReminderEntity;
  repeatTemplate?: RepeatTemplateEntity;
  isShared?: boolean;
  assigneeLabel?: string | null;
  completedByLabel?: string | null;
}

type MetaAction =
  | { kind: 'tag'; name: string }
  | { kind: 'project' | 'area'; id: string };

interface MetaItem {
  kind: 'start' | 'effort' | 'breadcrumb' | 'separator' | 'overdue-subline' | 'overdue-age'
    | 'overdue-date' | 'deadline' | 'reminder' | 'repeat' | 'tag' | 'stop-date' | 'assignee'
    | 'completed-by';
  label: string;
  key?: string;
  icon?: IconName;
  tooltip?: string;
  ariaLabel?: string;
  testId?: string;
  tone?: 'overdue' | 'today' | 'soon' | 'normal';
  inherited?: boolean;
  action?: MetaAction;
}

function visible(items: (MetaItem | null)[]): MetaItem[] {
  return items.filter((item): item is MetaItem => item !== null);
}

function deriveBreadcrumb(
  context: TaskRowContext,
  variant: TaskRowVariant,
  projects: readonly Project[],
  areas: readonly Area[],
  headings: readonly HeadingEntity[],
): MetaItem | null {
  if (!context.showProjectBadge) return null;
  const { task } = context;
  const projectId = variant === 'mobile' ? getTaskProjectId(task) : context.project?.id;
  const areaId = variant === 'mobile' ? getTaskAreaId(task) : context.area?.id;
  const label = variant === 'views'
    ? context.project?.title ?? context.area?.name
    : formatMoveBreadcrumb(task, projects, areas, headings);
  const action: MetaAction | undefined = projectId ? { kind: 'project', id: projectId }
    : areaId ? { kind: 'area', id: areaId } : undefined;
  if (label == null || (variant !== 'views' && !label)) return null;
  return {
    kind: 'breadcrumb',
    label,
    action,
    testId: variant === 'editor' ? `row-breadcrumb-${task.id}` : undefined,
  };
}

/** Resolve display policy without reading the preference store or touching row interactions. */
export function deriveTaskRowViewModel({
  context,
  variant,
  overdueStyle,
  todayIso = context.todayIso,
  allTags = [],
  projects = [],
  areas = [],
  headings = [],
  checklistItems = [],
  reminder,
  repeatTemplate,
  isShared,
  assigneeLabel,
  completedByLabel,
}: TaskRowInput) {
  const { task } = context;
  const { id, title, lifecycle } = task;
  const isEditor = variant === 'editor';
  const isMobile = variant === 'mobile';
  const isViews = variant === 'views';
  const isCompleted = lifecycle.status === 'completed';
  const isCanceled = lifecycle.status === 'canceled';
  const isClosed = isCompleted || isCanceled;
  const isTrashed = task.trashed_at !== null;
  const isOpen = isTaskOpen(task);
  const scheduledDate = getTaskScheduledDate(context.plan);
  const scheduledLabel = context.showStartPrefix && scheduledDate ? formatShortDate(scheduledDate) : null;
  const todayStar = Boolean(context.showTodayStar && context.isToday && !isMobile);
  const isLater = context.plan?.planning === 'someday'
    || Boolean(scheduledDate && todayIso && scheduledDate > todayIso);

  const overdueState = todayIso ? computeTaskOverdueState(task, context.plan, todayIso) : null;
  const carriedOver = overdueState?.carriedOver ?? null;
  // Older views callers can supply only an overdue flag. It never gives a start-date age.
  const isOverdue = overdueState?.isOverdue ?? (isOpen && context.isOverdue);
  const isDeadlineOverdue = overdueState?.isDeadlineOverdue ?? (isOverdue && Boolean(task.deadline));
  const overdueTone: 'deadline' | 'amber' | null = !isOpen || overdueStyle === 'subline' ? null
    : isDeadlineOverdue ? 'deadline'
      : overdueStyle === 'checkbox' && carriedOver ? 'amber' : null;
  const rowTestId = (name: string) => isMobile ? `mob-${name}`
    : `${isViews ? 'views-row' : 'row'}-${name}-${id}`;
  const age: MetaItem | null = carriedOver ? {
    kind: overdueStyle === 'subline' ? 'overdue-subline'
      : overdueStyle === 'section' ? 'overdue-date' : 'overdue-age',
    label: overdueStyle === 'subline' ? carriedOver.relativeAgeLabel
      : overdueStyle === 'section' ? carriedOver.dateLabel : carriedOver.compactAgeLabel,
    tooltip: `Scheduled for ${carriedOver.scheduledIso}`,
    ariaLabel: carriedOver.ariaLabel,
    testId: rowTestId(overdueStyle === 'subline' ? 'overdue-subline'
      : overdueStyle === 'section' ? 'overdue-date' : 'overdue-age'),
  } : null;
  const sublineAge = overdueStyle === 'subline' ? age : null;
  const breadcrumb = deriveBreadcrumb(context, variant, projects, areas, headings);
  const separator: MetaItem | null = breadcrumb && sublineAge ? { kind: 'separator', label: '·' } : null;

  const compactDeadline = !isViews && isOpen && todayIso
    ? computeDeadlineBadge(task.deadline, todayIso) : null;
  const deadline: MetaItem | null = task.deadline && (isViews || compactDeadline) ? {
    kind: 'deadline',
    icon: 'flag',
    label: compactDeadline?.label ?? task.deadline,
    tone: compactDeadline?.tone ?? (isDeadlineOverdue ? 'overdue' : 'normal'),
    tooltip: `Deadline: ${task.deadline}`,
    ariaLabel: compactDeadline && compactDeadline.label !== task.deadline
      ? `Deadline: ${compactDeadline.label} (${task.deadline})` : `Deadline: ${task.deadline}`,
    testId: isMobile ? 'mob-dl-flag' : rowTestId('deadline'),
  } : null;

  const effortLabel = task.effort_minutes
    ? isViews ? `${task.effort_minutes}m` : formatEffort(task.effort_minutes) : null;
  const effort: MetaItem | null = effortLabel ? {
    kind: 'effort',
    label: effortLabel,
    icon: isEditor ? undefined : 'clock',
    tooltip: 'Estimated effort',
    testId: isEditor ? `effort-chip-${id}` : isMobile ? 'mob-effort-chip' : rowTestId('effort'),
  } : null;
  const reminderChip: MetaItem | null = !isViews && reminder && reminder.state !== 'dismissed' ? {
    kind: 'reminder',
    label: reminder.time,
    icon: 'clock',
    tooltip: `Reminder ${reminder.time}`,
    ariaLabel: `Reminder ${reminder.time}`,
  } : null;
  const repeat = parseRepeatConfig(repeatTemplate);
  const repeatLabel = isViews ? 'Repeating occurrence' : isMobile ? 'Repeating' : 'Repeating task';
  const repeatChip: MetaItem | null = task.repeat_occurrence || (!isViews && repeat.cadence !== 'none' && !repeat.stopped) ? {
    kind: 'repeat',
    label: '',
    icon: 'repeat',
    tooltip: repeatLabel,
    ariaLabel: repeatLabel,
  } : null;

  function tagChip(tag: TagEntity, inherited: boolean): MetaItem {
    const name = isViews ? tag.name : cleanTagName(tag.name);
    return {
      kind: 'tag',
      key: `tag-${tag.id}`,
      action: { kind: 'tag', name },
      label: `#${name}`,
      inherited,
      tooltip: !isViews && inherited ? 'Inherited from parent list' : undefined,
      testId: isEditor ? `row-${inherited ? 'inherited-' : ''}tag-${name}` : undefined,
    };
  }
  const splitTags = isViews ? null : splitDirectAndInheritedTags(
    task,
    allTags.length > 0 ? allTags : context.tags,
    new Map(projects.map((project) => [project.id, project])),
    new Map(areas.map((area) => [area.id, area])),
  );
  const tags = splitTags
    ? [...splitTags.direct.map((tag) => tagChip(tag, false)), ...splitTags.inherited.map((tag) => tagChip(tag, true))]
    : context.tags.map((tag) => tagChip(tag, !task.tag_ids.includes(tag.id)));

  const stopDate = lifecycle.status === 'open' ? null : formatTimestampDate(lifecycle.at);
  const stop: MetaItem | null = !isMobile && context.showStopDate && stopDate ? {
    kind: 'stop-date',
    label: `${isCanceled ? 'Canceled' : 'Logged'} · ${formatShortDate(stopDate)}`,
  } : null;
  const completedBy: MetaItem | null = stop && isCompleted && completedByLabel ? {
    kind: 'completed-by', label: `· Completed by ${completedByLabel}`, testId: `row-completed-by-${id}`,
  } : null;
  const assignee: MetaItem | null = isShared && assigneeLabel ? {
    kind: 'assignee', label: assigneeLabel, tooltip: `Assigned to ${assigneeLabel}`, testId: `row-assignee-${id}`,
  } : null;
  const mobileStart: MetaItem | null = scheduledLabel && !carriedOver ? {
    kind: 'start', label: scheduledLabel, icon: 'calendar',
  } : null;

  const meta = {
    title: isEditor ? visible([reminderChip, repeatChip, effort, assignee, ...tags]) : [],
    subline: visible(isEditor ? [breadcrumb, separator, sublineAge, stop, completedBy]
      : isMobile ? [mobileStart, effort, breadcrumb, separator, sublineAge, reminderChip, repeatChip, ...tags]
        : [breadcrumb, separator, sublineAge, deadline, effort, repeatChip, ...tags, stop]),
    trailing: visible([overdueStyle !== 'subline' ? age : null, !isViews ? deadline : null]),
  } satisfies Record<TaskMetaPlacement, MetaItem[]>;

  const total = checklistItems.length;
  const done = checklistItems.filter((item) => item.completed).length;
  return {
    id,
    variant,
    title,
    isOpen,
    isCompleted,
    isCanceled,
    isClosed,
    isTrashed,
    isOverdue,
    isDeadlineOverdue,
    carriedOver,
    overdueStyle,
    scheduledDate,
    startPrefix: isMobile ? null : scheduledLabel,
    stopDate,
    todayStar,
    notes: task.notes.trim().length > 0 ? {
      ariaLabel: 'Has notes',
      testId: isMobile ? 'mob-notes-glyph' : `notes-glyph-${id}`,
    } : null,
    checklist: {
      total,
      done,
      ariaLabel: `Toggle checklist (${done} of ${total} done)`,
      testId: isMobile ? 'mob-checklist-peek-btn' : `${isViews ? 'checklist-badge' : 'inline-chk-btn'}-${id}`,
    },
    checkbox: {
      taskId: id,
      variant,
      checked: isCompleted,
      canceled: isCanceled,
      later: !isViews && !isClosed && isLater,
      overdueTone,
      disabled: !isViews && isTrashed,
      ariaLabel: isMobile ? `Toggle "${title}"`
        : isCompleted ? `Mark "${title}" incomplete` : `Complete "${title}"`,
      selectionLabel: `Select "${title}"`,
      selectionTestId: `mob-select-chk-${id}`,
    },
    meta,
    // Mobile has a metadata container whenever a start prefix is requested,
    // even if a carried-over cue in another region makes the prefix redundant.
    showSubline: meta.subline.length > 0 || (isMobile && Boolean(scheduledLabel)),
  };
}

export type TaskRowViewModel = ReturnType<typeof deriveTaskRowViewModel>;

/** Row-level keyboard handlers must not replace a button's native activation. */
export function stopRowActivation(event: KeyboardEvent): void {
  if (event.key === 'Enter' || event.key === ' ') event.stopPropagation();
}
