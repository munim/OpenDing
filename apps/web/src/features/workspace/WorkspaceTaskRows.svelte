<script module lang="ts">
  export interface RowInteraction {
    editingTaskId: string | null;
    mobileFocusedTaskId: string | null;
    mobileSwipeWhenTaskId: string | null;
    mobileSelectedIds: string[];
    suppressNextFocusSelect: boolean;
  }
</script>

<script lang="ts">
  import { type Snippet } from 'svelte';
  import InlineChecklistPeek from '../../features/checklists/InlineChecklistPeek.svelte';
  import MobileTaskRow from '../../features/mobile-interactions/MobileTaskRow.svelte';
  import { mobileShell } from '../../features/mobile-shell';
  import { type ChecklistSlotProps, type NotesSlotProps } from '../../features/task-editor/TaskEditorCard.svelte';
  import EditorTaskRow, { type ChecklistPeekSlotProps } from '../../features/task-editor/TaskRow.svelte';
  import { type RepeatTemplateEntity, type TaskRowContext } from '../../features/views/model';
  import { viewRouter, type AppRoute } from '../../features/views/router.svelte';
  import { selectionStore } from '../../features/batch-dock';
  import { prepareTaskDragTransfer } from '../../features/dnd';
  import { authStore } from '../../features/auth/authStore.svelte';
  import { sharingStore } from '../../features/sharing/sharingStore.svelte';
  import { type Task } from '../../lib/engine';
  import { getSurfaceStackSize } from '../../lib/ui/surfaceStack';
  import { viewport } from '../../lib/ui/viewport.svelte';
  import { createKeyboardController } from '../../lib/workspace/keyboardController';
  import { getWorkspaceContext } from '../../lib/workspace';
  import { syncRuntime } from '../../lib/sync';


  interface Props {
    todayIso: string;
    viewTasks: readonly Task[];
    rowState: RowInteraction;
    taskRow?: Snippet<[TaskRowContext]>;
    checklistPeek?: Snippet<[ChecklistPeekSlotProps]>;
    checklistSlot?: Snippet<[ChecklistSlotProps]>;
    notesSlot?: Snippet<[NotesSlotProps]>;
    navigateTo: (route: AppRoute) => void;
    navigateRow: ReturnType<typeof createKeyboardController>['navigateRow'];
    toggleQuickFind: () => void;
    startEditingTask: (task: Task) => void;
    cancelEditingTask: () => void;
    resolveTaskRepeatTemplate: (task: Task) => RepeatTemplateEntity | undefined;
    renderFailure: Snippet<[unknown, () => void, (() => void)?]>;
    reportRenderError: (error: unknown) => void;
    children: Snippet<[Snippet<[TaskRowContext]>]>;
  }
  let {
    todayIso, viewTasks, rowState = $bindable(), taskRow, checklistPeek, checklistSlot, notesSlot,
    navigateTo, navigateRow, toggleQuickFind, startEditingTask, cancelEditingTask,
    resolveTaskRepeatTemplate, renderFailure, reportRenderError, children,
  }: Props = $props();
  const { workspace, mutations } = getWorkspaceContext();
  const { allTasks, allTags, allProjects, allAreas, allHeadings, allOrderEntries, reminderByTask, checklistByTask } = $derived(workspace.snapshot);
  const engineClient = $derived(workspace.engineClient);
  const activeUserId = $derived(workspace.activeUserId);
  const activeRoute = $derived(viewRouter.current);
  const refreshSnapshot = () => workspace.refreshSnapshot();
  const presenceUserId = $derived(authStore.user?.id || activeUserId || null);

  const selectTaskWhen = async (...args: Parameters<typeof mutations.handleEditorSelectWhen>): Promise<void> => {
    await mutations.handleEditorSelectWhen(...args);
  };
  const moveTask = async (...args: Parameters<typeof mutations.handleEditorMoveTask>): Promise<void> => {
    await mutations.handleEditorMoveTask(...args);
  };

  function taskInputs(task: Task) {
    return {
      todayIso,
      allTags,
      projects: allProjects,
      areas: allAreas,
      headings: allHeadings,
      checklistItems: checklistByTask[task.id] ?? [],
      reminder: reminderByTask.get(task.id),
      repeatTemplate: resolveTaskRepeatTemplate(task),
    };
  }

  const editorActions = {
    onBeginEditing: (id: string, field?: string) => syncRuntime.presence.beginEditing('task', id, field),
    onEndEditing: (id: string) => syncRuntime.presence.endEditing('task', id),
    onSaveContent: mutations.handleSaveTaskContent,
    onToggleComplete: mutations.handleToggleComplete,
    onSelectWhen: selectTaskWhen,
    onClearWhen: mutations.handleEditorClearWhen,
    onSelectDeadline: mutations.handleEditorSelectDeadline,
    onMoveTask: moveTask,
    onCreateProjectAndMove: mutations.handleEditorCreateProjectAndMove,
    onToggleTag: mutations.handleEditorToggleTag,
    onCreateAndAttachTag: mutations.handleEditorCreateAndAttachTag,
    onSetEffort: mutations.handleEditorSetEffort,
    onSetReminder: mutations.handleEditorSetReminder,
    onSaveRepeat: mutations.handleEditorSaveRepeat,
    onPauseRepeat: mutations.handleEditorPauseRepeat,
    onStopRepeat: mutations.handleEditorStopRepeat,
    onDuplicate: mutations.handleEditorDuplicate,
    onConvertToProject: mutations.handleEditorConvertToProject,
    onToggleCancel: mutations.handleEditorToggleCancel,
    onTrash: mutations.handleEditorTrash,
  };

  $effect(() => {
    if (rowState.editingTaskId) {
      const editedTask = viewTasks.find((task) => task.id === rowState.editingTaskId);
      if (!editedTask || (activeRoute.kind !== 'logbook' && editedTask.logged_at !== null)) {
        cancelEditingTask();
      }
    }
    if (rowState.mobileFocusedTaskId) {
      const focusedTask = viewTasks.find((task) => task.id === rowState.mobileFocusedTaskId);
      if (!focusedTask || (activeRoute.kind !== 'logbook' && focusedTask.logged_at !== null)) {
        rowState.mobileFocusedTaskId = null;
      }
    }
  });

  $effect(() => {
    if (typeof document === 'undefined') return;
    if (!viewport.isMobile || (rowState.mobileFocusedTaskId === null && !selectionStore.hasSelection)) {
      return;
    }
    const handleOutsideTap = (event: PointerEvent): void => {
      const target = event.target instanceof Element ? event.target : null;
      const row = target?.closest<HTMLElement>('[data-testid="engine-task-row"]');
      const tappedId = row?.dataset.taskId ?? null;
      if (rowState.mobileFocusedTaskId !== null && tappedId !== rowState.mobileFocusedTaskId) {
        rowState.mobileFocusedTaskId = null;
      }
      if (selectionStore.hasSelection && (!tappedId || !selectionStore.isSelected(tappedId))) {
        selectionStore.clear();
      }
    };
    document.addEventListener('pointerdown', handleOutsideTap, true);
    return () => {
      document.removeEventListener('pointerdown', handleOutsideTap, true);
    };
  });

  $effect(() => {
    const valid = new Set(
      allTasks
        .filter(
          (t) => t.trashed_at === null && (activeRoute.kind === 'logbook' || t.logged_at === null),
        )
        .map((t) => t.id),
    );
    selectionStore.prune(valid);
  });

  $effect(() => {
    if (typeof document === 'undefined') return;
    const active = viewport.isMobile && mobileShell.viewOptions.selectMode;
    document.body.classList.toggle('mob-select-mode', active);
    if (active) {
      rowState.mobileFocusedTaskId = null;
    }
    if (!active && rowState.mobileSelectedIds.length > 0) {
      rowState.mobileSelectedIds = [];
    }
    return () => {
      document.body.classList.remove('mob-select-mode');
    };
  });

  function toggleMobileSelect(taskId: string): void {
    if (rowState.mobileSelectedIds.includes(taskId)) {
      rowState.mobileSelectedIds = rowState.mobileSelectedIds.filter((id) => id !== taskId);
    } else {
      rowState.mobileSelectedIds = [...rowState.mobileSelectedIds, taskId];
    }
  }


  // Load editor-only fields with either editor, never with the collapsed task rows.
  function loadEditor<T>(editor: Promise<{ default: T }>) {
    return Promise.all([
      editor,
      import('../../features/checklists/ChecklistEditor.svelte'),
      import('../../features/notes/MarkdownNotes.svelte'),
    ]);
  }

  function dismissTaskEditorOnEscape(_node: HTMLLIElement) {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !event.defaultPrevented && getSurfaceStackSize() === 0) {
        event.preventDefault();
        cancelEditingTask();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return { destroy: () => window.removeEventListener('keydown', onKeyDown) };
  }
