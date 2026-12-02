<script lang="ts">
  import { onDestroy, type Snippet } from 'svelte';
  import type {
    Area,
    PlanningBucket,
    Project,
    Task,
  } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import { overdueStyle } from '../../lib/ui/overdueStyle.svelte';
  import {
    DND_MIME_TYPE,
    finishTaskDrag,
    getActiveDragIds,
    isDragBlockedTarget,
    setActiveDragIds,
  } from '../dnd';
  import {
    formatEffort,
    formatShortDate,
    formatTimestampDate,
    getTaskScheduledDate,
    isTaskOpen,
    parseNaturalDateHint,
    type HeadingEntity,
    type RepeatTemplateEntity,
    type TagEntity,
    type TaskRowContext,
  } from '../views/model';
  import {
    cleanTagName,
    computeDeadlineBadge,
    computeTaskOverdueState,
    formatMoveBreadcrumb,
    parseRepeatConfig,
    splitDirectAndInheritedTags,
    type ChecklistItemEntity,
    type ReminderEntity,
  } from './model';

  export interface ChecklistPeekSlotProps {
    task: Task;
    items: readonly ChecklistItemEntity[];
    open: boolean;
    toggle: () => void;
  }

  interface Props {
    context: TaskRowContext;
    todayIso: string;
    allTags?: readonly TagEntity[];
    projects?: readonly Project[];
    areas?: readonly Area[];
    headings?: readonly HeadingEntity[];
    checklistItems?: readonly ChecklistItemEntity[];
    reminder?: ReminderEntity;
    repeatTemplate?: RepeatTemplateEntity;
    isSelected?: boolean;
    /** On mobile touch viewports, a second tap on an already-selected row expands the editor. */
    expandOnSelectedClick?: boolean;
    onSelect?: (taskId: string, source?: 'click' | 'focus') => void;
    onExpand?: (taskId: string) => void;
    onToggleComplete?: (taskId: string) => void;
    onMoveToEvening?: (taskId: string) => void | Promise<void>;
    onMoveToDaytime?: (taskId: string) => void | Promise<void>;
    onScheduleInboxTask?: (
      taskId: string,
      planning: PlanningBucket,
      evening: boolean,
      label?: string,
    ) => void | Promise<void>;
    onRestoreTask?: (taskId: string) => void | Promise<void>;
    onSelectTag?: (tagName: string) => void;
    onOpenProject?: (projectId: string) => void;
    onOpenArea?: (areaId: string) => void;
    onNavigateRow?: (direction: 'up' | 'down', taskId: string) => void;
    onQuickFind?: () => void;
    onDragTaskStart?: (taskId: string, event: DragEvent) => void;
    /** Optional sharing state: assignee pill shown ONLY when isShared is true */
    isShared?: boolean;
    readOnly?: boolean;
    assigneeLabel?: string | null;
    completedByLabel?: string | null;
    /** M1-7 extension point for InlineChecklistPeek underneath the row */
    checklistPeek?: Snippet<[ChecklistPeekSlotProps]>;
  }

  let {
    context,
    todayIso,
    allTags = [],
    projects = [],
    areas = [],
    headings = [],
    checklistItems = [],
    reminder,
    repeatTemplate,
    isSelected = false,
    expandOnSelectedClick = false,
    onSelect,
    onExpand,
    onToggleComplete,
    onMoveToEvening,
    onMoveToDaytime,
    onScheduleInboxTask,
    onRestoreTask,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    onNavigateRow,
    onQuickFind,
    onDragTaskStart,
    isShared = false,
    readOnly = false,
    assigneeLabel = null,
    completedByLabel = null,
    checklistPeek,
  }: Props = $props();

  let checklistPeekOpen = $state(false);
  let inboxDateEditing = $state(false);
  let inboxNlInput = $state('');
  let pointerDownSeen = false;
  let wasSelectedOnPointerDown = false;
  let dragOriginBlocked = false;
  let isDragSource = false;
  let rowEl: HTMLLIElement | null = null;
  let windowDragGuardAttached = false;

  function detachWindowDragGuard(): void {
    if (!windowDragGuardAttached || typeof window === 'undefined') return;
    windowDragGuardAttached = false;
    window.removeEventListener('pointerup', restoreDragOriginGuard, true);
    window.removeEventListener('pointercancel', restoreDragOriginGuard, true);
    window.removeEventListener('mouseup', restoreDragOriginGuard, true);
    window.removeEventListener('blur', restoreDragOriginGuard);
  }

  function restoreDragOriginGuard(): void {
    dragOriginBlocked = false;
    if (rowEl) {
      rowEl.draggable = !isTrashed && !readOnly;
    }
    detachWindowDragGuard();
  }

  function attachWindowDragGuard(): void {
    if (windowDragGuardAttached || typeof window === 'undefined') return;
    windowDragGuardAttached = true;
    window.addEventListener('pointerup', restoreDragOriginGuard, true);
    window.addEventListener('pointercancel', restoreDragOriginGuard, true);
    window.addEventListener('mouseup', restoreDragOriginGuard, true);
    window.addEventListener('blur', restoreDragOriginGuard);
  }

  onDestroy(() => {
    detachWindowDragGuard();
    if (isDragSource && getActiveDragIds().includes(task.id)) {
      finishTaskDrag();
    }
  });

  const task = $derived(context.task);
  const isCompleted = $derived(task.lifecycle.status === 'completed');
  const isCanceled = $derived(task.lifecycle.status === 'canceled');
  const isClosed = $derived(isCompleted || isCanceled);
  const isTrashed = $derived(task.trashed_at !== null);
  const scheduledDate = $derived(getTaskScheduledDate(context.plan));
  const isLater = $derived(
    context.plan?.planning === 'someday' || (scheduledDate !== null && scheduledDate > todayIso),
  );

  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));

  const splitTags = $derived.by(() => {
    const sourceTags = allTags.length > 0 ? allTags : context.tags;
    return splitDirectAndInheritedTags(task, sourceTags, projectById, areaById);
  });

  const breadcrumb = $derived(
    context.showProjectBadge ? formatMoveBreadcrumb(task, projects, areas, headings) : null,
  );

  const isOpenTask = $derived(isTaskOpen(task));
  const overdueState = $derived(computeTaskOverdueState(task, context.plan, todayIso));
  const carriedOverBadge = $derived(overdueState.carriedOver);
  const isDeadlineOverdue = $derived(overdueState.isDeadlineOverdue);
  const activeOverdueStyle = $derived(overdueStyle.style);
  const showCheckboxAge = $derived(
    activeOverdueStyle === 'checkbox' && Boolean(carriedOverBadge),
  );
  const showSublineOverdue = $derived(
    activeOverdueStyle === 'subline' && Boolean(carriedOverBadge),
  );
  const showSectionDate = $derived(
    activeOverdueStyle === 'section' && Boolean(carriedOverBadge),
  );
  const checkboxOverdueTone = $derived<'deadline' | 'amber' | null>(
    !isOpenTask
      ? null
      : isDeadlineOverdue &&
          (activeOverdueStyle === 'checkbox' || activeOverdueStyle === 'section')
        ? 'deadline'
        : activeOverdueStyle === 'checkbox' && carriedOverBadge
          ? 'amber'
          : null,
  );

  const deadlineBadge = $derived(
    isOpenTask ? computeDeadlineBadge(task.deadline, todayIso) : null,
  );

  const checklistTotal = $derived(checklistItems.length);
  const checklistDone = $derived(checklistItems.filter((item) => item.completed).length);

  const activeReminder = $derived(
    reminder && reminder.state !== 'dismissed' ? reminder : undefined,
  );
  const repeatSummary = $derived(parseRepeatConfig(repeatTemplate));
  const hasRepeat = $derived(
    Boolean(task.repeat_occurrence) || (repeatSummary.cadence !== 'none' && !repeatSummary.stopped),
  );

  const stopDate = $derived.by(() => {
    if (task.lifecycle.status === 'completed' || task.lifecycle.status === 'canceled') {
      return formatTimestampDate(task.lifecycle.at);
    }
    return null;
  });

  const parsedInboxHint = $derived(parseNaturalDateHint(inboxNlInput, todayIso));

  function toggleChecklistPeek(event?: MouseEvent): void {
    event?.stopPropagation();
    checklistPeekOpen = !checklistPeekOpen;
  }

  function isRowInteractiveTarget(target: HTMLElement | null): boolean {
    return Boolean(target?.closest('button, input, a, form, .te-drag-grip'));
  }

  function handleRowPointerDown(event: PointerEvent): void {
    const target = event.target as HTMLElement | null;
    if (isRowInteractiveTarget(target)) {
      pointerDownSeen = false;
      wasSelectedOnPointerDown = false;
      return;
    }
    pointerDownSeen = true;
    wasSelectedOnPointerDown = isSelected;
  }

  function handleRowClick(event: MouseEvent): void {
    const target = event.target as HTMLElement | null;
    if (isRowInteractiveTarget(target)) {
      return;
    }
    const wasSelectedBeforeClick = pointerDownSeen ? wasSelectedOnPointerDown : isSelected;
    pointerDownSeen = false;
    wasSelectedOnPointerDown = false;
    const shouldExpand = expandOnSelectedClick && wasSelectedBeforeClick;
    onSelect?.(task.id, 'click');
    if (shouldExpand && !isTrashed) {
      onExpand?.(task.id);
    }
  }

  function handleRowDblClick(event: MouseEvent): void {
    const target = event.target as HTMLElement | null;
    if (isRowInteractiveTarget(target)) {
      return;
    }
    pointerDownSeen = false;
    wasSelectedOnPointerDown = false;
    onSelect?.(task.id, 'click');
    if (!isTrashed) {
      onExpand?.(task.id);
    }
  }

  function handleRowKeydown(event: KeyboardEvent): void {
    const target = event.target as HTMLElement | null;
    if (target?.closest('input, textarea, select')) return;

    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
      event.preventDefault();
      onQuickFind?.();
      return;
    }

    if (event.key === 'ArrowDown') {
      event.preventDefault();
      onNavigateRow?.('down', task.id);
      return;
    }
    if (event.key === 'ArrowUp') {
      event.preventDefault();
      onNavigateRow?.('up', task.id);
      return;
    }
    if (event.key === 'Enter' && !isTrashed) {
      event.preventDefault();
      onExpand?.(task.id);
      return;
    }
  }

  function handlePointerOriginDown(event: PointerEvent | MouseEvent): void {
    const blocked = isDragBlockedTarget(event.target);
    dragOriginBlocked = blocked;
    const el = rowEl ?? (event.currentTarget instanceof HTMLElement ? event.currentTarget : null);
    if (el) {
      el.draggable = !isTrashed && !readOnly && !blocked;
    }
    if (blocked) {
      attachWindowDragGuard();
    } else {
      detachWindowDragGuard();
    }
  }

  function clearDragOriginGuard(): void {
    restoreDragOriginGuard();
  }

  function handleDragEnd(): void {
    isDragSource = false;
    restoreDragOriginGuard();
  }

  function handleDragStart(event: DragEvent): void {
    if (isTrashed || readOnly || dragOriginBlocked || isDragBlockedTarget(event.target)) {
      dragOriginBlocked = false;
      event.preventDefault();
      return;
    }
    isDragSource = true;
    setActiveDragIds([task.id]);
    event.dataTransfer?.setData(DND_MIME_TYPE, task.id);
    event.dataTransfer?.setData('text/plain', task.id);
    if (event.dataTransfer) {
      event.dataTransfer.effectAllowed = 'move';
    }
    onDragTaskStart?.(task.id, event);
  }

  async function handleInboxSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const parsed = parseNaturalDateHint(inboxNlInput, todayIso);
    if (!parsed || !onScheduleInboxTask) return;
    await onScheduleInboxTask(task.id, parsed.planning, parsed.evening, parsed.label);
    inboxDateEditing = false;
    inboxNlInput = '';
  }

  async function handleQuickInboxSchedule(expr: string): Promise<void> {
    const parsed = parseNaturalDateHint(expr, todayIso);
    if (!parsed || !onScheduleInboxTask) return;
    await onScheduleInboxTask(task.id, parsed.planning, parsed.evening, parsed.label);
    inboxDateEditing = false;
    inboxNlInput = '';
  }

  function handleBreadcrumbClick(event: MouseEvent): void {
    event.stopPropagation();
    if (context.project) {
      onOpenProject?.(context.project.id);
    } else if (context.area) {
      onOpenArea?.(context.area.id);
    }
  }

  const INLINE_SPACE = ' ';
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<li
  bind:this={rowEl}
  class="te-row-item"
  class:completed={isCompleted}
  class:canceled={isCanceled}
  class:is-carried-over={Boolean(carriedOverBadge)}
  class:selected={isSelected}
  data-testid="engine-task-row"
  data-task-id={task.id}
  data-selected={isSelected ? 'true' : 'false'}
  data-readonly={readOnly ? 'true' : undefined}
  data-trashed={isTrashed ? 'true' : undefined}
  data-overdue={overdueState.isOverdue ? 'true' : undefined}
  data-carried-over={carriedOverBadge ? 'true' : undefined}
  data-overdue-style={activeOverdueStyle}
  draggable={!isTrashed && !readOnly}
  tabindex="0"
  onpointerdowncapture={handlePointerOriginDown}
  onmousedowncapture={handlePointerOriginDown}
  onpointerdown={handleRowPointerDown}
  onpointerup={clearDragOriginGuard}
  onmouseup={clearDragOriginGuard}
  onpointercancel={clearDragOriginGuard}
  onclick={handleRowClick}
  ondblclick={handleRowDblClick}
  onfocus={() => onSelect?.(task.id, 'focus')}
  onkeydown={handleRowKeydown}
  ondragstart={handleDragStart}
  ondragend={handleDragEnd}
