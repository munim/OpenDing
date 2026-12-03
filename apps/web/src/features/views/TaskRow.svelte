<script lang="ts">
  import { onDestroy, type Snippet } from 'svelte';
  import { overdueStyle } from '../../lib/ui/overdueStyle.svelte';
  import {
    DND_MIME_TYPE,
    finishTaskDrag,
    getActiveDragIds,
    isDragBlockedTarget,
    setActiveDragIds,
  } from '../dnd';
  import { deriveTaskRowViewModel, TaskCheckbox, TaskMetaLine, TaskTitleInline } from '../task-row';
  import type { TaskRowContext } from './model';

  interface Props {
    context: TaskRowContext;
    todayIso?: string;
    onToggleComplete?: (taskId: string) => void;
    onSelectTag?: (tagName: string) => void;
    onOpenProject?: (projectId: string) => void;
    onOpenArea?: (areaId: string) => void;
    onDragTaskStart?: (taskId: string, event: DragEvent) => void;
    titleInline?: Snippet<[TaskRowContext]>;
    trailing?: Snippet<[TaskRowContext]>;
  }

  let {
    context,
    todayIso,
    onToggleComplete,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    onDragTaskStart,
    titleInline,
    trailing,
  }: Props = $props();

  const task = $derived(context.task);
  const row = $derived(deriveTaskRowViewModel({
    variant: 'views', context, todayIso, overdueStyle: overdueStyle.style,
  }));
  const isTrashed = $derived(row.isTrashed);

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
      rowEl.draggable = !isTrashed;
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

  function handlePointerOriginDown(event: PointerEvent | MouseEvent): void {
    const blocked = isDragBlockedTarget(event.target);
    dragOriginBlocked = blocked;
    const el = rowEl ?? (event.currentTarget instanceof HTMLElement ? event.currentTarget : null);
    if (el) {
      el.draggable = !isTrashed && !blocked;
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
    if (isTrashed || dragOriginBlocked || isDragBlockedTarget(event.target)) {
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
</script>

{#snippet renderTitleInline()}
  {@render titleInline?.(context)}
{/snippet}

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<li
  bind:this={rowEl}
  class="spine-row task-row"
  class:completed={row.isCompleted}
  class:canceled={row.isCanceled}
  class:is-carried-over={Boolean(row.carriedOver)}
  data-testid="engine-task-row"
  data-task-id={task.id}
  data-overdue={row.isOverdue ? 'true' : undefined}
  data-carried-over={row.carriedOver ? 'true' : undefined}
  data-overdue-style={row.overdueStyle}
  draggable={!isTrashed}
  onpointerdowncapture={handlePointerOriginDown}
  onmousedowncapture={handlePointerOriginDown}
  onpointerup={clearDragOriginGuard}
  onmouseup={clearDragOriginGuard}
  onpointercancel={clearDragOriginGuard}
  ondragstart={handleDragStart}
  ondragend={handleDragEnd}
>
  <div class="task-title-check">
    <TaskCheckbox model={row.checkbox} onToggle={onToggleComplete} />
  </div>

  <div class="spine-content">
    <TaskTitleInline model={row} children={titleInline ? renderTitleInline : undefined} />
    <TaskMetaLine
      model={row}
      onSelectTag={(name) => onSelectTag?.(name)}
      onOpenProject={(id) => onOpenProject?.(id)}
      onOpenArea={(id) => onOpenArea?.(id)}
    />
  </div>

  <div class="spine-trailing views-trailing">
    <TaskMetaLine model={row} placement="trailing" />
    {#if trailing}
      {@render trailing(context)}
    {/if}
  </div>
</li>

<style>
  .views-trailing {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
</style>
