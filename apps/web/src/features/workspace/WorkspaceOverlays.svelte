<script module lang="ts">
  export type CapturePreset = 'inbox' | 'today' | 'evening' | 'someday';
</script>

<script lang="ts">
  import type { WorkspaceEntryPoints, WorkspaceNavigation } from './WorkspaceLayout.svelte';
  import { tick, untrack, type Snippet } from 'svelte';
  import { clearAllFieldDrafts } from '../../lib/drafts';
  import MobileQuickEntryHost from '../../features/mobile-interactions/MobileQuickEntryHost.svelte';
  import MobileSearchSheet, { type MobileSearchCommand } from '../../features/mobile-interactions/MobileSearchSheet.svelte';
  import { MobileViewOptionsSheet, mobileShell, type MobileProjectItem, type MobileViewId } from '../../features/mobile-shell';
  import { buildQuickEntryContextForRoute, QuickEntry, type QuickEntryHeadingOption, type QuickEntryInitialContext, type QuickEntryTagOption } from '../../features/quick-entry';
  import { pwaStore } from '../../features/pwa';
  import { cleanTagName } from '../../features/task-editor/model';
  import { isTaskInToday, type LogMode } from '../../features/views/model';
  import { viewRouter, type AppRoute } from '../views/router.svelte';
  import { selectionStore } from '../../features/batch-dock';
  import CommandPalette from '../../features/command-palette/CommandPalette.svelte';
  import { type PaletteCommandId } from '../../features/command-palette/types';
  import { authStore } from '../../features/auth/authStore.svelte';
  import { sharingStore } from '../../features/sharing/sharingStore.svelte';
  import { createEmptySnapshot, type Task, type ViewSnapshot } from '../../lib/engine';
  import Icon from '../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';
  import Toast from '../../lib/ui/Toast.svelte';
  import { OVERDUE_STYLE_LABELS, OVERDUE_STYLE_SHORT_LABELS, overdueStyle } from '../../lib/ui/overdueStyle.svelte';
  import { theme } from '../../lib/ui/theme.svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import { viewport } from '../../lib/ui/viewport.svelte';
  import { getWorkspaceContext, type WorkspaceModalKind } from '../../lib/workspace';
  import type { UserProfileResponse } from '../../features/auth/types';

  interface Props {
    todayIso: string;
    activeTitle: string;
    mobileViewId: MobileViewId;
    activeMobileProject: MobileProjectItem | null;
    inviteToken: string | null;
    hasBootstrapSyncOverride: boolean;
    syncStatus: Snippet;
    logMode: LogMode;
    groupTodayByProject: boolean;
    calendarVisible: boolean;
    capturePreset: CapturePreset;
    mobileSelectedIds: string[];
    mobileFocusedTaskId: string | null;
    navigation: Pick<WorkspaceNavigation, 'navigateTo' | 'selectBuiltIn'>;
    entryPoints: WorkspaceEntryPoints;
    handlePaletteSelectTask: (taskId: string) => void;
    startEditingTask: (task: Task) => void;
    onAuthenticated: (user: UserProfileResponse) => void;
    renderFailure: Snippet<[unknown, () => void, (() => void)?]>;
    reportRenderError: (error: unknown) => void;
  }
  let {
    entryPoints,
    navigation,
    todayIso, activeTitle, mobileViewId, activeMobileProject, inviteToken,
    hasBootstrapSyncOverride, syncStatus, logMode = $bindable(), groupTodayByProject = $bindable(),
    calendarVisible = $bindable(), capturePreset = $bindable(), mobileSelectedIds = $bindable(),
    mobileFocusedTaskId, handlePaletteSelectTask, startEditingTask,
    onAuthenticated, renderFailure, reportRenderError,
  }: Props = $props();
  // App supplies these commands once per shell, separately from live overlay inputs.
  const {
    openQuickEntryModal, toggleFocusMode, toggleThemeMode, toggleOverdueStyle, toggleTagsSurface,
    openPreferencesView, openTagManager, openShortcutsHub, openSidebarCreator, openAuthFromEntry,
  } = untrack(() => entryPoints);
  const { navigateTo, selectBuiltIn } = untrack(() => navigation);
  const { workspace, modals, mutations } = getWorkspaceContext();
  const { allTasks, activeAllTasks, allPlans, allProjects, allAreas, allTags, allHeadings, allChecklistItems, archivedHeadingIds } = $derived(workspace.snapshot);
  const engineClient = $derived(workspace.engineClient);
  const engineReady = $derived(workspace.engineReady);
  const engineCounts = $derived(workspace.engineCounts);
  const activeUserId = $derived(workspace.activeUserId);
  const planByTask = $derived(workspace.planByTask);
  const activeRoute = $derived(viewRouter.current);
  const refreshSnapshot = () => workspace.refreshSnapshot();
  const quickFindOpen = $derived(modals.isOpen('quick-find'));
  const quickEntryOpen = $derived(modals.isOpen('quick-entry'));
  const quickEntryContextOverride = $derived(modals.getModal('quick-entry')?.contextOverride);
  const tagManagerOpen = $derived(modals.isOpen('tag-manager'));
  const shortcutsHubOpen = $derived(modals.isOpen('shortcuts-hub'));
  const preferences = $derived(modals.getModal('preferences'));
  const preferencesOpen = $derived(preferences !== undefined);
  const shareSheet = $derived(modals.getModal('share-sheet'));

  // Bound overlays dismiss themselves; only their shell triggers open them with a payload.
  function dismissModal(kind: WorkspaceModalKind, open: boolean): void {
    if (!open) modals.closeModal(kind);
  }

  let newTagName = $state('');
  function setLogMode(next: LogMode): void {
    logMode = next;
    mobileShell.setLogMode(next);
  }

  const showFirstRunWelcome = $derived(
    engineReady &&
      !hasBootstrapSyncOverride &&
      !authStore.hasCompletedFirstRun &&
      authStore.mode === 'local-only' &&
      !authStore.authSheetOpen &&
      !inviteToken &&
      !preferencesOpen &&
      (viewport.isMobile || !quickEntryOpen) &&
      !shortcutsHubOpen &&
      !tagManagerOpen &&
      allTasks.length === 0 &&
      allProjects.length === 0 &&
      allAreas.length === 0,
  );

  const quickEntryWritableProjects = $derived(
    allProjects.filter(
      (p) => !mutations.isTargetContainerReadOnly({ project: { project_id: p.id, heading_id: null } }),
    ),
  );

  const quickEntryWritableProjectIds = $derived(
    new Set(quickEntryWritableProjects.map((p) => p.id)),
  );

  const quickEntryWritableAreas = $derived(
    allAreas.filter((a) => !mutations.isTargetContainerReadOnly({ area: a.id })),
  );

  const quickEntrySnapshot = $derived<ViewSnapshot>({
    view: 'all',
    tasks: allTasks,
    user_task_plans: allPlans,
    projects: quickEntryWritableProjects,
    areas: quickEntryWritableAreas,
    counts: engineCounts,
  });

  const quickEntryHeadings = $derived<QuickEntryHeadingOption[]>(
    allHeadings
      .filter((h) => h.archived_at === null && quickEntryWritableProjectIds.has(h.project_id))
      .map((h) => ({ id: h.id, project_id: h.project_id, title: h.title })),
  );

  const quickEntryTags = $derived<QuickEntryTagOption[]>(
    allTags.map((t) => ({ id: t.id, name: cleanTagName(t.name) })),
  );

  const primarySelectedTask = $derived.by(() => {
    const id = selectionStore.ids[selectionStore.ids.length - 1];
    return id ? allTasks.find((t) => t.id === id) ?? null : null;
  });

  const activeSelectedTaskForQuickEntry = $derived.by(() => {
    if (viewport.isMobile) {
      const mobileId = mobileSelectedIds[mobileSelectedIds.length - 1] ?? mobileFocusedTaskId;
      return mobileId ? allTasks.find((t) => t.id === mobileId) ?? null : null;
    }
    return primarySelectedTask;
  });

  const selectedProjectHeadingId = $derived.by<string | undefined>(() => {
    if (activeRoute.kind !== 'project' || mutations.activeRouteReadOnly) return undefined;
    const task = activeSelectedTaskForQuickEntry;
    if (!task?.parent || !('project' in task.parent)) return undefined;
    if (task.parent.project.project_id !== activeRoute.id) return undefined;
    const headingId = task.parent.project.heading_id;
    if (!headingId || archivedHeadingIds.has(headingId)) return undefined;
    if (!quickEntryHeadings.some((h) => h.id === headingId && h.project_id === activeRoute.id)) {
      return undefined;
    }
    return headingId;
  });

  const quickEntryInitialContext = $derived.by<QuickEntryInitialContext>(() => {
    if (quickEntryContextOverride) {
      return quickEntryContextOverride;
    }
    const route = mutations.activeRouteReadOnly ? ({ kind: 'inbox' } as const) : activeRoute;
    return buildQuickEntryContextForRoute(route, {
      todayIso,
      knownTags: quickEntryTags,
      ...(selectedProjectHeadingId ? { headingId: selectedProjectHeadingId } : {}),
    });
  });

  const mobileQuickEntryInitialContext = $derived.by<QuickEntryInitialContext>(() => {
    const base = quickEntryInitialContext;
    if (quickEntryContextOverride || capturePreset === 'inbox') {
      return base;
    }
    return {
      ...base,
      when: capturePreset,
      inToday: capturePreset === 'today' || capturePreset === 'evening',
      evening: capturePreset === 'evening',
    };
  });

  const mobileSearchCommands = $derived<MobileSearchCommand[]>([
    {
      id: 'new-todo',
      label: 'New To-Do',
      meta: 'Quick Entry',
      icon: 'plus',
      run: () => {
        openQuickEntryModal();
      },
    },
    {
      id: 'select-multiple',
      label: mobileShell.viewOptions.selectMode ? 'Exit Multi-Select' : 'Select Multiple Tasks',
      meta: 'Batch',
      icon: 'checklist',
      run: () => {
        mobileShell.toggleSelectMode();
        if (!mobileShell.viewOptions.selectMode) {
          mobileSelectedIds = [];
        }
      },
    },
    {
      id: 'toggle-theme',
      label: 'Toggle Theme (Paper / Graphite)',
      meta: theme.resolved === 'graphite' ? 'Dark' : 'Light',
      icon: theme.resolved === 'graphite' ? 'sun' : 'moon-theme',
      run: () => toggleThemeMode(),
    },
    {
      id: 'toggle-overdue-style',
      label: 'Toggle Overdue Style',
      meta: OVERDUE_STYLE_LABELS[overdueStyle.style],
      icon: 'clock',
      run: () => toggleOverdueStyle(),
    },
    {
      id: 'manage-tags',
      label: 'Manage Tags',
      meta: 'Tags',
      icon: 'tag',
      run: () => toggleTagsSurface(),
    },
    {
      id: 'open-preferences',
      label: 'Preferences & Local Backup',
      meta: 'Data',
      icon: 'sliders',
      run: () => openPreferencesView(),
    },
    {
      id: 'log-completed',
      label: 'Log Completed Items',
      meta: 'Logbook',
      icon: 'check-circle',
      run: () => {
        void mutations.logCompletedSweep(true);
      },
    },
  ]);

  const unloggedCompletedCount = $derived(
    activeAllTasks.filter((t) => !t.trashed_at && !t.logged_at && t.lifecycle.status !== 'open')
      .length,
  );


  const mobileOptionsState = $derived({
    groupByProject: groupTodayByProject,
    logMode,
    selectMode: mobileShell.viewOptions.selectMode,
    calendarVisible,
  });

  async function handleMobileSearchSelectTask(task: Task): Promise<void> {
    const plan = planByTask.get(task.id);
    let targetRoute: AppRoute = { kind: 'anytime' };
    if (task.logged_at) {
      targetRoute = { kind: 'logbook' };
    } else if (task.processing === 'inbox') {
      targetRoute = { kind: 'inbox' };
    } else if (isTaskInToday(task, plan, todayIso)) {
      targetRoute = { kind: 'today' };
    } else if (plan?.planning === 'someday') {
      targetRoute = { kind: 'someday' };
    } else if (
      plan &&
      typeof plan.planning === 'object' &&
      'scheduled' in plan.planning &&
      plan.planning.scheduled > todayIso
    ) {
      targetRoute = { kind: 'upcoming' };
    } else if (task.parent && 'project' in task.parent) {
      targetRoute = { kind: 'project', id: task.parent.project.project_id };
    } else if (task.parent && 'area' in task.parent) {
      targetRoute = { kind: 'area', id: task.parent.area };
    }
    navigateTo(targetRoute);
    await tick();
    if (!task.trashed_at) {
      startEditingTask(task);
    }
  }

  async function handleWipeLocalCache(): Promise<void> {
    clearAllFieldDrafts();
    if (!engineClient || !engineReady) return;
    await engineClient.importJson(JSON.stringify(createEmptySnapshot()));
    sharingStore.clear();
    await refreshSnapshot();
    toast.show('Local workspace cache wiped');
  }

  function closeQuickEntryModal(): void {
    modals.closeModal('quick-entry');
  }

  function closeOptions(): void {
    modals.closeModal('options');
  }

  function closePreferencesView(): void {
    modals.closeModal('preferences');
  }

  function dismissFailedOverlays(reset: () => void): void {
    if (showFirstRunWelcome) authStore.dismissFirstRun();
    // Leave Tags and Shortcuts alone: they render in the separate workspace boundary.
    for (const kind of ['quick-find', 'quick-entry', 'options', 'schedule', 'tags-surface', 'share-sheet', 'preferences'] as const) {
      modals.closeModal(kind);
    }
    if (authStore.authSheetOpen) authStore.closeAuthSheet();
    reset();
  }

  function handlePaletteCommand(command: Exclude<PaletteCommandId, 'deep-search'>): void {
    switch (command) {
      case 'quick-entry':
        openQuickEntryModal();
        break;
      case 'focus-mode':
        toggleFocusMode();
        break;
      case 'log-completed': {
        void mutations.logCompletedSweep(true);
        break;
      }
      case 'switch-theme':
        toggleThemeMode();
        break;
      case 'toggle-overdue-style':
        toggleOverdueStyle();
        break;
      case 'new-project':
        void openSidebarCreator('project');
        break;
      case 'new-area':
        void openSidebarCreator('area');
        break;
      case 'manage-tags':
        openTagManager();
        break;
      case 'shortcuts':
        openShortcutsHub();
        break;
    }
  }

  function handleCreateTag(event: SubmitEvent): void {
    event.preventDefault();
    void mutations.handleTagManagerCreate({ name: newTagName, parentId: null, shortcutSlot: null }, () => {
      newTagName = '';
    });
  }
