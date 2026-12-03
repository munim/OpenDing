<script module lang="ts">
  import { buildOrderMapForContext, resolveOrderContextForRoute, sortTasksByOrderContext } from '../dnd';
  import type { AppRoute } from '../views/router.svelte';
  import type { Task } from '../../lib/engine';
  import type { WorkspaceSnapshot } from '../../lib/workspace';

  /** Supply the same ordered tasks to routed views and the touch-drop fallback. */
  export function orderWorkspaceTasks(snapshot: WorkspaceSnapshot, route: AppRoute, userId: string): Task[] {
    const { allTasks, allHeadings, allOrderEntries } = snapshot;
    if (route.kind === 'project') {
      const projectMap = buildOrderMapForContext(allOrderEntries, { project: route.id });
      const headingMaps: Record<string, Map<string, string>> = {};
      for (const h of allHeadings) {
        if (h.project_id === route.id) {
          headingMaps[h.id] = buildOrderMapForContext(allOrderEntries, { heading: h.id });
        }
      }
      return allTasks
        .map((task, index) => {
          let pos: string | null = null;
          if (task.parent && 'project' in task.parent && task.parent.project.project_id === route.id) {
            const hid = task.parent.project.heading_id;
            pos = hid ? (headingMaps[hid]?.get(task.id) ?? null) : (projectMap.get(task.id) ?? null);
          }
          return { task, index, pos };
        })
        .sort((a, b) => {
          if (a.pos !== null && b.pos !== null) {
            if (a.pos < b.pos) return -1;
            if (a.pos > b.pos) return 1;
            return a.index - b.index;
          }
          if (a.pos !== null) return -1;
          if (b.pos !== null) return 1;
          return a.index - b.index;
        })
        .map((entry) => entry.task);
    }
    const ctx = resolveOrderContextForRoute(route, userId);
    return sortTasksByOrderContext(allTasks, allOrderEntries, ctx);
  }
</script>

