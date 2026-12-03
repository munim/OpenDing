<script module lang="ts">
  import type { MobileHeaderSlotProps as HeaderSlot, MobileTabbarSlotProps as TabbarSlot } from './features/workspace/WorkspaceLayout.svelte';

  export { startEngineBoot } from './lib/workspace/workspaceLifetime.svelte';
  export type MobileHeaderSlotProps = HeaderSlot;
  export type MobileTabbarSlotProps = TabbarSlot;
</script>

<script lang="ts">
  import { tick, type Snippet } from 'svelte';
  import './features/mobile-interactions/mobile-pickers.css';
  import { mobileShell, readStoredLogMode } from './features/mobile-shell';
  import { buildQuickEntryContextForRoute, type QuickEntryInitialContext } from './features/quick-entry';
  import { type PreferenceCategory } from './features/preferences/settingsCatalog';
  import { cleanTagName } from './features/task-editor/model';
  import { type ChecklistSlotProps, type NotesSlotProps } from './features/task-editor/TaskEditorCard.svelte';
  import { type ChecklistPeekSlotProps } from './features/task-editor/TaskRow.svelte';
  import { type ProcessedInboxItem } from './features/views/InboxView.svelte';
  import { type CalendarEvent, type LogMode, type RepeatTemplateEntity, type TaskRowContext } from './features/views/model';
  import { viewRouter, type AppRoute, type BuiltInViewKind } from './features/views/router.svelte';
  import { selectionStore } from './features/batch-dock';
  import { resolveTaskRoute } from './features/command-palette/search';
  import { getActiveDragIds } from './features/dnd';
  import { authStore } from './features/auth/authStore.svelte';
  import { sharingStore } from './features/sharing/sharingStore.svelte';
  import { localTodayIso, type Area, type Project, type Task } from './lib/engine';
  import { canTriggerNewBelowSelection, isDesktopRuntime } from './lib/keyboard/desktop-map';
  import { getSurfaceStackSize } from './lib/ui/surfaceStack';
  import { OVERDUE_STYLE_LABELS, overdueStyle } from './lib/ui/overdueStyle.svelte';
  import { theme } from './lib/ui/theme.svelte';
  import { toast } from './lib/ui/toastStore.svelte';
  import { viewport } from './lib/ui/viewport.svelte';
  import { createWorkspaceContext, setWorkspaceContext } from './lib/workspace';
  import { createKeyboardController } from './lib/workspace/keyboardController';
  import { provideVisibleTaskRows } from './lib/workspace/visibleTaskRows.svelte';
  import WorkspaceLayout, { type WorkspaceNavigation, type WorkspaceEntryPoints } from './features/workspace/WorkspaceLayout.svelte';
  import WorkspaceOverlays, { type CapturePreset } from './features/workspace/WorkspaceOverlays.svelte';
  import WorkspaceTaskRows, { type RowInteraction } from './features/workspace/WorkspaceTaskRows.svelte';
  import WorkspaceViews, { orderWorkspaceTasks } from './features/workspace/WorkspaceViews.svelte';
  import { createWorkspaceLifetime, invokeTauriCommand, type EngineBoot } from './lib/workspace/workspaceLifetime.svelte';
  import { syncRuntime } from './lib/sync';

  interface Props {
    takeBrowserBoot?: () => EngineBoot | undefined;
    /** Extension slot for M1-6 interactive task row / inline editor */
    taskRow?: Snippet<[TaskRowContext]>;
    /** Extension slot for M1-7 inline checklist peek underneath TaskRow */
    checklistPeek?: Snippet<[ChecklistPeekSlotProps]>;
    /** Extension slot for M1-7 ChecklistEditor inside TaskEditorCard */
    checklistSlot?: Snippet<[ChecklistSlotProps]>;
    /** Extension slot for M1-7 MarkdownNotes inside TaskEditorCard */
    notesSlot?: Snippet<[NotesSlotProps]>;
    /** Extension slot for M1-10 mobile top bar */
    mobileHeader?: Snippet<[MobileHeaderSlotProps]>;
    /** Extension slot for M1-10 mobile bottom tabbar */
    mobileTabbar?: Snippet<[MobileTabbarSlotProps]>;
    /** Extension slot for read-only calendar agenda in Today */
    calendarSlot?: Snippet<[{ todayIso: string; visible: boolean }]>;
    /** Optional read-only local calendar events */
    calendarEvents?: readonly CalendarEvent[];
  }

  let {
    takeBrowserBoot,
    taskRow,
    checklistPeek,
    checklistSlot,
    notesSlot,
    mobileHeader,
    mobileTabbar,
    calendarSlot,
    calendarEvents = [],
  }: Props = $props();

  const { workspace, modals, mutations } = setWorkspaceContext(createWorkspaceContext({
    sharing: sharingStore,
    notify: (message, options) => toast.show(message, options),
    state: {
      get route() { return activeRoute; },
      get todayIso() { return todayIso; },
      get logMode() { return logMode; },
      get editingTaskId() { return rowState.editingTaskId; },
      get mobileSelectedIds() { return rowState.mobileSelectedIds; },
      get capturePreset() { return capturePreset; },
      get overdueStyle() { return overdueStyle.style; },
    },
    selection: selectionStore,
    getAuthUserId: () => authStore.user?.id,
    getActiveDragIds,
    resolveRowDropOrder,
    resolveTaskRepeatTemplate,
    rememberRepeatTemplate: (taskId, templateId) => {
      taskRepeatTemplateMap = { ...taskRepeatTemplateMap, [taskId]: templateId };
    },
    recordProcessedInboxItem: (item) => {
      processedInboxItems = [...processedInboxItems, item];
    },
    cancelEditingTask,
    exitMobileSelectMode,
    requestProjectAddHeading: () => { projectAddHeadingSignal += 1; },
    navigateTo,
    openProject: (id) => viewRouter.openProject(id),
    openArea: (id) => viewRouter.openArea(id),
    openInbox: () => viewRouter.navigate('inbox'),
    resetCapturePreset: () => { capturePreset = 'inbox'; },
  }));
  const visibleTaskRows = provideVisibleTaskRows();
  const quickFindOpen = $derived(modals.isOpen('quick-find'));

  let drawerOpen = $state(false);
  let workspaceSheetEl = $state<HTMLDivElement | null>(null);
  let focusSelectTimer: ReturnType<typeof setTimeout> | undefined;
  let rowState = $state<RowInteraction>({
    editingTaskId: null,
    mobileFocusedTaskId: null,
    mobileSwipeWhenTaskId: null,
    mobileSelectedIds: [],
    suppressNextFocusSelect: false,
  });
  let projectAddHeadingSignal = $state(0);
  let capturePreset = $state<CapturePreset>('inbox');
  let groupTodayByProject = $state(false);
  let logMode = $state<LogMode>(readStoredLogMode());
  let calendarVisible = $state(true);
  let processedInboxItems = $state<ProcessedInboxItem[]>([]);

  $effect(() => {
    mobileShell.setLogMode(logMode);
  });

  const { allTasks, allProjects, allTags, allHeadings, allRepeatTemplates, archivedHeadingIds } =
    $derived(workspace.snapshot);
  const planByTask = $derived(workspace.planByTask);
  const todayIso = $derived(localTodayIso());
  const activeRoute = $derived(viewRouter.current);

  const orderedTasks = $derived(orderWorkspaceTasks(workspace.snapshot, activeRoute, workspace.activeUserId));

  const viewTasks = $derived.by(() => {
    if (!viewport.isMobile || !mobileShell.activeTag) return orderedTasks;
    const tagId = mobileShell.activeTag;
    return orderedTasks.filter((task) => task.tag_ids.includes(tagId));
  });

  const primarySelectedTask = $derived.by(() => {
    const id = selectionStore.ids[selectionStore.ids.length - 1];
    return id ? allTasks.find((t) => t.id === id) ?? null : null;
  });

  let taskRepeatTemplateMap = $state<Record<string, string>>({});
  const repeatTemplateById = $derived(new Map(allRepeatTemplates.map((t) => [t.id, t])));
  function resolveTaskRepeatTemplate(task: Task): RepeatTemplateEntity | undefined {
    const id = task.repeat_occurrence?.template_id ?? taskRepeatTemplateMap[task.id];
    return id ? repeatTemplateById.get(id) : undefined;
  }

  function cancelEditingTask(): void {
    rowState.editingTaskId = null;
    mobileShell.setEditingTask(false);
    if (viewport.isMobile) {
      selectionStore.clear();
    }
  }

  function startEditingTask(task: Task): void {
    rowState.mobileSwipeWhenTaskId = null;
    rowState.mobileFocusedTaskId = null;
    rowState.editingTaskId = task.id;
    mobileShell.setEditingTask(true);
  }

  function exitMobileSelectMode(): void {
    mobileShell.viewOptions.selectMode = false;
    rowState.mobileSelectedIds = [];
  }

  function resolveRowDropOrder(targetTaskId: string): string[] {
    // Touch drops use the target's sibling list, not the full keyboard navigation sequence.
    const escapedTargetId =
      typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
        ? CSS.escape(targetTaskId)
        : targetTaskId;
    const targetRowEl = document.querySelector<HTMLElement>(
      `[data-testid="engine-task-row"][data-task-id="${escapedTargetId}"]`,
    );
    const siblingScope = targetRowEl?.closest('ul.spine-list') ?? document;
    const renderedIds = Array.from(
      siblingScope.querySelectorAll<HTMLElement>('[data-testid="engine-task-row"][data-task-id]'),
    )
      .map((el) => el.dataset.taskId)
      .filter((id): id is string => Boolean(id));
    return renderedIds.includes(targetTaskId)
      ? renderedIds
      : viewTasks.map((t) => t.id);
  }

  function navigateTo(route: AppRoute): void {
    modals.closeAll();
    rowState.mobileSwipeWhenTaskId = null;
    rowState.mobileFocusedTaskId = null;
    projectAddHeadingSignal = 0;
    cancelEditingTask();
    selectionStore.clear();
    viewRouter.navigate(route);
    drawerOpen = false;
    mobileShell.closeDrawer();
  }

  function selectBuiltIn(kind: BuiltInViewKind): void {
    navigateTo({ kind });
  }

  function openShareForProject(project: Project, anchor: HTMLElement | null): void {
    modals.openModal({
      kind: 'share-sheet',
      anchor,
      target: {
        resourceType: 'project',
        resourceId: project.id,
        resourceName: project.title,
        parentAreaId: project.area_id,
      },
    });
  }

  function openShareForArea(area: Area, anchor: HTMLElement | null): void {
    modals.openModal({
      kind: 'share-sheet',
      anchor,
      target: {
        resourceType: 'area',
        resourceId: area.id,
        resourceName: area.name,
        parentAreaId: null,
      },
    });
  }

  function openQuickEntryModal(contextOverride: QuickEntryInitialContext | null = null): void {
    cancelEditingTask();
    modals.openModal({ kind: 'quick-entry', contextOverride });
  }

  function formatError(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
  }

  const visibleTaskIds = $derived.by(() => {
    const ids = visibleTaskRows.ids;
    // The default inline editor replaces its row; Trash always renders a row.
    return rowState.editingTaskId && !taskRow && activeRoute.kind !== 'trash'
      ? ids.filter((id) => id !== rowState.editingTaskId)
      : ids;
  });

  function focusTaskRow(id: string): void {
    const escaped = typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
      ? CSS.escape(id)
      : id.replace(/["\\]/g, '\\$&');
    workspaceSheetEl?.querySelector<HTMLElement>(`[data-task-id="${escaped}"]`)?.focus();
  }

  function handleSheetMousedownCapture(event: MouseEvent): void {
    if (viewport.isMobile || !(event.shiftKey || event.metaKey || event.ctrlKey)) return;
    const target = event.target as HTMLElement | null;
    if (target?.closest('button, input, textarea, select, a, form')) return;
    const rowEl = target?.closest<HTMLElement>('[data-testid="engine-task-row"]');
    if (!rowEl?.dataset.taskId) return;

    event.preventDefault();
    rowState.suppressNextFocusSelect = true;
    clearTimeout(focusSelectTimer);
    focusSelectTimer = setTimeout(() => {
      rowState.suppressNextFocusSelect = false;
    }, 0);
  }

  function handleSheetClickCapture(event: MouseEvent): void {
    if (viewport.isMobile || !(event.shiftKey || event.metaKey || event.ctrlKey)) return;
    const target = event.target as HTMLElement | null;
    if (target?.closest('button, input, textarea, select, a, form')) return;
    const rowEl = target?.closest<HTMLElement>('[data-testid="engine-task-row"]');
    const taskId = rowEl?.dataset.taskId;
    if (!taskId) return;

    event.preventDefault();
    event.stopPropagation();
    keyboardController.selectRow(taskId, event);
    rowState.editingTaskId = null;
  }

  function toggleFocusMode(): void {
    const enabled = viewRouter.toggleFocusMode();
    void invokeTauriCommand('set_window_focus_mode', { enabled });
    toast.show(enabled ? 'Focus Mode enabled' : 'Sidebar restored');
  }

  function toggleThemeMode(): void {
    const next = theme.toggle();
    toast.show(next === 'graphite' ? 'Switched to Graphite Dark' : 'Switched to Calm Paper');
  }

  function toggleOverdueStyle(): void {
    const next = overdueStyle.toggle();
    toast.show(`Overdue style: ${OVERDUE_STYLE_LABELS[next]}`);
  }


  function toggleQuickFind(_trigger: HTMLElement | null = null): void {
    if (quickFindOpen) modals.closeModal('quick-find');
    else openQuickFindWithSeed('');
  }

  function openQuickFindWithSeed(seed: string): void {
    modals.openModal({ kind: 'quick-find', initialQuery: seed });
  }

  function toggleOptions(trigger: HTMLElement | null = null): void {
    modals.toggleAnchoredModal('options', trigger);
  }

  function toggleSchedule(trigger: HTMLElement | null = null): void {
    modals.toggleAnchoredModal('schedule', trigger);
  }

  function openTagManager(): void {
    cancelEditingTask();
    drawerOpen = false;
    modals.openModal({ kind: 'tag-manager' });
  }

  function openShortcutsHub(): void {
    cancelEditingTask();
    drawerOpen = false;
    mobileShell.closeDrawer();
    modals.openModal({ kind: 'shortcuts-hub' });
  }

  function openPreferencesView(category: PreferenceCategory = 'general'): void {
    cancelEditingTask();
    drawerOpen = false;
    mobileShell.closeDrawer();
    modals.openModal({ kind: 'preferences', initialCategory: category });
  }


  function reportRenderError(error: unknown): void {
    console.error('OpenDing view failed to render', error);
  }

  async function openSidebarCreator(kind: 'project' | 'area'): Promise<void> {
    if (viewRouter.focusMode) {
      viewRouter.toggleFocusMode();
      await tick();
    }
    const creator = document.querySelector('[data-testid="inline-list-creator"]');
    if (!creator) {
      document.querySelector<HTMLButtonElement>('[data-testid="new-list-trigger"]')?.click();
      await tick();
    }
    if (kind === 'area') {
      document.querySelector<HTMLButtonElement>('[data-testid="rc-tab-area"]')?.click();
      await tick();
    } else {
      document.querySelector<HTMLButtonElement>('[data-testid="rc-tab-project"]')?.click();
      await tick();
    }
    document.querySelector<HTMLInputElement>('[data-testid="rc-name"]')?.focus();
  }

  function handlePaletteSelectTask(taskId: string): void {
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const targetRoute = resolveTaskRoute(task, planByTask.get(taskId), todayIso);
    navigateTo(targetRoute);
    selectionStore.selectOnly(taskId);
  }

  function toggleTagsSurface(trigger: HTMLElement | null = null): void {
    modals.toggleAnchoredModal('tags-surface', trigger);
  }

  function openAuthFromEntry(tab: 'signin' | 'signup' = 'signin'): void {
    modals.closeModal('options');
    drawerOpen = false;
    mobileShell.closeDrawer();
    const reason =
      authStore.mode === 'auth-expired' || syncRuntime.status.kind === 'auth_expired'
        ? 'auth-expired'
        : 'default';
    authStore.openAuthSheet(tab, reason);
  }


  function handleDesktopShowParentList(taskId: string): void {
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    if (task.parent && 'project' in task.parent) {
      navigateTo({ kind: 'project', id: task.parent.project.project_id });
    } else if (task.parent && 'area' in task.parent) {
      navigateTo({ kind: 'area', id: task.parent.area });
    } else if (task.processing === 'inbox') {
      navigateTo({ kind: 'inbox' });
    } else {
      navigateTo({ kind: 'anytime' });
    }
  }

  function canCreateBelowSelection(event: KeyboardEvent): boolean {
    if (event.target instanceof Element && !event.target.matches('[data-testid="engine-task-row"]')) {
      return false;
    }
    const focusedRow = document.activeElement;
    const taskId = focusedRow?.getAttribute('data-task-id');
    const task = taskId ? allTasks.find((t) => t.id === taskId) : undefined;
    return canTriggerNewBelowSelection(focusedRow, {
      isReadOnly: mutations.activeRouteReadOnly || (taskId ? mutations.isTaskReadOnly(taskId) : false),
      isTrashed: activeRoute.kind === 'trash' || activeRoute.kind === 'logbook' || Boolean(task?.trashed_at),
    });
  }

  function openQuickEntryBelowSelection(): void {
    const focusedTaskId = document.activeElement?.getAttribute('data-task-id');
    const task = focusedTaskId ? allTasks.find((t) => t.id === focusedTaskId) : undefined;
    if (
      activeRoute.kind === 'project' && !mutations.activeRouteReadOnly && task?.parent &&
      'project' in task.parent && task.parent.project.project_id === activeRoute.id
    ) {
      const headingId = task.parent.project.heading_id;
      const validHeading = headingId && !archivedHeadingIds.has(headingId) &&
        allProjects.some((p) => p.id === activeRoute.id) &&
        allHeadings.some((h) => h.id === headingId && h.project_id === activeRoute.id && h.archived_at === null);
      openQuickEntryModal(buildQuickEntryContextForRoute(activeRoute, {
        todayIso,
        knownTags: allTags.map((tag) => ({ id: tag.id, name: cleanTagName(tag.name) })),
        headingId: validHeading ? headingId : undefined,
      }));
    } else {
      openQuickEntryModal(null);
    }
  }

  function activateTagShortcut(slot: number): void {
    const matched = allTags.find((t) => t.shortcut_slot === slot);
    if (!matched) return;
    const activeId = rowState.editingTaskId ?? primarySelectedTask?.id ?? null;
    if (activeId) {
      void mutations.handleEditorToggleTag(activeId, matched.id);
    } else {
      modals.closeAll();
      viewRouter.openTag(cleanTagName(matched.name));
    }
  }

  const desktopRuntime = isDesktopRuntime();
  const keyboardController = createKeyboardController({
    isDesktop: desktopRuntime,
    state: {
      get isMobile() { return viewport.isMobile; },
      get quickFindOpen() { return quickFindOpen; },
      get preferencesOpen() { return modals.isOpen('preferences'); },
      get quickEntryOpen() { return modals.isOpen('quick-entry'); },
      get tagManagerOpen() { return modals.isOpen('tag-manager'); },
      get shortcutsHubOpen() { return modals.isOpen('shortcuts-hub'); },
      get hasOpenSurface() { return getSurfaceStackSize() > 0; },
      get editingTaskId() { return rowState.editingTaskId; },
      get activeTaskId() { return rowState.editingTaskId ?? primarySelectedTask?.id ?? null; },
      get inProject() { return activeRoute.kind === 'project'; },
      get todayIso() { return todayIso; },
    },
    selection: selectionStore,
    visibleTaskIds: () => visibleTaskIds,
    focusTaskRow,
    actions: {
      quickCapture: openQuickEntryModal,
      toggleFocusMode,
      toggleTheme: toggleThemeMode,
      toggleQuickFind,
      toggleSchedule,
      logCompletedSweep: () => void mutations.logCompletedSweep(),
      openShortcutsHub,
      openPreferences: openPreferencesView,
      closeShortcutsHub: () => modals.closeModal('shortcuts-hub'),
      closeTagManager: () => modals.closeModal('tag-manager'),
      undo: mutations.handleUndo,
      activateTagSlot: activateTagShortcut,
      selectBuiltIn,
      newTask: () => openQuickEntryModal(null),
      canCreateBelowSelection,
      newBelowSelection: openQuickEntryBelowSelection,
      newProject: () => void openSidebarCreator('project'),
      newHeading: mutations.requestProjectAddHeading,
      editTask: (id) => { rowState.editingTaskId = id; },
      openTagManager,
      scheduleTask: mutations.handleEditorSelectWhen,
      scheduleBatch: mutations.handleBatchWhen,
      moveTaskToEvening: mutations.handleMoveToEvening,
      moveBatchToEvening: mutations.handleBatchEvening,
      completeTask: mutations.handleToggleComplete,
      completeBatch: mutations.handleBatchDone,
      cancelTask: mutations.handleEditorToggleCancel,
      duplicateTask: mutations.handleEditorDuplicate,
      duplicateBatch: mutations.handleBatchDuplicate,
      reorder: mutations.handleReorderRow,
      showParentList: handleDesktopShowParentList,
      openQuickFindWithSeed,
    },
  });

  const navigation: WorkspaceNavigation = {
    navigateTo, selectBuiltIn, openShareForProject, openShareForArea,
  };
  const entryPoints: WorkspaceEntryPoints = {
    openQuickEntryModal, toggleQuickFind, toggleThemeMode, toggleFocusMode, toggleOptions,
    toggleSchedule, toggleTagsSurface, openTagManager, openShortcutsHub, openPreferencesView,
    openAuthFromEntry, toggleOverdueStyle, openSidebarCreator,
  };

  const lifetime = createWorkspaceLifetime({
    workspace,
    modals,
    mutations,
    desktopRuntime,
    takeBrowserBoot: () => takeBrowserBoot?.(),
    mountKeyboard: (window) => {
      const detach = keyboardController.attach(window);
      return () => {
        detach();
        clearTimeout(focusSelectTimer);
      };
    },
    navigateTo,
    handlePaletteSelectTask,
    openQuickFindWithSeed,
    openQuickEntryModal,
  });
</script>

{#snippet renderFailure(error: unknown, reset: () => void, dismiss?: () => void)}
  <div class="render-recovery" role="alert" data-testid="render-recovery">
    <strong>Something went wrong rendering this view</strong>
    <textarea readonly aria-label="Error detail" value={formatError(error)}></textarea>
    <p>If this keeps happening, reconnect and reload OpenDing.</p>
    <div class="render-recovery-actions">
      <button type="button" onclick={reset}>Reload view</button>
      {#if dismiss}
        <button type="button" onclick={dismiss}>Close</button>
      {/if}
    </div>
  </div>
{/snippet}

<WorkspaceTaskRows
  {todayIso}
  {viewTasks}
  bind:rowState
  {taskRow}
  {checklistPeek}
  {checklistSlot}
  {notesSlot}
  {navigateTo}
  navigateRow={keyboardController.navigateRow}
  {toggleQuickFind}
  {startEditingTask}
  {cancelEditingTask}
  {resolveTaskRepeatTemplate}
  {renderFailure}
  {reportRenderError}
>
  {#snippet children(renderTaskRow)}
    <WorkspaceLayout
      {todayIso}
      inviteToken={lifetime.inviteToken}
      {viewTasks}
      {calendarVisible}
      bind:mobileSelectedIds={rowState.mobileSelectedIds}
      {exitMobileSelectMode}
      bind:drawerOpen
      bind:workspaceSheetEl
      {mobileHeader}
      {mobileTabbar}
      effectiveSyncState={lifetime.effectiveSyncState}
      {navigation}
      {entryPoints}
      {handleSheetMousedownCapture}
      {handleSheetClickCapture}
      {cancelEditingTask}
    >
      {#snippet views(activeTitle, compactHeader)}
        <WorkspaceViews
          {todayIso}
          {activeTitle}
          inviteToken={lifetime.inviteToken}
          dismissInviteView={lifetime.dismissInviteView}
          handleInviteAccepted={lifetime.handleInviteAccepted}
          showBootSkeleton={lifetime.showBootSkeleton}
          {viewTasks}
          bind:logMode
          bind:groupTodayByProject
          bind:calendarVisible
          {calendarSlot}
          {calendarEvents}
          bind:processedInboxItems
          bind:projectAddHeadingSignal
          {navigation}
          {cancelEditingTask}
          {compactHeader}
          taskRow={renderTaskRow}
          {renderFailure}
          {reportRenderError}
        />
      {/snippet}
      {#snippet overlays(activeTitle, mobileViewId, activeMobileProject, syncStatus)}
        <WorkspaceOverlays
          {todayIso}
          {activeTitle}
          {mobileViewId}
          {activeMobileProject}
          inviteToken={lifetime.inviteToken}
          hasBootstrapSyncOverride={lifetime.hasBootstrapSyncOverride}
          {syncStatus}
          bind:logMode
          bind:groupTodayByProject
          bind:calendarVisible
          bind:capturePreset
          bind:mobileSelectedIds={rowState.mobileSelectedIds}
          mobileFocusedTaskId={rowState.mobileFocusedTaskId}
          {navigation}
          {entryPoints}
          {handlePaletteSelectTask}
          {startEditingTask}
          onAuthenticated={lifetime.onAuthenticated}
          {renderFailure}
          {reportRenderError}
        />
      {/snippet}
    </WorkspaceLayout>
  {/snippet}
</WorkspaceTaskRows>

<style>
  .render-recovery {
    width: min(100%, 28rem);
    padding: 16px;
    border: 1px solid var(--card-border);
    border-radius: 12px;
    background: var(--card);
    color: var(--ink);
  }

  .render-recovery textarea {
    width: 100%;
    min-height: 3.5rem;
    margin: 8px 0;
    color: var(--muted);
    background: var(--card);
  }

  .render-recovery-actions {
    display: flex;
    gap: 8px;
  }
</style>