</script>

{#snippet loadingSurface(label: string, close: () => void, anchor: HTMLElement | null = null)}
  <FloatingSurface open={true} {anchor} align={anchor ? 'end' : 'center'} {label} onClose={close}>
    <div class="surface-stack">
      <p class="chunk-loading" role="status">Loading…</p>
      <button type="button" class="surface-action-row" onclick={close}>Cancel</button>
    </div>
  </FloatingSurface>
{/snippet}

<svelte:boundary onerror={reportRenderError}>
{#if viewport.isMobile}
  <MobileSearchSheet
    bind:open={() => quickFindOpen, (open) => dismissModal('quick-find', open)}
    tasks={allTasks}
    projects={allProjects}
    areas={allAreas}
    tags={allTags}
    {archivedHeadingIds}
    commands={mobileSearchCommands}
    onNavigate={navigateTo}
    onSelectTask={(task) => void handleMobileSearchSelectTask(task)}
  />
{:else}
  <CommandPalette
    bind:open={() => quickFindOpen, (open) => dismissModal('quick-find', open)}
    initialQuery={modals.getModal('quick-find')?.initialQuery ?? ''}
    tasks={allTasks}
    plans={allPlans}
    projects={allProjects}
    areas={allAreas}
    tags={allTags}
    checklistItems={allChecklistItems}
    {archivedHeadingIds}
    {todayIso}
    userId={activeUserId || undefined}
    resolvedTheme={theme.resolved}
    overdueStyle={overdueStyle.style}
    focusMode={viewRouter.focusMode}
    {unloggedCompletedCount}
    onNavigate={navigateTo}
    onSelectTask={handlePaletteSelectTask}
    onRunCommand={handlePaletteCommand}
  />
{/if}

<FloatingSurface
  bind:open={() => modals.isOpen('schedule'), (open) => dismissModal('schedule', open)}
  anchor={modals.getModal('schedule')?.anchor ?? null}
  label="Schedule capture"
  mobileTitle="When"
  testId="schedule-surface"
>
  <div class="surface-stack">
    <button
      type="button"
      class="surface-action-row"
      onclick={() => {
        capturePreset = 'inbox';
        modals.closeModal('schedule');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="inbox" size={16} />
        <span>Inbox (unscheduled)</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row"
      onclick={() => {
        capturePreset = 'today';
        modals.closeModal('schedule');
        toast.show('Next capture planned for Today');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="star" size={16} />
        <span>Today</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row"
      onclick={() => {
        capturePreset = 'evening';
        modals.closeModal('schedule');
        toast.show('Next capture planned for This Evening');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="moon" size={16} />
        <span>This Evening</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row"
      onclick={() => {
        capturePreset = 'someday';
        modals.closeModal('schedule');
        toast.show('Next capture deferred to Someday');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="archive-box" size={16} />
        <span>Someday</span>
      </span>
    </button>
  </div>
</FloatingSurface>

{#if viewport.isMobile}
  <MobileViewOptionsSheet
    bind:open={() => modals.isOpen('options'), (open) => dismissModal('options', open)}
    anchor={modals.getModal('options')?.anchor ?? null}
    activeView={mobileViewId}
    project={activeMobileProject}
    options={mobileOptionsState}
    testId="options-surface"
    onToggleGroupByProject={() => {
      groupTodayByProject = !groupTodayByProject;
      toast.show(groupTodayByProject ? 'Grouped Today by project' : 'Flat Today order');
    }}
    onToggleLogMode={() => {
      setLogMode(logMode === 'manual' ? 'immediate' : 'manual');
      toast.show(
        logMode === 'manual' ? 'Manual Logging enabled' : 'Log Completed immediately',
      );
    }}
    onToggleSelectMode={() => {
      mobileShell.toggleSelectMode();
      toast.show(
        mobileShell.viewOptions.selectMode ? 'Multi-select active' : 'Exited multi-select',
      );
    }}
    onToggleCalendar={() => {
      calendarVisible = !calendarVisible;
      toast.show(calendarVisible ? 'Calendar shown' : 'Calendar hidden');
    }}
    onToggleOverdueStyle={toggleOverdueStyle}
    onProjectAction={(action) => void mutations.handleMobileProjectAction(action)}
    onOpenThemePicker={(anchor) => modals.toggleAnchoredModal('nested-theme', anchor)}
    {syncStatus}
  />

  <MobileQuickEntryHost
    bind:open={() => quickEntryOpen, (open) => dismissModal('quick-entry', open)}
    engine={engineClient}
    snapshot={quickEntrySnapshot}
    {todayIso}
    headings={quickEntryHeadings}
    tags={quickEntryTags}
    initialContext={mobileQuickEntryInitialContext}
    onClose={closeQuickEntryModal}
    onCommitted={(count) => {
      capturePreset = 'inbox';
      void refreshSnapshot();
      toast.show(count === 1 ? 'Captured to-do' : `Captured ${count} to-dos`);
    }}
  />
{:else}
  <FloatingSurface
    bind:open={() => modals.isOpen('options'), (open) => dismissModal('options', open)}
    anchor={modals.getModal('options')?.anchor ?? null}
    align="end"
    label="Preferences"
    mobileTitle="Preferences"
    testId="options-surface"
  >
    <div class="surface-stack">
      <button
        type="button"
        class="surface-action-row"
        data-testid="nested-theme-trigger"
        onclick={(event) => modals.toggleAnchoredModal('nested-theme', event.currentTarget)}
      >
        <span class="surface-action-lead">
          <Icon name={theme.resolved === 'graphite' ? 'moon-theme' : 'sun'} size={16} />
          <span>Theme ({theme.mode})</span>
        </span>
        <Icon name="more-dots" size={15} />
      </button>
      <button
        type="button"
        class="surface-action-row"
        onclick={() => {
          toggleFocusMode();
          closeOptions();
        }}
      >
        <span class="surface-action-lead">
          <Icon name="sidebar" size={16} />
          <span>{viewRouter.focusMode ? 'Show Sidebar' : 'Focus Mode'}</span>
        </span>
      </button>
      <button
        type="button"
        class="surface-action-row"
        onclick={() => {
          setLogMode(logMode === 'manual' ? 'immediate' : 'manual');
          toast.show(
            logMode === 'manual' ? 'Logging set to Manual' : 'Logging set to Immediate',
          );
        }}
      >
        <span class="surface-action-lead">
          <Icon name="check-circle" size={16} />
          <span>Logging: {logMode === 'manual' ? 'Manual' : 'Immediate'}</span>
        </span>
      </button>
      <button
        type="button"
        class="surface-action-row"
        data-testid="toggle-overdue-style"
        onclick={() => toggleOverdueStyle()}
      >
        <span class="surface-action-lead">
          <Icon name="clock" size={16} />
          <span>Overdue: {OVERDUE_STYLE_SHORT_LABELS[overdueStyle.style]}</span>
        </span>
      </button>
      <button
        type="button"
        class="surface-action-row"
        data-testid="open-preferences-view"
        onclick={() => openPreferencesView()}
      >
        <span class="surface-action-lead">
          <Icon name="sliders" size={16} />
          <span>Preferences &amp; Backups…</span>
        </span>
      </button>
    </div>
  </FloatingSurface>
{/if}

<FloatingSurface
  bind:open={() => modals.isOpen('nested-theme'), (open) => dismissModal('nested-theme', open)}
  anchor={modals.getModal('nested-theme')?.anchor ?? null}
  label="Select theme"
  mobileTitle="Theme"
  testId="nested-theme-surface"
>
  <div class="surface-stack">
    <button
      type="button"
      class="surface-action-row"
      data-testid="theme-option-paper"
      onclick={() => {
        theme.setMode('paper');
        modals.closeModal('nested-theme');
        toast.show('Calm Paper selected');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="sun" size={16} />
        <span>Calm Paper</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row"
      data-testid="theme-option-graphite"
      onclick={() => {
        theme.setMode('graphite');
        modals.closeModal('nested-theme');
        toast.show('Graphite Dark selected');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="moon-theme" size={16} />
        <span>Graphite Dark</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row"
      data-testid="theme-option-system"
      onclick={() => {
        theme.setMode('system');
        modals.closeModal('nested-theme');
        toast.show('Following system appearance');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="sliders" size={16} />
        <span>System</span>
      </span>
    </button>
  </div>
</FloatingSurface>

<FloatingSurface
  bind:open={() => modals.isOpen('tags-surface'), (open) => dismissModal('tags-surface', open)}
  anchor={modals.getModal('tags-surface')?.anchor ?? null}
  label="Manage Tags"
  mobileTitle="Manage Tags"
  testId="manage-tags-surface"
>
  <div class="surface-stack">
    <form class="tag-create-form" onsubmit={handleCreateTag}>
      <input
        type="text"
        data-testid="manage-tags-input"
        placeholder="New tag name…"
        bind:value={newTagName}
        aria-label="New tag name"
      />
      <button
        type="submit"
        class="btn-primary tag-add-btn"
        data-testid="manage-tags-submit"
        disabled={!newTagName.trim()}
      >
        Add
      </button>
    </form>
    {#if allTags.length === 0}
      <p class="surface-empty">No tags created yet.</p>
    {:else}
      {#each allTags as tag (tag.id)}
        <button
          type="button"
          class="surface-action-row"
          onclick={() => navigateTo({ kind: 'global-tag', tag: tag.name })}
        >
          <span class="surface-action-lead">
            <Icon name="tag" size={14} />
            <span>#{tag.name}</span>
          </span>
          <span class="surface-meta">View</span>
        </button>
      {/each}
    {/if}
  </div>
</FloatingSurface>

{#if shareSheet}
  {@const { anchor, target } = shareSheet}
  {#await import('../../features/sharing/ShareSheet.svelte')}
    {@render loadingSurface(`Share ${target.resourceName}`, () => modals.closeModal('share-sheet'), anchor)}
  {:then { default: ShareSheet }}
    <ShareSheet
      bind:open={() => modals.isOpen('share-sheet'), (open) => dismissModal('share-sheet', open)}
      {anchor}
      resourceType={target.resourceType}
      resourceId={target.resourceId}
      resourceName={target.resourceName}
      parentAreaId={target.parentAreaId}
      onRequireAuth={() => authStore.openAuthSheet()}
      onLeftResource={() => selectBuiltIn('today')}
    />
  {/await}
{/if}

{#if !viewport.isMobile && quickEntryOpen && engineClient}
  <QuickEntry
    mode="modal"
    engine={engineClient}
    snapshot={quickEntrySnapshot}
    {todayIso}
    headings={quickEntryHeadings}
    tags={quickEntryTags}
    initialContext={quickEntryInitialContext}
    onClose={closeQuickEntryModal}
    onCommitted={(count) => {
      void refreshSnapshot();
      toast.show(count === 1 ? 'Captured to-do' : `Captured ${count} to-dos`);
    }}
  />
{/if}

{#if preferences}
  {#await import('../../features/preferences/PreferencesView.svelte')}
    {@render loadingSurface('Preferences', closePreferencesView)}
  {:then { default: PreferencesView }}
    <PreferencesView
      presentation="modal"
      initialCategory={preferences.initialCategory}
      backLabel={`Back to ${activeTitle}`}
      {engineClient}
      {todayIso}
      {logMode}
      taskCount={allTasks.filter((t) => !t.trashed_at).length}
      projectCount={allProjects.filter((p) => !p.trashed_at).length}
      areaCount={allAreas.length}
      tagCount={allTags.length}
      isOffline={pwaStore.isOffline}
      offlineReady={pwaStore.offlineReady}
      updateAvailable={pwaStore.updateAvailable}
      onBack={closePreferencesView}
      onClose={closePreferencesView}
      onChangeLogMode={(next) => setLogMode(next)}
      onImported={refreshSnapshot}
      onApplyUpdate={() => pwaStore.applyUpdate()}
      onOpenAuth={(tab) => authStore.openAuthSheet(tab)}
      onWipeLocalCache={handleWipeLocalCache}
    />
  {/await}
{/if}

<FloatingSurface
  bind:open={authStore.authSheetOpen}
  align="center"
  label={authStore.authSheetReason === 'auth-expired' || authStore.isAuthExpired
    ? 'Session Expired — Sign In'
    : 'Sign in to OpenDing Server'}
  mobileTitle={authStore.authSheetReason === 'auth-expired' || authStore.isAuthExpired
    ? 'Re-sign In'
    : 'Sign In'}
  testId="auth-sheet-surface"
  onClose={() => authStore.closeAuthSheet()}
>
  {#await import('../../features/auth/AuthScreen.svelte')}
    <p class="chunk-loading" role="status">Loading sign-in…</p>
  {:then { default: AuthScreen }}
    <AuthScreen
      reason={authStore.authSheetReason}
      {onAuthenticated}
      onContinueOffline={() => {
        toast.show('Continuing offline (local-only)');
      }}
    />
  {/await}
</FloatingSurface>

{#if showFirstRunWelcome}
  {#await import('../../features/auth/FirstRunWelcomeModal.svelte') then { default: FirstRunWelcomeModal }}
    <FirstRunWelcomeModal
      open={true}
      onSignIn={() => {
        authStore.dismissFirstRun();
        openAuthFromEntry('signin');
      }}
      onContinueLocally={() => {
        authStore.dismissFirstRun();
      }}
    />
  {/await}
{/if}

{#snippet failed(error, reset)}
  {@const dismiss = () => dismissFailedOverlays(reset)}
  <FloatingSurface open={true} align="center" label="View recovery" onClose={dismiss}>
    {@render renderFailure(error, reset, dismiss)}
  </FloatingSurface>
{/snippet}
</svelte:boundary>


<Toast />

<style>
  .surface-stack {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .surface-meta {
    font-size: 11.5px;
    color: var(--muted);
  }

  .chunk-loading {
    margin: 12px 0;
    color: var(--muted);
    font-size: 13px;
  }

  .tag-create-form {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 6px;
  }

  .tag-create-form input {
    flex: 1 1 auto;
    min-width: 0;
    min-height: 38px;
    padding: 6px 10px;
    border-radius: 9px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--ink);
  }

  .tag-add-btn {
    min-height: 38px;
    padding: 0 14px;
    border-radius: 9px;
    background: var(--accent);
    color: var(--accent-ink);
    font-size: 13px;
    font-weight: 640;
    flex: none;
  }

  .surface-empty {
    margin: 8px 0;
    font-size: 13px;
    color: var(--muted);
    text-align: center;
  }
</style>