<script lang="ts">
  import type { WorkspaceNavigation } from './WorkspaceLayout.svelte';
  import { onMount, untrack, type Snippet } from 'svelte';
  import { countTagUsage } from '../../features/task-editor/model';
  import InboxView, { type ProcessedInboxItem } from '../../features/views/InboxView.svelte';
  import TodayView from '../../features/views/TodayView.svelte';
  import { isTaskInArchivedHeading, type CalendarEvent, type LogMode, type TaskRowContext } from '../../features/views/model';
  import { viewRouter } from '../views/router.svelte';
  import { authStore } from '../../features/auth/authStore.svelte';
  import { CALENDAR_UPDATED_EVENT, fetchCalendarAgendaEvents } from '../../features/integrations/calendarApi';
  import { sharingStore } from '../../features/sharing/sharingStore.svelte';
  import type { ResourceType } from '../sharing/types';
  import { overdueStyle } from '../../lib/ui/overdueStyle.svelte';
  import { viewport } from '../../lib/ui/viewport.svelte';
  import { getWorkspaceContext } from '../../lib/workspace';
  import { syncRuntime } from '../../lib/sync';

  interface Props {
    todayIso: string;
    activeTitle: string;
    inviteToken: string | null;
    dismissInviteView: () => void;
    handleInviteAccepted: (target: { resourceType: ResourceType; resourceId: string }) => Promise<void>;
    showBootSkeleton: boolean;
    viewTasks: Task[];
    logMode: LogMode;
    groupTodayByProject: boolean;
    calendarVisible: boolean;
    calendarSlot?: Snippet<[{ todayIso: string; visible: boolean }]>;
    calendarEvents: readonly CalendarEvent[];
    processedInboxItems: ProcessedInboxItem[];
    projectAddHeadingSignal: number;
    navigation: WorkspaceNavigation;
    cancelEditingTask: () => void;
    compactHeader: Snippet<[Task[], readonly CalendarEvent[]]>;
    taskRow: Snippet<[TaskRowContext]>;
    renderFailure: Snippet<[unknown, () => void, (() => void)?]>;
    reportRenderError: (error: unknown) => void;
  }
  let {
    navigation,
    todayIso, activeTitle, inviteToken, dismissInviteView, handleInviteAccepted, showBootSkeleton,
    viewTasks, logMode = $bindable(), groupTodayByProject = $bindable(),
    calendarVisible = $bindable(), calendarSlot, calendarEvents, processedInboxItems = $bindable(),
    projectAddHeadingSignal = $bindable(), cancelEditingTask,
    compactHeader, taskRow, renderFailure, reportRenderError,
  }: Props = $props();
  // App supplies these commands once per shell, separately from live view inputs.
  const { navigateTo, selectBuiltIn, openShareForProject, openShareForArea } = untrack(() => navigation);
  const { workspace, modals, mutations } = getWorkspaceContext();
  const { allPlans, allProjects, allAreas, allTags, allHeadings, allChecklistItems, allOrderEntries, allRepeatTemplates, archivedHeadingIds, projectById, areaById, allTasks } = $derived(workspace.snapshot);
  const engineClient = $derived(workspace.engineClient);
  const initialHydrated = $derived(workspace.initialHydrated);
  const engineError = $derived(workspace.engineError);
  const activeUserId = $derived(workspace.activeUserId);
  const tagManagerOpen = $derived(modals.isOpen('tag-manager'));
  const shortcutsHubOpen = $derived(modals.isOpen('shortcuts-hub'));
  const activeRoute = $derived(viewRouter.current);
  const workspaceViewKey = $derived(
    inviteToken ? `invite:${inviteToken}` : shortcutsHubOpen ? 'shortcuts'
      : initialHydrated && tagManagerOpen ? 'tags' : viewRouter.currentKey,
  );

  const presenceUserId = $derived(authStore.user?.id || activeUserId || null);
  const taskCollections = {
    get plans() { return allPlans; },
    get projects() { return allProjects; },
    get areas() { return allAreas; },
    get tags() { return allTags; },
    get userId() { return activeUserId || undefined; },
  };
  const openProject = (id: string) => navigateTo({ kind: 'project', id });
  const openArea = (id: string) => navigateTo({ kind: 'area', id });
  const openTag = (tag: string) => navigateTo({ kind: 'global-tag', tag });
  const toggleComplete = (id: string) => void mutations.handleToggleComplete(id);

  const refreshSnapshot = () => workspace.refreshSnapshot();
  const activeViewTasks = $derived(
    archivedHeadingIds.size === 0
      ? viewTasks
      : viewTasks.filter((task) => !isTaskInArchivedHeading(task, archivedHeadingIds)),
  );
  const tagUsageCounts = $derived(countTagUsage(allTasks, allProjects, allAreas));

  let fetchedCalendarEvents = $state<CalendarEvent[]>([]);
  let calendarRefreshTick = $state(0);
  const effectiveCalendarEvents = $derived<readonly CalendarEvent[]>(
    fetchedCalendarEvents.length > 0
      ? [...calendarEvents, ...fetchedCalendarEvents]
      : calendarEvents,
  );

  function resetFailedWorkspaceOnNavigation(
    _node: HTMLElement,
    initial: { key: string; reset: () => void },
  ) {
    return {
      update(next: typeof initial) {
        if (next.key !== initial.key) next.reset();
      },
    };
  }

  onMount(() => {
    const onCalendarUpdated = () => {
      calendarRefreshTick += 1;
    };
    window.addEventListener(CALENDAR_UPDATED_EVENT, onCalendarUpdated);
    return () => {
      window.removeEventListener(CALENDAR_UPDATED_EVENT, onCalendarUpdated);
    };
  });

  $effect(() => {
    const isAuthed = authStore.isAuthenticated;
    const serverUrl = authStore.serverUrl;
    const activeToday = todayIso;
    const _tick = calendarRefreshTick;
    void _tick;

    if (!isAuthed || !serverUrl) {
      fetchedCalendarEvents = [];
      return;
    }

    let cancelled = false;
    void fetchCalendarAgendaEvents({
      isAuthenticated: isAuthed,
      serverUrl,
      todayIso: activeToday,
    }).then((events) => {
      if (!cancelled) {
        fetchedCalendarEvents = events;
      }
    });

    return () => {
      cancelled = true;
    };
  });
