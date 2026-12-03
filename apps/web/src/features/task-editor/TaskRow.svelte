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
  import { deriveTaskRowViewModel, TaskCheckbox, TaskMetaLine, TaskTitleInline } from '../task-row';
  import {
    parseNaturalDateHint,
    type HeadingEntity,
    type RepeatTemplateEntity,
    type TagEntity,
    type TaskRowContext,
  } from '../views/model';
  import type { ChecklistItemEntity, ReminderEntity } from './model';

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
  const row = $derived(deriveTaskRowViewModel({
    variant: 'editor', context, todayIso, overdueStyle: overdueStyle.style,
    allTags, projects, areas, headings, checklistItems, reminder, repeatTemplate,
    isShared, assigneeLabel, completedByLabel,
  }));
  const isTrashed = $derived(row.isTrashed);
  const parsedInboxHint = $derived(parseNaturalDateHint(inboxNlInput, todayIso));

  function toggleChecklistPeek(): void {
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
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<li
  bind:this={rowEl}
  class="te-row-item"
  class:completed={row.isCompleted}
  class:canceled={row.isCanceled}
  class:is-carried-over={Boolean(row.carriedOver)}
  class:selected={isSelected}
  data-testid="engine-task-row"
  data-task-id={task.id}
  data-selected={isSelected ? 'true' : 'false'}
  data-readonly={readOnly ? 'true' : undefined}
  data-trashed={isTrashed ? 'true' : undefined}
  data-overdue={row.isOverdue ? 'true' : undefined}
  data-carried-over={row.carriedOver ? 'true' : undefined}
  data-overdue-style={row.overdueStyle}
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
      <TaskCheckbox model={row.checkbox} {readOnly} onToggle={onToggleComplete} />
    </div>

    <div class="spine-content">
      <TaskTitleInline
        model={row}
        checklistOpen={checklistPeekOpen}
        onToggleChecklist={toggleChecklistPeek}
        onSelectTag={(name) => onSelectTag?.(name)}
      />
      <TaskMetaLine
        model={row}
        onOpenProject={(id) => onOpenProject?.(id)}
        onOpenArea={(id) => onOpenArea?.(id)}
      />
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
        {#if context.isInbox && onScheduleInboxTask && !row.isClosed}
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
          {#if !row.isClosed && !context.isInbox}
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
        <TaskMetaLine model={row} placement="trailing" />
      {/if}
    </div>
  </div>

  {#if checklistPeek && checklistPeekOpen}
    <div class="te-checklist-peek-slot" data-testid={`checklist-peek-slot-${task.id}`}>
      {@render checklistPeek({
        task,
        items: checklistItems,
        open: checklistPeekOpen,
        toggle: toggleChecklistPeek,
      })}
    </div>
  {/if}
</li>

<style>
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
</style>