>
  <div class="spine-row te-spine-row">
    {#if !isTrashed && !readOnly}
      <span
        class="te-drag-grip"
        data-testid={`drag-grip-${task.id}`}
        aria-hidden="true"
        title="Drag to reorder or drop onto a list"
      >
        ⋮⋮
      </span>
    {/if}

    <div class="task-title-check">
      <button
        type="button"
        class="chk te-chk"
        class:checked={isCompleted}
        class:is-canceled={isCanceled}
        class:is-later={isLater && !isClosed}
        class:is-overdue-amber={checkboxOverdueTone === 'amber'}
        class:is-overdue-deadline={checkboxOverdueTone === 'deadline'}
        data-overdue-tone={checkboxOverdueTone ?? undefined}
        disabled={isTrashed || readOnly}
        aria-pressed={isCompleted}
        aria-label={isCompleted ? `Mark "${task.title}" incomplete` : `Complete "${task.title}"`}
        title={readOnly ? 'Read-only (Viewer)' : undefined}
        onclick={(e) => {
          e.stopPropagation();
          if (readOnly) return;
          onToggleComplete?.(task.id);
        }}
      >
        <span class="chk-box" aria-hidden="true">
          {#if isCompleted}
            <svg
              width="12"
              height="12"
              viewBox="0 0 12 12"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <path d="m2.5 6.2 2.3 2.3 4.7-5" />
            </svg>
          {:else if isCanceled}
            <svg
              width="10"
              height="10"
              viewBox="0 0 10 10"
              fill="none"
              stroke="currentColor"
              stroke-width="1.8"
              stroke-linecap="round"
              aria-hidden="true"
            >
              <path d="m2.5 2.5 5 5m0-5-5 5" />
            </svg>
          {/if}
        </span>
      </button>
    </div>

    <div class="spine-content">
      <div class="spine-title-line">
        {#if context.showStartPrefix && scheduledDate}
          <span class="spine-title-chip te-start-prefix" data-no-drag="true">{formatShortDate(scheduledDate)}</span>
        {/if}

        {#if context.showTodayStar && context.isToday}
          <span
            class="spine-title-chip te-today-star"
            data-testid="today-star-marker"
            data-no-drag="true"
            title="Planned for Today"
          >
            <Icon name="star" size={13} />
          </span>
        {/if}

        <div class="spine-title-flow te-title-line">
          <span class="spine-title">{task.title}</span>

          {#if task.notes.trim().length > 0}
            {INLINE_SPACE}<span
              class="spine-title-chip te-notes-glyph"
              data-testid={`notes-glyph-${task.id}`}
              data-no-drag="true"
              title="Has notes"
            >
              <Icon name="notes" size={12.5} />
            </span>
          {/if}

          {#if checklistTotal > 0}
            {INLINE_SPACE}<button
              type="button"
              class="spine-title-chip te-chk-badge"
              class:is-open={checklistPeekOpen}
              data-testid={`inline-chk-btn-${task.id}`}
              aria-expanded={checklistPeekOpen}
              title="Toggle inline checklist"
              onclick={toggleChecklistPeek}
            >
              ☑ {checklistDone}/{checklistTotal}
            </button>
          {/if}

          {#if activeReminder}
            {INLINE_SPACE}<span class="spine-title-chip te-quiet-chip" data-no-drag="true" title={`Reminder ${activeReminder.time}`}>
              <Icon name="clock" size={11.5} />
              <span>{activeReminder.time}</span>
            </span>
          {/if}

          {#if hasRepeat}
            {INLINE_SPACE}<span class="spine-title-chip te-repeat-chip" data-no-drag="true" title="Repeating task">
              <Icon name="repeat" size={11.5} />
            </span>
          {/if}

          {#if task.effort_minutes}
            {INLINE_SPACE}<span
              class="spine-title-chip te-effort-chip"
              data-testid={`effort-chip-${task.id}`}
              data-no-drag="true"
              title="Estimated effort"
            >
              {formatEffort(task.effort_minutes)}
            </span>
          {/if}

          {#if isShared && assigneeLabel}
            {INLINE_SPACE}<span
              class="spine-title-chip te-assignee-pill"
              data-testid={`row-assignee-${task.id}`}
              data-no-drag="true"
              title={`Assigned to ${assigneeLabel}`}
            >
              <span>{assigneeLabel}</span>
            </span>
          {/if}

          {#each splitTags.direct as tag (tag.id)}
            {INLINE_SPACE}<button
              type="button"
              class="spine-title-chip te-tag"
              data-testid={`row-tag-${cleanTagName(tag.name)}`}
              onclick={(e) => {
                e.stopPropagation();
                onSelectTag?.(cleanTagName(tag.name));
              }}
            >
              <span class="te-hash">#</span><span>{cleanTagName(tag.name)}</span>
            </button>
          {/each}

          {#each splitTags.inherited as tag (tag.id)}
            {INLINE_SPACE}<button
              type="button"
              class="spine-title-chip te-tag inherited"
              data-testid={`row-inherited-tag-${cleanTagName(tag.name)}`}
              title="Inherited from parent list"
              onclick={(e) => {
                e.stopPropagation();
                onSelectTag?.(cleanTagName(tag.name));
              }}
            >
              <span class="te-hash">#</span><span>{cleanTagName(tag.name)}</span>
            </button>
          {/each}
        </div>
      </div>

      {#if breadcrumb || showSublineOverdue || (context.showStopDate && stopDate)}
        <div class="te-sub-line">
          {#if breadcrumb}
            <button
              type="button"
              class="te-breadcrumb"
              data-testid={`row-breadcrumb-${task.id}`}
              onclick={handleBreadcrumbClick}
            >
              {breadcrumb}
            </button>
          {/if}
          {#if showSublineOverdue && carriedOverBadge}
            {#if breadcrumb}
              <span class="te-sub-sep" aria-hidden="true">·</span>
            {/if}
            <span
              class="te-overdue-subline"
              data-testid={`row-overdue-subline-${task.id}`}
              data-no-drag="true"
              title={`Scheduled for ${carriedOverBadge.scheduledIso}`}
              aria-label={carriedOverBadge.ariaLabel}
            >
              <span class="te-overdue-dot" aria-hidden="true"></span>
              <span>{carriedOverBadge.relativeAgeLabel}</span>
            </span>
          {/if}
          {#if context.showStopDate && stopDate}
            <span class="te-stop-date" data-no-drag="true">
              {isCanceled ? 'Canceled' : 'Logged'} · {formatShortDate(stopDate)}
            </span>
          {/if}
          {#if context.showStopDate && isCompleted && completedByLabel}
            <span
              class="te-completed-by"
              data-testid={`row-completed-by-${task.id}`}
              data-no-drag="true"
            >
              · Completed by {completedByLabel}
            </span>
          {/if}
        </div>
      {/if}
    </div>

    <div class="spine-trailing te-trailing">
      {#if isTrashed && onRestoreTask}
        <button
          type="button"
          class="te-restore-btn"
          data-testid={`restore-task-${task.id}`}
          onclick={(e) => {
            e.stopPropagation();
            void onRestoreTask?.(task.id);
          }}
        >
          <Icon name="undo" size={13} />
          <span>Restore</span>
        </button>
      {:else}
        {#if context.isInbox && onScheduleInboxTask && !isClosed}
          {#if inboxDateEditing}
            <form
              class="te-inbox-editor"
              data-testid={`inbox-date-editor-${task.id}`}
              onsubmit={(e) => void handleInboxSubmit(e)}
            >
              <input
                type="text"
                class="te-inbox-input"
                data-testid={`inbox-date-input-${task.id}`}
                placeholder="today, tonight, fri, someday…"
                bind:value={inboxNlInput}
                aria-label={`Schedule "${task.title}"`}
                onkeydown={(e) => {
                  if (e.key === 'Escape') {
                    e.stopPropagation();
                    inboxDateEditing = false;
                    inboxNlInput = '';
                  }
                }}
              />
              {#if parsedInboxHint}
                <button
                  type="submit"
                  class="te-inbox-apply"
                  data-testid={`inbox-date-apply-${task.id}`}
                >
                  {parsedInboxHint.label}
                </button>
              {:else}
                <button
                  type="button"
                  class="te-inbox-chip"
                  onclick={() => void handleQuickInboxSchedule('today')}
                >
                  Today
                </button>
              {/if}
              <button
                type="button"
                class="te-inbox-close"
                aria-label="Cancel scheduling"
                onclick={() => {
                  inboxDateEditing = false;
                  inboxNlInput = '';
                }}
              >
                ×
              </button>
            </form>
          {:else}
            <button
              type="button"
              class="te-inbox-pill"
              data-testid={`inbox-date-pill-${task.id}`}
              onclick={(e) => {
                e.stopPropagation();
                inboxDateEditing = true;
                inboxNlInput = '';
              }}
            >
              <Icon name="calendar" size={12.5} />
              <span>When</span>
            </button>
          {/if}
        {/if}

        <div class="te-hover-actions">
          {#if !isClosed && !context.isInbox}
            {#if context.isEvening && onMoveToDaytime}
              <button
                type="button"
                class="te-qa-btn"
                data-testid={`row-daytime-btn-${task.id}`}
                title="Move to Daytime"
                aria-label={`Move "${task.title}" to Daytime`}
                onclick={(e) => {
                  e.stopPropagation();
                  void onMoveToDaytime?.(task.id);
                }}
              >
                <Icon name="sun" size={13} />
                <span>Daytime</span>
              </button>
            {:else if onMoveToEvening}
              <button
                type="button"
                class="te-qa-btn"
                data-testid={`row-evening-btn-${task.id}`}
                title="Move to This Evening"
                aria-label={`Move "${task.title}" to This Evening`}
                onclick={(e) => {
                  e.stopPropagation();
                  void onMoveToEvening?.(task.id);
                }}
              >
                <Icon name="moon" size={13} />
                <span>Evening</span>
              </button>
            {/if}
          {/if}

          <button
            type="button"
            class="te-qa-btn te-more-btn"
            data-testid={`row-more-btn-${task.id}`}
            title="Edit task"
            aria-label={`Edit "${task.title}"`}
            onclick={(e) => {
              e.stopPropagation();
              onExpand?.(task.id);
            }}
          >
            <Icon name="more-dots" size={14} />
          </button>
        </div>

        {#if showCheckboxAge && carriedOverBadge}
          <span
            class="te-overdue-age"
            data-testid={`row-overdue-age-${task.id}`}
            data-no-drag="true"
            title={`Scheduled for ${carriedOverBadge.scheduledIso}`}
            aria-label={carriedOverBadge.ariaLabel}
          >
            {carriedOverBadge.compactAgeLabel}
          </span>
        {/if}

        {#if showSectionDate && carriedOverBadge}
          <span
            class="te-overdue-date"
            data-testid={`row-overdue-date-${task.id}`}
            data-no-drag="true"
            title={`Scheduled for ${carriedOverBadge.scheduledIso}`}
            aria-label={carriedOverBadge.ariaLabel}
          >
            {carriedOverBadge.dateLabel}
          </span>
        {/if}

        {#if deadlineBadge}
          <span
            class="te-dl-flag"
            class:is-overdue={deadlineBadge.tone === 'overdue'}
            class:is-today={deadlineBadge.tone === 'today'}
            data-testid={`row-deadline-${task.id}`}
            data-no-drag="true"
            title={`Deadline: ${deadlineBadge.iso}`}
          >
            <Icon name="flag" size={11.5} />
            <span>{deadlineBadge.label}</span>
            {#if deadlineBadge.label !== deadlineBadge.iso}
              <span class="sr-only">{deadlineBadge.iso}</span>
            {/if}
          </span>
        {/if}
      {/if}
    </div>
  </div>

  {#if checklistPeek && checklistPeekOpen}
    <div class="te-checklist-peek-slot" data-testid={`checklist-peek-slot-${task.id}`}>
      {@render checklistPeek({
        task,
        items: checklistItems,
        open: checklistPeekOpen,
        toggle: () => toggleChecklistPeek(),
      })}
    </div>
  {/if}
</li>

<style>
  .te-assignee-pill {
    padding: 0 6px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 540;
    color: var(--muted);
    background: var(--input);
    border: 1px solid var(--line);
  }

  .te-completed-by {
    font-size: 11.5px;
    color: var(--muted);
  }
  .te-row-item {
    list-style: none;
    position: relative;
    border-radius: 8px;
    transition: background 0.12s;
  }

  .te-row-item:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }

  .te-row-item.selected > .te-spine-row {
    background: var(--select);
    box-shadow: inset 0 0 0 1px var(--select-border);
  }

  .te-spine-row {
    position: relative;
    padding: 7px 10px;
    margin: 0 -10px;
    user-select: none;
  }

  .te-spine-row :global(input),
  .te-spine-row :global(textarea) {
    user-select: text;
  }

  /* Outer-rail drag grip placed LEFT outside the content spine (v54) */
  .te-drag-grip {
    position: absolute;
    left: -15px;
    top: 9px;
    width: 14px;
    text-align: center;
    font-size: 11px;
    line-height: 1;
    color: var(--muted-faint);
    opacity: 0;
    cursor: grab;
    user-select: none;
    transition: opacity 0.12s;
  }

  .te-row-item:hover .te-drag-grip,
  .te-row-item.selected .te-drag-grip,
  .te-row-item:focus-within .te-drag-grip {
    opacity: 0.72;
  }

  @media (max-width: 780px) {
    .te-spine-row {
      padding: 10px 6px;
      margin: 0 -6px;
    }

    .te-drag-grip {
      display: none;
    }
  }

  .te-row-item.completed .spine-title {
    color: var(--muted);
    text-decoration: line-through;
  }

  .te-row-item.canceled .spine-title {
    color: var(--muted);
    text-decoration: line-through;
    opacity: 0.78;
  }

  .te-title-line {
    display: block;
    flex: 1 1 auto;
    min-width: 0;
    word-spacing: 2px;
  }

  .te-start-prefix {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
    background: var(--line-soft);
    border-radius: 5px;
    padding: 0 6px;
    font-variant-numeric: tabular-nums;
  }

  .te-today-star {
    color: var(--sun);
  }

  .te-notes-glyph {
    color: var(--muted-faint);
  }

  .te-chk-badge {
    font-size: 11px;
    font-weight: 560;
    color: var(--muted);
    background: var(--line-soft);
    border: 1px solid transparent;
    border-radius: 999px;
    padding: 0 7px;
    font-variant-numeric: tabular-nums;
  }

  .te-chk-badge:hover,
  .te-chk-badge.is-open {
    color: var(--accent);
    border-color: var(--select-border);
    background: var(--accent-soft);
  }

  .te-effort-chip,
  .te-quiet-chip {
    gap: 3px;
    font-size: 11px;
    font-weight: 550;
    color: var(--muted);
    background: var(--line-soft);
    border-radius: 999px;
    padding: 0 6.5px;
    font-variant-numeric: tabular-nums;
  }

  .te-repeat-chip {
    color: var(--teal);
    background: var(--mint-soft);
    border-radius: 999px;
    padding: 2px 5px;
  }

  .te-tag {
    gap: 1px;
    font-size: 11px;
    font-weight: 500;
    color: var(--muted);
    border: 1px solid var(--line);
    background: var(--paper);
    padding: 0 7px;
    border-radius: 999px;
  }

  .te-tag:hover {
    color: var(--ink);
    border-color: var(--card-border);
    background: var(--line-soft);
  }

  .te-tag.inherited {
    border-style: dashed;
    border-color: var(--card-border);
    background: transparent;
    color: var(--muted);
    opacity: 0.85;
  }

  .te-hash {
    opacity: 0.5;
  }

  .te-assignee-pill,
  .te-tag {
    max-width: 100%;
  }

  .te-assignee-pill > span,
  .te-tag > span:last-child {
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .te-sub-line {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 12px;
    color: var(--muted);
  }

  .te-breadcrumb {
    padding: 0;
    font-size: 12px;
    font-weight: 500;
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 340px;
  }

  .te-breadcrumb:hover {
    color: var(--accent);
    background: transparent;
  }

  .te-stop-date {
    color: var(--muted-faint);
    font-size: 11.5px;
  }

  .te-trailing {
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
  }

  .te-hover-actions {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    opacity: 0;
    transition: opacity 0.12s;
  }

  .te-row-item:hover .te-hover-actions,
  .te-row-item.selected .te-hover-actions,
  .te-row-item:focus-within .te-hover-actions {
    opacity: 1;
  }

  .te-qa-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 4px;
    padding: 0 7px;
    height: 24px;
    border-radius: 6px;
    font-size: 11.5px;
    font-weight: 520;
    color: var(--muted);
  }

  .te-more-btn {
    width: 24px;
    padding: 0;
  }

  .te-qa-btn:hover {
    color: var(--ink);
    background: var(--rail-hover);
  }

  .te-row-item.selected .te-qa-btn:hover {
    color: var(--ink);
    background: color-mix(in srgb, var(--ink) 12%, transparent);
  }

  .te-sub-sep {
    color: var(--muted-faint);
    font-size: 11.5px;
    line-height: 1;
    user-select: none;
  }

  .te-overdue-subline {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 11.5px;
    font-weight: 540;
    line-height: 1.25;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
    color: var(--overdue-amber-muted);
  }

  .te-overdue-dot {
    width: 5.5px;
    height: 5.5px;
    border-radius: 999px;
    background: var(--overdue-amber);
    flex: none;
  }

  .te-overdue-age {
    font-size: 11.5px;
    font-weight: 580;
    line-height: 1.2;
    white-space: nowrap;
    flex: none;
    font-variant-numeric: tabular-nums;
    color: var(--overdue-amber-muted);
  }

  .te-overdue-date {
    font-size: 11.5px;
    font-weight: 500;
    line-height: 1.2;
    white-space: nowrap;
    flex: none;
    font-variant-numeric: tabular-nums;
    color: var(--muted);
  }

  .te-dl-flag {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 11.5px;
    font-weight: 580;
    color: var(--muted);
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }

  .te-dl-flag.is-today {
    color: var(--accent);
  }

  .te-dl-flag.is-overdue {
    color: var(--danger);
    font-weight: 650;
  }

  .te-restore-btn {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 4px 10px;
    border-radius: 7px;
    font-size: 12px;
    font-weight: 600;
    color: var(--accent);
    background: var(--accent-soft);
  }

  .te-inbox-pill {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 3px 9px;
    border-radius: 999px;
    border: 1px solid var(--line);
    background: var(--card);
    color: var(--muted);
    font-size: 12px;
    font-weight: 520;
  }

  .te-inbox-pill:hover {
    color: var(--accent);
    border-color: var(--select-border);
    background: var(--accent-soft);
  }

  .te-inbox-editor {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }

  .te-inbox-input {
    width: 156px;
    padding: 3px 8px;
    font-size: 12px;
    border-radius: 7px;
  }

  .te-inbox-apply,
  .te-inbox-chip {
    padding: 3px 8px;
    border-radius: 7px;
    font-size: 11.5px;
    font-weight: 600;
    background: var(--accent-soft);
    color: var(--accent);
  }

  .te-inbox-close {
    padding: 2px 6px;
    font-size: 13px;
    color: var(--muted);
  }

  .te-checklist-peek-slot {
    padding-left: var(--spine-col);
    padding-bottom: 6px;
  }

  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    padding: 0;
    margin: -1px;
    overflow: hidden;
    clip: rect(0, 0, 0, 0);
    white-space: nowrap;
    border: 0;
  }
</style>