</script>

{#snippet loadingWorkspaceView()}
  <p class="chunk-loading" role="status">Loading view…</p>
{/snippet}

<svelte:boundary onerror={reportRenderError}>
  {@render compactHeader(activeViewTasks, effectiveCalendarEvents)}

{#if inviteToken}
  {#await import('../../features/sharing/InviteAcceptView.svelte')}
    <p class="chunk-loading" role="status">Loading invitation…</p>
    <button type="button" onclick={dismissInviteView}>Return to Workspace</button>
  {:then { default: InviteAcceptView }}
    <InviteAcceptView
      token={inviteToken}
      onAccepted={handleInviteAccepted}
      onDismiss={dismissInviteView}
    />
  {/await}
{:else if shortcutsHubOpen}
  {#await import('../../features/command-palette/ShortcutsHub.svelte')}
    <p class="chunk-loading" role="status">Loading shortcuts…</p>
  {:then { default: ShortcutsHub }}
    <ShortcutsHub
      backLabel={`Back to ${activeTitle}`}
      onBack={() => modals.closeModal('shortcuts-hub')}
    />
  {/await}
{:else if !initialHydrated}
  {#if showBootSkeleton && !engineError}
    <div class="boot-skeleton" role="status">
      <span>Loading workspace…</span>
    </div>
  {/if}
{:else if tagManagerOpen}
  {#await import('../../features/task-editor/TagManagerView.svelte')}
    <p class="chunk-loading" role="status">Loading tags…</p>
  {:then { default: TagManagerView }}
    <TagManagerView
      tags={allTags}
      {tagUsageCounts}
      onBack={() => modals.closeModal('tag-manager')}
      onCreateTag={mutations.handleTagManagerCreate}
      onUpdateTag={mutations.handleTagManagerUpdate}
      onDeleteTag={mutations.handleTagManagerDelete}
      onOpenTag={(tagName) => {
        modals.closeAll();
        viewRouter.openTag(tagName);
      }}
    />
  {/await}
{:else if activeRoute.kind === 'inbox'}
  <InboxView
    tasks={activeViewTasks}
    {...taskCollections}
    {todayIso}
    processedItems={processedInboxItems}
    onToggleComplete={toggleComplete}
    onScheduleTask={mutations.handleInboxSchedule}
    onDismissProcessed={() => (processedInboxItems = [])}
    onSelectTag={openTag}
    onOpenProject={openProject}
    onOpenArea={openArea}
    {taskRow}
  />
{:else if activeRoute.kind === 'today'}
  <TodayView
    tasks={activeViewTasks}
    {...taskCollections}
    {todayIso}
    overdueStyle={overdueStyle.style}
    bind:groupByProject={groupTodayByProject}
    bind:logMode
    bind:calendarVisible
    calendarEvents={effectiveCalendarEvents}
    onToggleComplete={toggleComplete}
    onMoveToEvening={mutations.handleMoveToEvening}
    onMoveToDaytime={mutations.handleMoveToDaytime}
    onCreateEveningTask={mutations.handleCreateEveningTask}
    onLogCompleted={mutations.handleLogCompleted}
    onRescheduleCarriedOver={mutations.handleRescheduleCarriedOver}
    onDropDaytime={(ids) => void mutations.handleDropDaytime(ids)}
    onDropEvening={(ids) => void mutations.handleDropEvening(ids)}
    onSelectTag={openTag}
    onOpenProject={openProject}
    onOpenArea={openArea}
    {calendarSlot}
    {taskRow}
  />
{:else if activeRoute.kind === 'upcoming'}
  {#await import('../../features/views/UpcomingView.svelte')}
    {@render loadingWorkspaceView()}
  {:then { default: UpcomingView }}
    <UpcomingView
      tasks={activeViewTasks}
      {...taskCollections}
      repeatTemplates={allRepeatTemplates}
      calendarEvents={effectiveCalendarEvents}
      {calendarVisible}
      {todayIso}
      onToggleComplete={toggleComplete}
      onPlanOnDate={mutations.handlePlanOnDate}
      onDropOnDate={(dateIso, ids) => void mutations.handleDropOnDate(dateIso, ids)}
      onSelectTag={openTag}
      onOpenProject={openProject}
      onOpenArea={openArea}
      {taskRow}
    />
  {/await}
{:else if activeRoute.kind === 'anytime'}
  {#await import('../../features/views/AnytimeView.svelte')}
    {@render loadingWorkspaceView()}
  {:then { default: AnytimeView }}
    <AnytimeView
      tasks={activeViewTasks}
      {...taskCollections}
      {todayIso}
      onToggleComplete={toggleComplete}
      onSelectTag={openTag}
      onOpenProject={openProject}
      onOpenArea={openArea}
      {taskRow}
    />
  {/await}
{:else if activeRoute.kind === 'someday'}
  {#await import('../../features/views/SomedayView.svelte')}
    {@render loadingWorkspaceView()}
  {:then { default: SomedayView }}
  <SomedayView
    tasks={activeViewTasks}
    {...taskCollections}
    {todayIso}
    onToggleComplete={toggleComplete}
    onSelectTag={openTag}
    onOpenProject={openProject}
    onOpenArea={openArea}
    {taskRow}
  />
  {/await}
{:else if activeRoute.kind === 'logbook'}
  {#await import('../../features/views/LogbookView.svelte')}
    {@render loadingWorkspaceView()}
  {:then { default: LogbookView }}
  <LogbookView
    tasks={viewTasks}
    {...taskCollections}
    onToggleComplete={toggleComplete}
    onLogCompleted={mutations.handleLogCompleted}
    onSelectTag={openTag}
    onOpenProject={openProject}
    onOpenArea={openArea}
    {taskRow}
  />
  {/await}
{:else if activeRoute.kind === 'trash'}
  {#await import('../../features/views/TrashView.svelte')}
    {@render loadingWorkspaceView()}
  {:then { default: TrashView }}
  <TrashView
    tasks={viewTasks}
    {...taskCollections}
    headings={allHeadings}
    isHeadingReadOnly={(heading) =>
      mutations.isTargetContainerReadOnly({
        project: { project_id: heading.project_id, heading_id: null },
      })}
    isTaskReadOnly={(task) => mutations.isTaskReadOnly(task.id)}
    onRestoreTask={mutations.handleRestoreTask}
    onRestoreHeading={mutations.handleRestoreHeading}
    onEmptyTrash={mutations.handleEmptyTrash}
    onOpenProject={openProject}
    onOpenArea={openArea}
    {taskRow}
  />
  {/await}
{:else if activeRoute.kind === 'project'}
  {@const activeProj = projectById[activeRoute.id]}
  {@const activeProjId = activeProj?.id ?? null}
  {#await import('../../features/projects/ProjectView.svelte')}
    {@render loadingWorkspaceView()}
  {:then { default: ProjectView }}
  <ProjectView
    project={activeProj}
    tasks={viewTasks}
    {...taskCollections}
    headings={allHeadings}
    checklistItems={allChecklistItems}
    orderEntries={allOrderEntries}
    {todayIso}
    {logMode}
    draftScope={activeUserId || 'local'}
    editingNotice={activeProjId
      ? syncRuntime.presence.formatEditingNotice('project', activeProjId, presenceUserId)
      : null}
    onBeginEditing={(id, field) => syncRuntime.presence.beginEditing('project', id, field)}
    onEndEditing={(id) => syncRuntime.presence.endEditing('project', id)}
    {engineClient}
    addHeadingSignal={projectAddHeadingSignal}
    onAddHeadingHandled={() => {
      projectAddHeadingSignal = 0;
    }}
    onMutated={refreshSnapshot}
    onPushUndo={mutations.handlePushUndo}
    onUndoEntry={mutations.handleUndoEntry}
    canEditProject={mutations.canEditProject}
    onSaveProjectTitle={mutations.handleSaveProjectTitle}
    onSaveProjectNotes={mutations.handleSaveProjectNotes}
    onToggleComplete={toggleComplete}
    onSelectTag={openTag}
    onOpenProject={openProject}
    onOpenArea={openArea}
    onNavigateAfterTrash={() => selectBuiltIn('today')}
    isShared={activeProj
      ? sharingStore.isShared('project', activeProj.id, activeProj.area_id)
      : false}
    memberCount={activeProj
      ? sharingStore.getMemberCount('project', activeProj.id, activeProj.area_id)
      : 0}
    shareRole={activeProj
      ? sharingStore.getUserRole('project', activeProj.id, activeUserId, activeProj.area_id)
      : null}
    onOpenShare={!viewport.isMobile && activeProj
      ? (anchor) => openShareForProject(activeProj, anchor)
      : undefined}
    {taskRow}
  />
  {/await}
{:else if activeRoute.kind === 'area'}
  {@const activeAreaObj = areaById[activeRoute.id]}
  {#await import('../../features/projects/AreaView.svelte')}
    {@render loadingWorkspaceView()}
  {:then { default: AreaView }}
  <AreaView
    area={activeAreaObj}
    tasks={activeViewTasks}
    {...taskCollections}
    checklistItems={allChecklistItems}
    orderEntries={allOrderEntries}
    {todayIso}
    {engineClient}
    onMutated={refreshSnapshot}
    onToggleComplete={toggleComplete}
    onSelectTag={openTag}
    onOpenProject={openProject}
    onOpenArea={openArea}
    isShared={activeAreaObj ? sharingStore.isShared('area', activeAreaObj.id) : false}
    memberCount={activeAreaObj ? sharingStore.getMemberCount('area', activeAreaObj.id) : 0}
    shareRole={activeAreaObj
      ? sharingStore.getUserRole('area', activeAreaObj.id, activeUserId)
      : null}
    onOpenShare={!viewport.isMobile && activeAreaObj
      ? (anchor) => openShareForArea(activeAreaObj, anchor)
      : undefined}
    {taskRow}
  />
  {/await}
{:else}
  {#await import('../../features/views/SpecialViews.svelte')}
    {@render loadingWorkspaceView()}
  {:then { default: SpecialViews }}
  <SpecialViews
    route={activeRoute}
    tasks={viewTasks}
    {...taskCollections}
    headings={allHeadings}
    repeatTemplates={allRepeatTemplates}
    {todayIso}
    canGoBack={viewRouter.canGoBack}
    onBack={() => {
      cancelEditingTask();
      viewRouter.back();
    }}
    onToggleComplete={toggleComplete}
    onSelectTag={openTag}
    onOpenProject={openProject}
    onOpenArea={openArea}
    {taskRow}
  />
  {/await}
{/if}
{#snippet failed(error, reset)}
  <div use:resetFailedWorkspaceOnNavigation={{ key: workspaceViewKey, reset }}>
    {@render renderFailure(
      error, reset,
      inviteToken ? dismissInviteView : shortcutsHubOpen ? () => modals.closeModal('shortcuts-hub')
        : tagManagerOpen ? () => modals.closeModal('tag-manager') : undefined,
    )}
  </div>
{/snippet}
</svelte:boundary>

<style>
  .boot-skeleton {
    display: grid;
    gap: 16px;
    padding: 12px 0;
    position: relative;
  }

  .boot-skeleton::before,
  .boot-skeleton::after {
    content: '';
    display: block;
    border-radius: 4px;
    background: var(--line);
  }

  .boot-skeleton::before {
    width: 7rem;
    height: 14px;
  }

  .boot-skeleton::after {
    width: min(60%, 14rem);
    height: 8px;
  }

  .boot-skeleton span {
    position: absolute;
    clip-path: inset(50%);
  }

  .chunk-loading {
    margin: 12px 0;
    color: var(--muted);
    font-size: 13px;
  }
</style>
