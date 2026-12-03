<script module lang="ts">
  import type { PreferenceCategory } from '../preferences/settingsCatalog';
  import type { AppRoute, BuiltInViewKind } from '../views/router.svelte';
  import type { Area, Project } from '../../lib/engine';

  export interface MobileHeaderSlotProps {
    title: string;
    openDrawer: () => void;
    openQuickFind: (anchor: HTMLElement | null) => void;
    openOptions: (anchor: HTMLElement | null) => void;
    toggleTheme: () => void;
  }

  export interface MobileTabbarSlotProps {
    activeKind: AppRoute['kind'];
    inboxCount: number;
    todayCount: number;
    onSelect: (kind: BuiltInViewKind) => void;
    onQuickAdd: () => void;
    onOpenLists: () => void;
  }

  // Stable commands shared by the shell, sidebar and overlay triggers.
  export interface WorkspaceNavigation {
    navigateTo: (route: AppRoute) => void;
    selectBuiltIn: (kind: BuiltInViewKind) => void;
    openShareForProject: (project: Project, anchor: HTMLElement | null) => void;
    openShareForArea: (area: Area, anchor: HTMLElement | null) => void;
  }

  export interface WorkspaceEntryPoints {
    openQuickEntryModal: () => void;
    toggleQuickFind: (anchor?: HTMLElement | null) => void;
    toggleThemeMode: () => void;
    toggleFocusMode: () => void;
    toggleOptions: (anchor?: HTMLElement | null) => void;
    toggleSchedule: (anchor?: HTMLElement | null) => void;
    toggleTagsSurface: () => void;
    openTagManager: () => void;
    openShortcutsHub: () => void;
    openPreferencesView: (category?: PreferenceCategory) => void;
    openAuthFromEntry: (tab?: 'signin' | 'signup') => void;
    toggleOverdueStyle: () => void;
    openSidebarCreator: (kind: 'project' | 'area') => Promise<void>;
  }
</script>