</script>

{#snippet loadingTaskEditor()}
  <li class="chunk-loading" use:dismissTaskEditorOnEscape>
    <span role="status">Loading editor…</span>
    <button type="button" onclick={cancelEditingTask}>Cancel</button>
  </li>
{/snippet}

{#snippet failedTaskEditor(error: unknown, reset: () => void)}
  <li class="chunk-loading" use:dismissTaskEditorOnEscape>
    {@render renderFailure(error, reset, cancelEditingTask)}
  </li>
{/snippet}

{#snippet defaultChecklistPeek(slot: ChecklistPeekSlotProps)}
  <InlineChecklistPeek
    taskId={slot.task.id}
    items={checklistByTask[slot.task.id] ?? []}
    disabled={slot.task.lifecycle.status !== 'open'}
    {engineClient}
    onMutated={refreshSnapshot}
  />
{/snippet}

{#snippet renderChecklistSlot(slot: ChecklistSlotProps, ChecklistEditor: typeof import('../../features/checklists/ChecklistEditor.svelte').default)}
  {#if checklistSlot}
    {@render checklistSlot(slot)}
  {:else}
    <ChecklistEditor
      taskId={slot.task.id}
      items={checklistByTask[slot.task.id] ?? []}
      orderEntries={allOrderEntries}
      draftScope={activeUserId || 'local'}
      readOnly={slot.readOnly ?? false}
      onFocusStep={slot.onFocusStep}
      onBlurStep={slot.onBlurStep}
      {engineClient}
      onMutated={refreshSnapshot}
    />
  {/if}
{/snippet}

{#snippet renderNotesSlot(slot: NotesSlotProps, MarkdownNotes: typeof import('../../features/notes/MarkdownNotes.svelte').default)}
  {#if notesSlot}
    {@render notesSlot(slot)}
  {:else}
    <MarkdownNotes
      value={slot.notes}
      readonly={slot.readOnly ?? false}
      placeholder="Notes"
      ariaLabel="Task notes"
      testId="task-editor-notes"
      onFocus={slot.onFocusNotes}
      onChange={slot.onChangeNotes}
      onCommit={(next, event) => {
        slot.onBlurNotes(next, event);
      }}
    />
  {/if}
{/snippet}

{#snippet defaultTaskRow(ctx: TaskRowContext)}
  {@const taskSharing = sharingStore.getTaskSharingState(ctx.task, allProjects, activeUserId)}
  {@const assigneeLabel = taskSharing.isShared
    ? sharingStore.resolveAssigneeLabel(ctx.task.assignee_id, taskSharing.members)
    : null}
  {@const completedByLabel = taskSharing.isShared && ctx.task.completed_by
    ? sharingStore.resolveDisplayName(ctx.task.completed_by)
    : null}
  {#if rowState.editingTaskId === ctx.task.id && ctx.task.trashed_at === null}
    {@const capturedTaskId = ctx.task.id}
    <svelte:boundary failed={failedTaskEditor} onerror={reportRenderError}>
    {#await loadEditor(import('../../features/task-editor/TaskEditorCard.svelte'))}
      {@render loadingTaskEditor()}
    {:then [{ default: TaskEditorCard }, { default: ChecklistEditor }, { default: MarkdownNotes }]}
    <TaskEditorCard
      task={ctx.task}
      plan={ctx.plan}
      {...taskInputs(ctx.task)}
      {...editorActions}
      isShared={taskSharing.isShared}
      readOnly={taskSharing.readOnly}
      draftScope={activeUserId || 'local'}
      shareMembers={taskSharing.members}
      editingNotice={syncRuntime.presence.formatEditingNotice('task', capturedTaskId, presenceUserId)}
      onSelectAssignee={mutations.handleEditorSelectAssignee}
      onCreateAndAttachTags={mutations.handleEditorCreateAndAttachTags}
      onUndo={mutations.handleUndo}
      onClose={() => {
        if (rowState.editingTaskId === ctx.task.id) {
          cancelEditingTask();
        }
      }}
    >
      {#snippet notesSlot(slot)}
        {@render renderNotesSlot(slot, MarkdownNotes)}
      {/snippet}
      {#snippet checklistSlot(slot)}
        {@render renderChecklistSlot(slot, ChecklistEditor)}
      {/snippet}
    </TaskEditorCard>
    {/await}
    </svelte:boundary>
  {:else}
    <EditorTaskRow
      context={ctx}
      {...taskInputs(ctx.task)}
      isShared={taskSharing.isShared}
      readOnly={taskSharing.readOnly}
      {assigneeLabel}
      {completedByLabel}
      isSelected={selectionStore.isSelected(ctx.task.id)}
      expandOnSelectedClick={viewport.isMobile}
      onSelect={(id, source) => {
        if (rowState.suppressNextFocusSelect) return;
        if (source === 'focus' && selectionStore.count > 1 && selectionStore.isSelected(id)) return;
        selectionStore.selectOnly(id);
      }}
      onExpand={(id) => {
        selectionStore.selectOnly(id);
        rowState.editingTaskId = id;
      }}
      onToggleComplete={(id) => void mutations.handleToggleComplete(id)}
      onMoveToEvening={mutations.handleMoveToEvening}
      onMoveToDaytime={mutations.handleMoveToDaytime}
      onScheduleInboxTask={mutations.handleInboxSchedule}
      onRestoreTask={mutations.handleRestoreTask}
      onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
      onOpenProject={(id) => navigateTo({ kind: 'project', id })}
      onOpenArea={(id) => navigateTo({ kind: 'area', id })}
      onNavigateRow={navigateRow}
      onQuickFind={() => toggleQuickFind()}
      onDragTaskStart={(id, e) => prepareTaskDragTransfer(id, selectionStore.ids, e)}
      checklistPeek={checklistPeek ?? defaultChecklistPeek}
    />
  {/if}
{/snippet}

{#snippet mobileTaskRow(ctx: TaskRowContext)}
  {#if sharingStore.getTaskSharingState(ctx.task, allProjects, activeUserId).isShared}
    {@render defaultTaskRow(ctx)}
  {:else if rowState.editingTaskId === ctx.task.id && ctx.task.trashed_at === null}
    {@const capturedTaskId = ctx.task.id}
    <svelte:boundary failed={failedTaskEditor} onerror={reportRenderError}>
    {#await loadEditor(import('../../features/mobile-interactions/MobileTaskEditor.svelte'))}
      {@render loadingTaskEditor()}
    {:then [{ default: MobileTaskEditor }, { default: ChecklistEditor }, { default: MarkdownNotes }]}
    <MobileTaskEditor
      task={ctx.task}
      plan={ctx.plan}
      {...taskInputs(ctx.task)}
      {...editorActions}
      draftScope={activeUserId || 'local'}
      editingNotice={syncRuntime.presence.formatEditingNotice('task', capturedTaskId, presenceUserId)}
      onClose={cancelEditingTask}
    >
      {#snippet notesSlot(slot)}
        {@render renderNotesSlot(slot, MarkdownNotes)}
      {/snippet}
      {#snippet checklistSlot(slot)}
        {@render renderChecklistSlot(slot, ChecklistEditor)}
      {/snippet}
    </MobileTaskEditor>
    {/await}
    </svelte:boundary>
  {:else}
    <MobileTaskRow
      context={ctx}
      {...taskInputs(ctx.task)}
      selectMode={mobileShell.viewOptions.selectMode}
      isSelected={rowState.mobileSelectedIds.includes(ctx.task.id)}
      isFocused={!mobileShell.viewOptions.selectMode && rowState.mobileFocusedTaskId === ctx.task.id}
      swipeWhenOpen={rowState.mobileSwipeWhenTaskId === ctx.task.id}
      onFocusTask={(id) => {
        rowState.mobileFocusedTaskId = id;
      }}
      onOpenEditor={(id) => {
        const target = allTasks.find((t) => t.id === id);
        if (target) startEditingTask(target);
      }}
      onToggleSelect={toggleMobileSelect}
      onToggleComplete={(id) => void mutations.handleToggleComplete(id)}
      onCompleteAndLog={(id) => void mutations.handleMobileCompleteAndLog(id)}
      onMoveToEvening={(id) => void mutations.handleMoveToEvening(id)}
      onScheduleTask={mutations.handleMobileSwipeSchedule}
      onToggleSwipeWhen={(id) => (rowState.mobileSwipeWhenTaskId = id)}
      onTouchDrop={mutations.handleMobileTouchDrop}
      onRestoreTask={mutations.handleRestoreTask}
      onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
      onOpenProject={(id) => navigateTo({ kind: 'project', id })}
      onOpenArea={(id) => navigateTo({ kind: 'area', id })}
      checklistPeek={checklistPeek ?? defaultChecklistPeek}
    />
  {/if}
{/snippet}

{@render children(taskRow ?? (viewport.isMobile ? mobileTaskRow : defaultTaskRow))}

<style>
  .chunk-loading {
    margin: 12px 0;
    color: var(--muted);
    font-size: 13px;
  }
</style>