<script lang="ts">
  import { untrack, type Snippet } from 'svelte';
  import MobileBatchDock from '../../features/mobile-interactions/MobileBatchDock.svelte';
  import MobileSelectBanner from '../../features/mobile-interactions/MobileSelectBanner.svelte';
  import MobileUpcomingStrip from '../../features/mobile-interactions/MobileUpcomingStrip.svelte';
  import { MobileCompactHeader, MobileListsDrawer, MobileTabBar, MobileTopBar, mobileShell, type MobileAreaItem, type MobileProjectItem, type MobileTagItem, type MobileViewId, type SmartListId } from '../../features/mobile-shell';
  import { formatBackupFilename, triggerFileDownload } from '../../features/preferences/download';
  import { OfflineStatusBadge, pwaStore, StorageQuotaBanner } from '../../features/pwa';
  import { Sidebar, type SidebarAuthAccount } from '../../features/sidebar';
  import { SyncStatusPill } from '../../features/sync-status';
  import { computeProjectProgress, isTaskInToday, isTaskOverdue, type CalendarEvent } from '../../features/views/model';
  import { routeLabel, viewRouter } from '../../features/views/router.svelte';
  import { BatchDock, selectionStore } from '../../features/batch-dock';
  import { desktopDnd } from '../../features/dnd';
  import { authStore } from '../../features/auth/authStore.svelte';
  import { sharingStore } from '../../features/sharing/sharingStore.svelte';
  import type { Task, ViewCounts } from '../../lib/engine';
  import Icon from '../../lib/icons/Icon.svelte';
  import { type IconName } from '../../lib/icons/icons';
  import { syncRuntime, type SyncState } from '../../lib/sync';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import { viewport } from '../../lib/ui/viewport.svelte';
  import { getWorkspaceContext } from '../../lib/workspace';

  interface Props {
    todayIso: string;
    inviteToken: string | null;
    viewTasks: Task[];
    calendarVisible: boolean;
    mobileSelectedIds: string[];
    exitMobileSelectMode: () => void;
    drawerOpen: boolean;
    workspaceSheetEl: HTMLDivElement | null;
    mobileHeader?: Snippet<[MobileHeaderSlotProps]>;
    mobileTabbar?: Snippet<[MobileTabbarSlotProps]>;
    effectiveSyncState: SyncState;
    navigation: WorkspaceNavigation;
    entryPoints: WorkspaceEntryPoints;
    handleSheetMousedownCapture: (event: MouseEvent) => void;
    handleSheetClickCapture: (event: MouseEvent) => void;
    cancelEditingTask: () => void;
    views: Snippet<[string, Snippet<[Task[], readonly CalendarEvent[]]>]>;
    overlays: Snippet<[string, MobileViewId, MobileProjectItem | null, Snippet]>;
  }
  let {
    entryPoints,
    navigation,
    todayIso, inviteToken, viewTasks, calendarVisible, mobileSelectedIds = $bindable(), exitMobileSelectMode,
    drawerOpen = $bindable(), workspaceSheetEl = $bindable(), mobileHeader, mobileTabbar,
    effectiveSyncState, handleSheetMousedownCapture, handleSheetClickCapture, cancelEditingTask,
    views, overlays,
  }: Props = $props();
  // App supplies these commands once per shell, separately from live layout inputs.
  const {
    openQuickEntryModal, toggleQuickFind, toggleThemeMode, toggleFocusMode, toggleOptions,
    toggleSchedule, toggleTagsSurface, openTagManager, openShortcutsHub, openPreferencesView, openAuthFromEntry,
  } = untrack(() => entryPoints);
  const { navigateTo, selectBuiltIn, openShareForProject, openShareForArea } = untrack(() => navigation);
  const { workspace, mutations } = getWorkspaceContext();
  const { allTasks, activeAllTasks, allProjects, allAreas, allTags, allHeadings, allPlans, allRepeatTemplates, archivedHeadingIds, projectById, areaById, tasksByProject, openCountByProject, tagCountById } = $derived(workspace.snapshot);
  const engineClient = $derived(workspace.engineClient);
  const engineReady = $derived(workspace.engineReady);
  const initialHydrated = $derived(workspace.initialHydrated);
  const engineError = $derived(workspace.engineError);
  const engineCounts = $derived(workspace.engineCounts);
  const activeUserId = $derived(workspace.activeUserId);
  const planByTask = $derived(workspace.planByTask);
  const activeRoute = $derived(viewRouter.current);
  let scrolled = $state(false);
  let quotaExportBusy = $state(false);
  let scrollZoneEl = $state<HTMLDivElement | null>(null);
  let mobileHeaderEl = $state<HTMLElement | null>(null);
  const presenceUserId = $derived(authStore.user?.id || activeUserId || null);
  const sidebarAuthAccount = $derived<SidebarAuthAccount>({
    mode:
      syncRuntime.status.kind === 'auth_expired' || authStore.mode === 'auth-expired'
        ? 'auth-expired'
        : authStore.mode,
    email: authStore.user?.email ?? null,
    displayName: authStore.user?.display_name ?? null,
    expired: authStore.mode === 'auth-expired' || syncRuntime.status.kind === 'auth_expired',
  });
  const sharedResourceKeys = $derived(sharingStore.getSharedResourceKeys(allProjects));

  const visibleTrashedHeadingsCount = $derived(
    allHeadings.filter((h) => h.trashed_at != null && projectById[h.project_id] !== undefined)
      .length,
  );

  const navCounts = $derived<ViewCounts>({
    ...engineCounts,
    trash: engineCounts.trash + visibleTrashedHeadingsCount,
  });

  const overdueTodayCount = $derived(
    allTasks.filter((task) => {
      const plan = planByTask.get(task.id);
      return (
        isTaskInToday(task, plan, todayIso, archivedHeadingIds) &&
        isTaskOverdue(task, plan, todayIso)
      );
    }).length,
  );

  const activeTitle = $derived(
    routeLabel(viewRouter.current, {
      projectTitle: (id) => projectById[id]?.title,
      areaName: (id) => areaById[id]?.name,
    }),
  );

  const activeIcon = $derived.by<IconName>(() => {
    switch (activeRoute.kind) {
      case 'inbox':
        return 'inbox';
      case 'today':
        return 'star';
      case 'upcoming':
      case 'tomorrow':
        return 'calendar';
      case 'anytime':
      case 'all-projects':
        return 'layers';
      case 'someday':
        return 'archive-box';
      case 'logbook':
      case 'logged-projects':
        return 'check-circle';
      case 'trash':
        return 'trash';
      case 'area':
        return 'folder';
      case 'deadlines':
        return 'flag';
      case 'repeating':
        return 'repeat';
      case 'global-tag':
        return 'tag';
      case 'project':
        return 'layers';
    }
  });

  const mobileViewId = $derived<MobileViewId>(
    activeRoute.kind === 'project'
      ? `project:${activeRoute.id}`
      : ((activeRoute.kind === 'inbox' ||
          activeRoute.kind === 'today' ||
          activeRoute.kind === 'upcoming' ||
          activeRoute.kind === 'anytime' ||
          activeRoute.kind === 'someday' ||
          activeRoute.kind === 'logbook' ||
          activeRoute.kind === 'trash'
          ? activeRoute.kind
          : 'today') as SmartListId),
  );

  const mobileAreas = $derived<MobileAreaItem[]>(
    allAreas.map((area) => ({ id: area.id, name: area.name })),
  );

  const mobileProjects = $derived<MobileProjectItem[]>(
    allProjects
      .filter((project) => !project.trashed_at)
      .map((project) => {
        const when: 'today' | 'anytime' | 'someday' =
          project.planning === 'someday'
            ? 'someday'
            : typeof project.planning === 'object' &&
                project.planning !== null &&
                'scheduled' in project.planning &&
                project.planning.scheduled <= todayIso
              ? 'today'
              : 'anytime';
        return {
          id: project.id,
          name: project.title,
          progress: computeProjectProgress(
            project.id, tasksByProject.get(project.id) ?? [], archivedHeadingIds,
          ).ratio,
          areaId: project.area_id,
          when,
          deadline: project.deadline,
          notes: project.notes,
          completed: project.lifecycle.status === 'completed' || project.logged_at !== null,
          openCount: openCountByProject.get(project.id) ?? 0,
        };
      }),
  );

  const activeMobileProject = $derived<MobileProjectItem | null>(
    activeRoute.kind === 'project'
      ? (mobileProjects.find((p) => p.id === activeRoute.id) ?? null)
      : null,
  );

  const mobileTagItems = $derived<MobileTagItem[]>(
    allTags.map((tag) => ({
      id: tag.id,
      label: tag.name,
      count: tagCountById.get(tag.id) ?? 0,
    })),
  );


  const primarySelectedTask = $derived.by(() => {
    const id = selectionStore.ids[selectionStore.ids.length - 1];
    return id ? allTasks.find((t) => t.id === id) ?? null : null;
  });

  const primarySelectedPlan = $derived(
    primarySelectedTask ? planByTask.get(primarySelectedTask.id) : undefined,
  );

  const primarySelectedStartDate = $derived.by(() => {
    const planning = primarySelectedPlan?.planning;
    return typeof planning === 'object' && planning !== null && 'scheduled' in planning
      ? planning.scheduled
      : null;
  });

  const activeProjectHeadings = $derived(
    activeRoute.kind === 'project'
      ? allHeadings.filter((h) => h.project_id === activeRoute.id && h.archived_at === null)
      : [],
  );

  const mobileHeaderStats = $derived.by(() => {
    const todayTasks = viewTasks.filter((task) =>
      isTaskInToday(task, planByTask.get(task.id), todayIso, archivedHeadingIds),
    );
    const done = todayTasks.filter((t) => t.lifecycle.status === 'completed').length;
    const total = todayTasks.length;
    return {
      completed: done,
      total,
      ratio: total > 0 ? done / total : 0,
    };
  });

  function selectMobileView(view: MobileViewId): void {
    if (view.startsWith('project:')) {
      navigateTo({ kind: 'project', id: view.slice('project:'.length) });
      return;
    }
    navigateTo({ kind: view as BuiltInViewKind });
  }

  function formatError(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
  }

  function handleScroll(event: Event): void {
    const el = event.currentTarget as HTMLDivElement | null;
    const top = el?.scrollTop ?? 0;
    scrolled = top > 8;
    mobileShell.headerScrolled = top > 8;
    mobileShell.titleRevealed = top > 36;
  }

  async function handleEmergencyBackupExport(): Promise<void> {
    if (!engineClient || quotaExportBusy) return;
    quotaExportBusy = true;
    try {
      const [raw, { validateBackupJson }] = await Promise.all([
        engineClient.exportJson(),
        import('../../features/preferences/backupValidation'),
      ]);
      const validated = validateBackupJson(raw);
      if (!validated.ok) {
        throw new Error(validated.error);
      }
      const filename = formatBackupFilename(todayIso);
      triggerFileDownload(filename, validated.normalizedJson, 'application/json;charset=utf-8');
      toast.show(`Exported ${filename}`);
    } catch (err) {
      toast.show(`Backup export failed: ${formatError(err)}`);
    } finally {
      quotaExportBusy = false;
    }
  }

  function handleSidebarAccountClick(): void {
    if (authStore.mode === 'auth-expired' || syncRuntime.status.kind === 'auth_expired') {
      openAuthFromEntry('signin');
      return;
    }
    if (authStore.isAuthenticated) {
      openPreferencesView('account');
      return;
    }
    openAuthFromEntry('signin');
  }
</script>

{#snippet syncPill(variant: 'sidebar' | 'row')}
  <SyncStatusPill
    {variant}
    syncState={effectiveSyncState}
    pendingOps={syncRuntime.pendingOps}
    lastSyncedAt={syncRuntime.lastSyncedAt}
    transport={syncRuntime.transport}
    rejectedOps={syncRuntime.rejectedOps}
    remoteConfigured={syncRuntime.remoteConfigured}
    onSyncNow={() => syncRuntime.triggerSync()}
    onClearRejected={() => syncRuntime.clearRejectedOps()}
    onSignIn={openAuthFromEntry}
  />
{/snippet}

{#snippet syncStatusRow()}
  {@render syncPill('row')}
{/snippet}

{#snippet compactHeader(activeViewTasks: Task[], effectiveCalendarEvents: readonly CalendarEvent[])}
  {#if viewport.isMobile}
    {@const mobileProjId = activeMobileProject?.id ?? null}
    <MobileCompactHeader
      bind:headerEl={mobileHeaderEl}
      title={activeTitle}
      icon={activeIcon}
      progressRatio={mobileHeaderStats.ratio}
      completedCount={mobileHeaderStats.completed}
      totalCount={mobileHeaderStats.total}
      project={activeMobileProject}
      projectReadOnly={mutations.activeRouteReadOnly}
      projectEditingNotice={mobileProjId
        ? syncRuntime.presence.formatEditingNotice('project', mobileProjId, presenceUserId)
        : null}
      onProjectBeginEditing={(id, field) =>
        syncRuntime.presence.beginEditing('project', id, field)}
      onProjectEndEditing={(id) => syncRuntime.presence.endEditing('project', id)}
      draftScope={activeUserId || 'local'}
      tags={mobileTagItems}
      tagsOpen={mobileShell.tagsStripOpen}
      activeTag={mobileShell.activeTag}
      {calendarVisible}
      onOpenSchedule={(anchor) => toggleSchedule(anchor)}
      onSelectTag={(tag) => {
        cancelEditingTask();
        mobileShell.selectTag(tag);
      }}
      onProjectNotesChange={(notes, projectId, originScope) =>
        mutations.handleProjectNotesChange(notes, projectId, originScope)}
      onEditingChange={(editing) => mobileShell.setEditingTask(editing)}
    />

    {#if !inviteToken && activeRoute.kind === 'project' && projectById[activeRoute.id]}
      {@const mProj = projectById[activeRoute.id]!}
      {@const mProjShared = sharingStore.isShared('project', mProj.id, mProj.area_id)}
      {@const mProjCount = sharingStore.getMemberCount('project', mProj.id, mProj.area_id)}
      <div class="mob-share-row">
        <button
          type="button"
          class="mob-share-btn"
          class:is-shared={mProjShared}
          data-testid="project-share-btn"
          aria-label={mProjShared ? `Share project (${mProjCount} members)` : 'Share project'}
          onclick={(e) => openShareForProject(mProj, e.currentTarget)}
        >
          <Icon name="share" size={14} />
          <span>Share</span>
          {#if mProjShared && mProjCount > 0}
            <span class="mob-share-count" data-testid="share-member-count">{mProjCount}</span>
          {/if}
        </button>
      </div>
    {:else if !inviteToken && activeRoute.kind === 'area' && areaById[activeRoute.id]}
      {@const mArea = areaById[activeRoute.id]!}
      {@const mAreaShared = sharingStore.isShared('area', mArea.id)}
      {@const mAreaCount = sharingStore.getMemberCount('area', mArea.id)}
      <div class="mob-share-row">
        <button
          type="button"
          class="mob-share-btn"
          class:is-shared={mAreaShared}
          data-testid="area-share-btn"
          aria-label={mAreaShared ? `Share area (${mAreaCount} members)` : 'Share area'}
          onclick={(e) => openShareForArea(mArea, e.currentTarget)}
        >
          <Icon name="share" size={14} />
          <span>Share</span>
          {#if mAreaShared && mAreaCount > 0}
            <span class="mob-share-count" data-testid="share-member-count">{mAreaCount}</span>
          {/if}
        </button>
      </div>
    {/if}

    {#if mobileShell.viewOptions.selectMode}
      <MobileSelectBanner
        selectedCount={mobileSelectedIds.length}
        onDone={exitMobileSelectMode}
        onClearSelection={() => (mobileSelectedIds = [])}
      />
    {/if}

    {#if initialHydrated && activeRoute.kind === 'upcoming'}
      <MobileUpcomingStrip
        {todayIso}
        tasks={activeViewTasks}
        plans={allPlans}
        repeatTemplates={allRepeatTemplates}
        calendarEvents={effectiveCalendarEvents}
        {calendarVisible}
        userId={activeUserId || undefined}
      />
    {/if}
  {/if}
{/snippet}

<div
  class="shell"
  class:focus-mode={viewRouter.focusMode}
  class:drawer-open={drawerOpen}
  data-testid="shell"
  data-engine-ready={engineReady ? 'true' : 'false'}
>
  {#if viewport.isMobile}
    <MobileListsDrawer
      bind:open={mobileShell.drawerOpen}
      activeView={mobileViewId}
      counts={navCounts}
      areas={mobileAreas}
      projects={mobileProjects}
      collapsedAreas={mobileShell.collapsedAreas}
      onSelectView={selectMobileView}
      onToggleArea={(areaId) => mobileShell.toggleArea(areaId)}
      onCreateProject={mutations.handleCreateProject}
      onCreateArea={mutations.handleCreateArea}
      onOpenSearch={() => toggleQuickFind()}
      onOpenManageTags={() => toggleTagsSurface()}
      onToggleTheme={toggleThemeMode}
      onOpenShortcuts={() => openShortcutsHub()}
      onOpenPreferences={() => openPreferencesView()}
    />
  {:else}
    <button
      type="button"
      class="drawer-backdrop"
      aria-label="Close navigation drawer"
      onclick={() => (drawerOpen = false)}
    ></button>

    <Sidebar
      activeRoute={viewRouter.current}
      counts={navCounts}
      {overdueTodayCount}
      areas={allAreas}
      projects={allProjects}
      tasks={activeAllTasks}
      sharedKeys={sharedResourceKeys}
      onNavigate={navigateTo}
      onOpenQuickFind={toggleQuickFind}
      onCreateProject={mutations.handleCreateProject}
      onCreateArea={mutations.handleCreateArea}
      onToggleTheme={toggleThemeMode}
      onOpenManageTags={() => openTagManager()}
      onOpenShortcuts={() => openShortcutsHub()}
      onOpenPreferences={toggleOptions}
      onDropTask={(target, ids) => void mutations.handleSidebarDrop(target, ids)}
      authAccount={sidebarAuthAccount}
      onOpenAuth={handleSidebarAccountClick}
    >
      {#snippet syncStatus()}
        {@render syncPill('sidebar')}
      {/snippet}
    </Sidebar>
  {/if}

  <main>
    {#if viewport.isMobile}
      {#if mobileHeader}
        <header class="canvas-top" class:is-scrolled={scrolled}>
          {@render mobileHeader({
            title: activeTitle,
            openDrawer: () => mobileShell.openDrawer(),
            openQuickFind: toggleQuickFind,
            openOptions: toggleOptions,
            toggleTheme: toggleThemeMode,
          })}
        </header>
      {:else}
        <MobileTopBar
          title={activeTitle}
          scrolled={mobileShell.headerScrolled}
          titleRevealed={mobileShell.titleRevealed}
          observeTarget={mobileHeaderEl}
          scrollRoot={scrollZoneEl}
          tagsOpen={mobileShell.tagsStripOpen}
          hasActiveTagFilter={mobileShell.activeTag !== null}
          onOpenDrawer={() => mobileShell.openDrawer()}
          onOpenSearch={(anchor) => toggleQuickFind(anchor)}
          onToggleTags={() => mobileShell.toggleTagsStrip()}
          onOpenOptions={(anchor) => toggleOptions(anchor)}
        />
      {/if}
    {:else}
      <header class="canvas-top" class:is-scrolled={scrolled}>
        <button
          type="button"
          class="focus-pill"
          class:active={viewRouter.focusMode}
          data-testid="focus-toggle"
          title="Toggle Focus Mode (F)"
          onclick={toggleFocusMode}
        >
          <Icon name="sidebar" size={16} />
          <span>Focus</span>
        </button>

        <span class="top-spacer"></span>
        <OfflineStatusBadge offline={pwaStore.isOffline} />
      </header>
    {/if}

    <div bind:this={scrollZoneEl} class="scroll-zone" onscroll={handleScroll}>
      <div
        bind:this={workspaceSheetEl}
        class="sheet"
        class:mobile-sheet-body={viewport.isMobile}
        data-testid="workspace-sheet"
        onmousedowncapture={handleSheetMousedownCapture}
        onclickcapture={handleSheetClickCapture}
        use:desktopDnd={{
          getSelectedIds: () => selectionStore.ids,
          getProjectHeadings: () => activeProjectHeadings,
          canDropOnRow: mutations.canDropOnRow,
          onReorderRow: (payload) => void mutations.handleReorderRow(payload),
          onDropHeading: mutations.handleDropHeading,
        }}
      >
        <StorageQuotaBanner
          visible={pwaStore.quotaExceeded}
          message={pwaStore.quotaMessage}
          exportBusy={quotaExportBusy}
          onExportBackup={handleEmergencyBackupExport}
          onOpenPreferences={() => openPreferencesView('data')}
          onDismiss={() => pwaStore.dismissQuotaWarning()}
        />

        {#if viewport.isMobile && pwaStore.isOffline}
          <div class="mob-offline-row">
            <OfflineStatusBadge offline={pwaStore.isOffline} />
          </div>
        {/if}

        {#if engineError}
          <p class="engine-error" role="alert" data-testid="engine-error">{engineError}</p>
        {/if}

        {@render views(activeTitle, compactHeader)}
      </div>
    </div>

    {#if !viewport.isMobile}
      <BatchDock
        selectedCount={selectionStore.count}
        canUndo={mutations.canUndo}
        {todayIso}
        areas={allAreas}
        projects={allProjects}
        headings={allHeadings}
        currentStartDate={primarySelectedStartDate}
        currentPlanning={primarySelectedPlan?.planning}
        currentEvening={primarySelectedPlan?.evening_intent ?? false}
        currentParent={primarySelectedTask?.parent ?? null}
        onNewTask={openQuickEntryModal}
        onBatchWhen={mutations.handleBatchWhen}
        onBatchClearWhen={mutations.handleBatchClearWhen}
        onBatchEvening={mutations.handleBatchEvening}
        onBatchMove={mutations.handleBatchMove}
        onCreateProjectAndMove={mutations.handleBatchCreateProjectAndMove}
        onBatchDone={mutations.handleBatchDone}
        onBatchDuplicate={mutations.handleBatchDuplicate}
        onBatchTrash={mutations.handleBatchTrash}
        onUndo={mutations.handleUndo}
      />
    {/if}

    {#if viewport.isMobile}
      {#if mobileShell.viewOptions.selectMode && !mobileShell.isEditingTask}
        <MobileBatchDock
          selectedCount={mobileSelectedIds.length}
          {todayIso}
          areas={allAreas}
          projects={allProjects}
          headings={allHeadings}
          onBatchWhen={mutations.handleMobileBatchWhen}
          onBatchClearWhen={() => mutations.handleMobileBatchWhen('active', false)}
          onBatchEvening={mutations.handleMobileBatchEvening}
          onBatchMove={mutations.handleMobileBatchMove}
          onBatchCreateProjectAndMove={mutations.handleMobileBatchCreateProjectAndMove}
          onBatchComplete={mutations.handleMobileBatchComplete}
          onBatchTrash={mutations.handleMobileBatchTrash}
        />
      {/if}

      {#if mobileTabbar}
        {@render mobileTabbar({
          activeKind: viewRouter.current.kind,
          inboxCount: engineCounts.inbox,
          todayCount: engineCounts.today,
          onSelect: selectBuiltIn,
          onQuickAdd: openQuickEntryModal,
          onOpenLists: () => mobileShell.openDrawer(),
        })}
      {:else}
        <MobileTabBar
          activeView={mobileViewId}
          inboxCount={engineCounts.inbox}
          todayCount={engineCounts.today}
          drawerOpen={mobileShell.drawerOpen}
          isEditingTask={mobileShell.isEditingTask}
          onSelectView={(view) => selectBuiltIn(view)}
          onQuickEntry={openQuickEntryModal}
          onOpenLists={() => mobileShell.toggleDrawer()}
        />
      {/if}
    {/if}
  </main>
</div>

{@render overlays(activeTitle, mobileViewId, activeMobileProject, syncStatusRow)}

<style>
  :global(.te-row-item.dragging) {
    opacity: 0.42;
  }

  :global(.te-row-item.drop-above) {
    box-shadow: 0 -2px 0 var(--accent);
  }

  :global(.te-row-item.drop-below) {
    box-shadow: 0 2px 0 var(--accent);
  }

  :global(body.is-dragging-task .evening-inline-add) {
    opacity: 1;
  }

  .engine-error {
    margin: 0 0 12px;
    font-size: 13px;
    color: var(--danger);
  }

  /* Mobile compact layout overrides inside M1-5 view bodies */
  .mobile-sheet-body :global(.page-head),
  .mobile-sheet-body :global(.tag-filter-bar) {
    display: none;
  }

  .mob-offline-row {
    display: flex;
    justify-content: flex-end;
    margin-bottom: 8px;
  }

  .mob-share-row {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    margin: 4px 0 6px;
  }

  .mob-share-btn {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    min-height: 34px;
    padding: 0 11px;
    border-radius: 8px;
    font-size: 12.5px;
    font-weight: 560;
    color: var(--muted);
    background: var(--input);
    border: 1px solid var(--line);
  }

  .mob-share-btn.is-shared {
    color: var(--ink-soft);
  }

  .mob-share-count {
    font-size: 11px;
    font-weight: 620;
    font-variant-numeric: tabular-nums;
    color: var(--muted);
  }
</style>
