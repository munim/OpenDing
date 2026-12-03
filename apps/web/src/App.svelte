<script module lang="ts">
  import { wrapEngineWithQuotaMonitor } from './features/pwa';
  import { createEngineClient, type Snapshot } from './lib/engine';
  import { readBootstrapRemoteSyncConfig, syncRuntime } from './lib/sync';

  type EnginePreview = { snapshot: Snapshot; userId: string };

  export function startEngineBoot() {
    const client = syncRuntime.wrapEngine(wrapEngineWithQuotaMonitor(createEngineClient()));
    const bootstrapSync = readBootstrapRemoteSyncConfig();
    let resolvePreview!: (value: EnginePreview | null) => void;
    const preview = new Promise<EnginePreview | null>((resolve) => {
      resolvePreview = resolve;
    });
    const ready = client.init({
      userId: bootstrapSync?.userId || undefined,
      onHydratedSnapshot: (snapshot, userId) => resolvePreview({ snapshot, userId }),
    });
    // Tauri has no IDB preview. Also observe failures before the app mounts.
    void ready.then(() => resolvePreview(null), () => resolvePreview(null));
    return { client, bootstrapSync, preview, ready };
  }
</script>

<script lang="ts">
  import { onMount, tick, untrack, type Snippet } from 'svelte';
  import { clearAllFieldDrafts, setDraftScope } from './lib/drafts';
  import { ChecklistEditor, InlineChecklistPeek } from './features/checklists';
  import MobileBatchDock from './features/mobile-interactions/MobileBatchDock.svelte';
  import MobileQuickEntryHost from './features/mobile-interactions/MobileQuickEntryHost.svelte';
  import MobileSearchSheet, { type MobileSearchCommand } from './features/mobile-interactions/MobileSearchSheet.svelte';
  import MobileSelectBanner from './features/mobile-interactions/MobileSelectBanner.svelte';
  import MobileTaskRow from './features/mobile-interactions/MobileTaskRow.svelte';
  import MobileUpcomingStrip from './features/mobile-interactions/MobileUpcomingStrip.svelte';
  import './features/mobile-interactions/mobile-pickers.css';
  import {
    MobileCompactHeader,
    MobileListsDrawer,
    MobileTabBar,
    MobileTopBar,
    MobileViewOptionsSheet,
    mobileShell,
    readStoredLogMode,
    type MobileAreaItem,
    type MobileProjectItem,
    type MobileTagItem,
    type MobileViewId,
    type SmartListId,
  } from './features/mobile-shell';
  import {
    buildQuickEntryContextForRoute,
    QuickEntry,
    type QuickEntryDefaultDest,
    type QuickEntryHeadingOption,
    type QuickEntryInitialContext,
    type QuickEntryTagOption,
  } from './features/quick-entry';
  import { MarkdownNotes } from './features/notes';
  import { formatBackupFilename, triggerFileDownload } from './features/preferences/download';
  import type { PreferenceCategory } from './features/preferences/settingsCatalog';
  import {
    OfflineStatusBadge,
    pwaStore,
    registerServiceWorker,
    StorageQuotaBanner,
    unregisterServiceWorkers,
    type SwController,
  } from './features/pwa';
  import { Sidebar, type SidebarAuthAccount } from './features/sidebar';
  import { SyncStatusPill } from './features/sync-status';
  import { cleanTagName, countTagUsage } from './features/task-editor/model';
  import type { ChecklistSlotProps, NotesSlotProps } from './features/task-editor/TaskEditorCard.svelte';
  import EditorTaskRow, { type ChecklistPeekSlotProps } from './features/task-editor/TaskRow.svelte';
  import InboxView, { type ProcessedInboxItem } from './features/views/InboxView.svelte';
  import AnytimeView from './features/views/AnytimeView.svelte';
  import TodayView from './features/views/TodayView.svelte';
  import UpcomingView from './features/views/UpcomingView.svelte';
  import {
    computeProjectProgress,
    isTaskInArchivedHeading,
    isTaskInToday,
    isTaskOverdue,
    type CalendarEvent,
    type LogMode,
    type RepeatTemplateEntity,
    type TaskRowContext,
  } from './features/views/model';
  import { routeLabel, viewRouter, type AppRoute, type BuiltInViewKind } from './features/views/router.svelte';
  import { BatchDock, selectionStore } from './features/batch-dock';
  import CommandPalette from './features/command-palette/CommandPalette.svelte';
  import { resolveTaskRoute } from './features/command-palette/search';
  import type { PaletteCommandId } from './features/command-palette/types';
  import {
    buildOrderMapForContext,
    desktopDnd,
    getActiveDragIds,
    prepareTaskDragTransfer,
    resolveOrderContextForRoute,
    sortTasksByOrderContext,
  } from './features/dnd';
  import { authStore } from './features/auth/authStore.svelte';
  import {
    CALENDAR_UPDATED_EVENT,
    fetchCalendarAgendaEvents,
  } from './features/integrations/calendarApi';
  import { sharingStore } from './features/sharing/sharingStore.svelte';
  import { parseInviteTokenFromPath, type ResourceType } from './features/sharing/types';
  import {
    createEmptySnapshot,
    localTodayIso,
    type Area,
    type Project,
    type Task,
    type ViewCounts,
    type ViewSnapshot,
  } from './lib/engine';
  import Icon from './lib/icons/Icon.svelte';
  import type { IconName } from './lib/icons/icons';
  import type { SyncState } from './lib/sync';
  import { canTriggerNewBelowSelection, isDesktopRuntime } from './lib/keyboard/desktop-map';
  import FloatingSurface from './lib/ui/FloatingSurface.svelte';
  import { getSurfaceStackSize } from './lib/ui/surfaceStack';
  import Toast from './lib/ui/Toast.svelte';
  import {
    OVERDUE_STYLE_LABELS,
    OVERDUE_STYLE_SHORT_LABELS,
    overdueStyle,
  } from './lib/ui/overdueStyle.svelte';
  import { theme } from './lib/ui/theme.svelte';
  import { toast } from './lib/ui/toastStore.svelte';
  import { viewport } from './lib/ui/viewport.svelte';
  import { createWorkspaceContext, setWorkspaceContext, type WorkspaceModalKind } from './lib/workspace';
  import { createKeyboardController } from './lib/workspace/keyboardController';
  import type { DeepLinkAddEventPayload } from './lib/workspace/taskMutations';
  import { provideVisibleTaskRows } from './lib/workspace/visibleTaskRows.svelte';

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

  interface Props {
    takeBrowserBoot?: () => ReturnType<typeof startEngineBoot> | undefined;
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
      get editingTaskId() { return editingTaskId; },
      get mobileSelectedIds() { return mobileSelectedIds; },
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
  const selectTaskWhen = async (...args: Parameters<typeof mutations.handleEditorSelectWhen>): Promise<void> => {
    await mutations.handleEditorSelectWhen(...args);
  };
  const moveTask = async (...args: Parameters<typeof mutations.handleEditorMoveTask>): Promise<void> => {
    await mutations.handleEditorMoveTask(...args);
  };
  const visibleTaskRows = provideVisibleTaskRows();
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

  let drawerOpen = $state(false);
  let scrolled = $state(false);
  let fetchedCalendarEvents = $state<CalendarEvent[]>([]);
  let calendarRefreshTick = $state(0);
  const effectiveCalendarEvents = $derived<readonly CalendarEvent[]>(
    fetchedCalendarEvents.length > 0
      ? [...calendarEvents, ...fetchedCalendarEvents]
      : calendarEvents,
  );
  let quotaExportBusy = $state(false);
  let inviteToken = $state<string | null>(
    typeof window !== 'undefined' ? parseInviteTokenFromPath(window.location.pathname) : null,
  );
  let scrollZoneEl = $state<HTMLDivElement | null>(null);
  let workspaceSheetEl = $state<HTMLDivElement | null>(null);
  let mobileHeaderEl = $state<HTMLElement | null>(null);
  let suppressNextFocusSelect = false;

  let editingTaskId = $state<string | null>(null);
  let mobileSwipeWhenTaskId = $state<string | null>(null);
  let mobileFocusedTaskId = $state<string | null>(null);
  let mobileSelectedIds = $state<string[]>([]);
  let projectAddHeadingSignal = $state(0);

  const engineClient = $derived(workspace.engineClient);
  const engineReady = $derived(workspace.engineReady);
  const initialHydrated = $derived(workspace.initialHydrated);
  const engineError = $derived(workspace.engineError);
  const engineCounts = $derived(workspace.engineCounts);
  const activeUserId = $derived(workspace.activeUserId);
  const planByTask = $derived(workspace.planByTask);
  let showBootSkeleton = $state(false);
  let hasBootstrapSyncOverride = $state(false);
  let wiredAuthSyncKey: string | null = null;

  let capturePreset = $state<'inbox' | 'today' | 'evening' | 'someday'>('inbox');

  const {
    allTasks, allPlans, allProjects, allAreas, allTags, allHeadings, allChecklistItems,
    allOrderEntries, allRepeatTemplates, archivedHeadingIds, activeAllTasks, projectById,
    areaById, checklistByTask, reminderByTask, tasksByProject, openCountByProject, tagCountById,
  } = $derived(workspace.snapshot);
  let taskRepeatTemplateMap = $state<Record<string, string>>({});
  let newTagName = $state('');
  function setLogMode(next: LogMode): void {
    logMode = next;
    mobileShell.setLogMode(next);
  }

  let groupTodayByProject = $state(false);
  let logMode = $state<LogMode>(readStoredLogMode());
  let calendarVisible = $state(true);

  $effect(() => {
    mobileShell.setLogMode(logMode);
  });
  let processedInboxItems = $state<ProcessedInboxItem[]>([]);

  const todayIso = $derived(localTodayIso());
  const activeRoute = $derived(viewRouter.current);
  const workspaceViewKey = $derived(
    inviteToken ? `invite:${inviteToken}` : shortcutsHubOpen ? 'shortcuts'
      : initialHydrated && tagManagerOpen ? 'tags' : viewRouter.currentKey,
  );

  const presenceUserId = $derived(authStore.user?.id || activeUserId || null);
  const effectiveSyncState = $derived<SyncState>(
    syncRuntime.status.kind === 'local_only' && authStore.isAuthExpired
      ? {
          kind: 'auth_expired',
          pendingOps: syncRuntime.pendingOps,
          lastSyncedAt: syncRuntime.lastSyncedAt,
          message:
            authStore.error || 'Your session expired. Sign in again to resume syncing.',
        }
      : syncRuntime.status,
  );
  const sidebarAuthAccount = $derived<SidebarAuthAccount>({
    mode:
      syncRuntime.status.kind === 'auth_expired' || authStore.mode === 'auth-expired'
        ? 'auth-expired'
        : authStore.mode,
    email: authStore.user?.email ?? null,
    displayName: authStore.user?.display_name ?? null,
    expired: authStore.mode === 'auth-expired' || syncRuntime.status.kind === 'auth_expired',
  });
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
  const sharedResourceKeys = $derived(sharingStore.getSharedResourceKeys(allProjects));

  let lastAuthenticatedUserId: string | null = null;

  $effect(() => {
    const user = authStore.user;
    const expired = authStore.isAuthExpired;
    lastAuthenticatedUserId = user?.id ?? (expired ? lastAuthenticatedUserId : null);
    // Observe auth, not the workspace or sharing state that this bridge updates.
    untrack(() => {
      void workspace.onAuthUserChanged(lastAuthenticatedUserId).catch(() => {
        // Refresh errors are exposed by the workspace.
      });
      if (user) {
        sharingStore.registerUser({
          id: user.id,
          displayName: user.display_name,
          username: user.username,
          email: user.email,
        });
      }
    });
  });

  $effect(() => {
    setDraftScope(activeUserId || 'local');
  });

  $effect(() => {
    const r = viewRouter.current;
    const isAuthed = authStore.isAuthenticated;
    if (!isAuthed) return;
    untrack(() => {
      if (r.kind === 'project') {
        void sharingStore.loadMembers('project', r.id).catch(() => {});
        const proj = projectById[r.id];
        if (proj?.area_id) {
          void sharingStore.loadMembers('area', proj.area_id).catch(() => {});
        }
      } else if (r.kind === 'area') {
        void sharingStore.loadMembers('area', r.id).catch(() => {});
      }
    });
  });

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

  const orderedTasks = $derived.by(() => {
    const route = activeRoute;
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
    const ctx = resolveOrderContextForRoute(route, activeUserId);
    return sortTasksByOrderContext(allTasks, allOrderEntries, ctx);
  });

  const viewTasks = $derived.by(() => {
    if (!viewport.isMobile || !mobileShell.activeTag) return orderedTasks;
    const tagId = mobileShell.activeTag;
    return orderedTasks.filter((task) => task.tag_ids.includes(tagId));
  });

  const activeViewTasks = $derived(
    archivedHeadingIds.size === 0
      ? viewTasks
      : viewTasks.filter((task) => !isTaskInArchivedHeading(task, archivedHeadingIds)),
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
        openQuickEntryModal(null);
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
    const todayTasks = activeViewTasks.filter((task) =>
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

  const mobileOptionsState = $derived({
    groupByProject: groupTodayByProject,
    logMode,
    selectMode: mobileShell.viewOptions.selectMode,
    calendarVisible,
  });

  const repeatTemplateById = $derived(new Map(allRepeatTemplates.map((t) => [t.id, t])));
  const tagUsageCounts = $derived(countTagUsage(allTasks, allProjects, allAreas));

  function resolveTaskRepeatTemplate(task: Task): RepeatTemplateEntity | undefined {
    const id = task.repeat_occurrence?.template_id ?? taskRepeatTemplateMap[task.id];
    return id ? repeatTemplateById.get(id) : undefined;
  }

  function cancelEditingTask(): void {
    editingTaskId = null;
    mobileShell.setEditingTask(false);
    if (viewport.isMobile) {
      selectionStore.clear();
    }
  }

  function startEditingTask(task: Task): void {
    mobileSwipeWhenTaskId = null;
    mobileFocusedTaskId = null;
    editingTaskId = task.id;
    mobileShell.setEditingTask(true);
  }

  $effect(() => {
    if (editingTaskId) {
      const editedTask = viewTasks.find((task) => task.id === editingTaskId);
      if (!editedTask || (activeRoute.kind !== 'logbook' && editedTask.logged_at !== null)) {
        cancelEditingTask();
      }
    }
    if (mobileFocusedTaskId) {
      const focusedTask = viewTasks.find((task) => task.id === mobileFocusedTaskId);
      if (!focusedTask || (activeRoute.kind !== 'logbook' && focusedTask.logged_at !== null)) {
        mobileFocusedTaskId = null;
      }
    }
  });

  $effect(() => {
    if (typeof document === 'undefined') return;
    if (!viewport.isMobile || (mobileFocusedTaskId === null && !selectionStore.hasSelection)) {
      return;
    }
    const handleOutsideTap = (event: PointerEvent): void => {
      const target = event.target instanceof Element ? event.target : null;
      const row = target?.closest<HTMLElement>('[data-testid="engine-task-row"]');
      const tappedId = row?.dataset.taskId ?? null;
      if (mobileFocusedTaskId !== null && tappedId !== mobileFocusedTaskId) {
        mobileFocusedTaskId = null;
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
      mobileFocusedTaskId = null;
    }
    if (!active && mobileSelectedIds.length > 0) {
      mobileSelectedIds = [];
    }
    return () => {
      document.body.classList.remove('mob-select-mode');
    };
  });

  function toggleMobileSelect(taskId: string): void {
    if (mobileSelectedIds.includes(taskId)) {
      mobileSelectedIds = mobileSelectedIds.filter((id) => id !== taskId);
    } else {
      mobileSelectedIds = [...mobileSelectedIds, taskId];
    }
  }

  function exitMobileSelectMode(): void {
    mobileShell.viewOptions.selectMode = false;
    mobileSelectedIds = [];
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

  function navigateTo(route: AppRoute): void {
    modals.closeAll();
    mobileSwipeWhenTaskId = null;
    mobileFocusedTaskId = null;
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

  function selectMobileView(view: MobileViewId): void {
    if (view.startsWith('project:')) {
      navigateTo({ kind: 'project', id: view.slice('project:'.length) });
      return;
    }
    navigateTo({ kind: view as BuiltInViewKind });
  }

  function refreshSnapshot(): Promise<void> {
    return workspace.refreshSnapshot();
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

  function dismissInviteView(): void {
    inviteToken = null;
    if (typeof window !== 'undefined' && window.location.pathname.startsWith('/invite/')) {
      window.history.replaceState({}, '', '/');
    }
  }

  async function handleInviteAccepted(target: {
    resourceType: ResourceType;
    resourceId: string;
  }): Promise<void> {
    dismissInviteView();
    modals.closeAll();
    if (syncRuntime.remoteConfigured) {
      await syncRuntime.resyncFromSnapshot();
    }
    await refreshSnapshot();
    if (target.resourceType === 'project') {
      navigateTo({ kind: 'project', id: target.resourceId });
    } else {
      navigateTo({ kind: 'area', id: target.resourceId });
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

  function openQuickEntryModal(contextOverride: QuickEntryInitialContext | null = null): void {
    cancelEditingTask();
    modals.openModal({ kind: 'quick-entry', contextOverride });
  }

  function closeQuickEntryModal(): void {
    modals.closeModal('quick-entry');
  }

  async function focusQuickCapture(): Promise<void> {
    openQuickEntryModal(null);
  }

  function formatError(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
  }

  const visibleTaskIds = $derived.by(() => {
    const ids = visibleTaskRows.ids;
    // The default inline editor replaces its row; Trash always renders a row.
    return editingTaskId && !taskRow && activeRoute.kind !== 'trash'
      ? ids.filter((id) => id !== editingTaskId)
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
    suppressNextFocusSelect = true;
    setTimeout(() => {
      suppressNextFocusSelect = false;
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
    editingTaskId = null;
  }

  function invokeTauriCommand<T = unknown>(
    cmd: string,
    args?: Record<string, unknown>,
  ): Promise<T | undefined> {
    if (!isDesktopRuntime()) return Promise.resolve(undefined);
    const internals = (
      window as unknown as {
        __TAURI_INTERNALS__?: {
          invoke?: <R = unknown>(command: string, payload?: Record<string, unknown>) => Promise<R>;
        };
      }
    ).__TAURI_INTERNALS__;
    if (!internals?.invoke) return Promise.resolve(undefined);
    return internals.invoke<T>(cmd, args).catch(() => undefined);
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

  function handleScroll(event: Event): void {
    const el = event.currentTarget as HTMLDivElement | null;
    const top = el?.scrollTop ?? 0;
    scrolled = top > 8;
    mobileShell.headerScrolled = top > 8;
    mobileShell.titleRevealed = top > 36;
  }

  function closeOptions(): void {
    modals.closeModal('options');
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

  function closePreferencesView(): void {
    modals.closeModal('preferences');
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

  // Only watch navigation while the workspace fallback is mounted, so healthy views keep their state.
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

  function reportRenderError(error: unknown): void {
    console.error('OpenDing view failed to render', error);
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

  async function handleEmergencyBackupExport(): Promise<void> {
    if (!engineClient || quotaExportBusy) return;
    quotaExportBusy = true;
    try {
      const [raw, { validateBackupJson }] = await Promise.all([
        engineClient.exportJson(),
        import('./features/preferences/backupValidation'),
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

  function handlePaletteCommand(command: Exclude<PaletteCommandId, 'deep-search'>): void {
    switch (command) {
      case 'quick-entry':
        void focusQuickCapture();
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

  function toggleTagsSurface(trigger: HTMLElement | null = null): void {
    modals.toggleAnchoredModal('tags-surface', trigger);
  }

  function handleCreateTag(event: SubmitEvent): void {
    event.preventDefault();
    void mutations.handleTagManagerCreate({ name: newTagName, parentId: null, shortcutSlot: null }, () => {
      newTagName = '';
    });
  }

  function openAuthFromEntry(tab: 'signin' | 'signup' = 'signin'): void {
    closeOptions();
    drawerOpen = false;
    mobileShell.closeDrawer();
    const reason =
      authStore.mode === 'auth-expired' || syncRuntime.status.kind === 'auth_expired'
        ? 'auth-expired'
        : 'default';
    authStore.openAuthSheet(tab, reason);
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

  let prevSyncStatusKind: SyncState['kind'] = 'local_only';

  $effect(() => {
    const status = syncRuntime.status;
    const enteredAuthExpired =
      status.kind === 'auth_expired' && prevSyncStatusKind !== 'auth_expired';
    prevSyncStatusKind = status.kind;
    if (enteredAuthExpired) {
      const message = status.message;
      untrack(() => {
        if (authStore.mode === 'authenticated') {
          authStore.markSessionExpired(message);
        }
      });
    }
  });

  $effect(() => {
    if (!engineReady || hasBootstrapSyncOverride) return;
    const signedInUser = authStore.isAuthenticated ? authStore.user : null;
    const serverUrl = authStore.serverUrl;
    const isExpired = authStore.isAuthExpired;
    if (signedInUser && serverUrl) {
      const nextKey = `${signedInUser.id}@${serverUrl}`;
      if (wiredAuthSyncKey !== nextKey) {
        wiredAuthSyncKey = nextKey;
        void (async () => {
          if (isDesktopRuntime()) {
            try {
              await invokeTauriCommand('engine_init', {
                configJson: JSON.stringify({ user_id: signedInUser.id }),
              });
            } catch {
              // Proceed with remote sync even if identity re-init fails
            }
          }
          if (wiredAuthSyncKey !== nextKey) return;
          await syncRuntime.configureRemote({
            baseUrl: serverUrl,
            userId: signedInUser.id,
            mergeLocalOnSignIn: true,
          });
        })();
      } else if (syncRuntime.status.kind === 'auth_expired') {
        void syncRuntime.triggerSync();
      }
    } else if (!isExpired && wiredAuthSyncKey !== null) {
      wiredAuthSyncKey = null;
      void syncRuntime.configureRemote(null);
    }
  });

  $effect(() => {
    if (typeof window === 'undefined') return;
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

  type DeepLinkEventPayload =
    | DeepLinkAddEventPayload
    | {
        action: 'show';
        id: string;
      }
    | {
        action: 'search';
        query: string;
      };

  const queuedDeepLinksBeforeReady: DeepLinkEventPayload[] = [];

  async function handleDeepLinkAction(payload: DeepLinkEventPayload): Promise<void> {
    if (!payload || typeof payload !== 'object') return;
    if (!engineReady) {
      queuedDeepLinksBeforeReady.push(payload);
      return;
    }
    if (payload.action === 'search') {
      const q = payload.query?.trim() ?? '';
      if (q) {
        openQuickFindWithSeed(q);
      }
      return;
    }
    if (payload.action === 'show') {
      const targetTask = allTasks.find((t) => t.id === payload.id);
      if (targetTask) {
        handlePaletteSelectTask(targetTask.id);
        return;
      }
      const targetProject = allProjects.find((p) => p.id === payload.id);
      if (targetProject) {
        navigateTo({ kind: 'project', id: targetProject.id });
        return;
      }
      const targetArea = allAreas.find((a) => a.id === payload.id);
      if (targetArea) {
        navigateTo({ kind: 'area', id: targetArea.id });
        return;
      }
      toast.show('Item not found');
      return;
    }
    if (payload.action === 'add') {
      const title = payload.title?.trim() ?? '';
      if (!title) return;
      if (payload.requires_confirmation === false) {
        await mutations.createTaskFromDeepLink(payload);
      } else {
        const listParent = mutations.resolveDeepLinkParent(payload.list);
        let defaultDest: QuickEntryDefaultDest = 'inbox';
        if (listParent && !mutations.isTargetContainerReadOnly(listParent)) {
          if ('project' in listParent) {
            defaultDest = { projectId: listParent.project.project_id };
          } else if ('area' in listParent) {
            defaultDest = { areaId: listParent.area };
          }
        }
        const whenRaw = payload.when?.trim();
        const whenValue =
          whenRaw && whenRaw.toLowerCase() === 'tonight' ? 'evening' : (whenRaw || undefined);
        openQuickEntryModal({
          title,
          notes: payload.notes,
          sourceUrl: payload.source_url,
          defaultDest,
          when: whenValue,
          tags: payload.tags ? [...payload.tags] : undefined,
        });
      }
    }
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
        quickEntryHeadings.some((h) => h.id === headingId && h.project_id === activeRoute.id);
      openQuickEntryModal(buildQuickEntryContextForRoute(activeRoute, {
        todayIso,
        knownTags: quickEntryTags,
        headingId: validHeading ? headingId : undefined,
      }));
    } else {
      openQuickEntryModal(null);
    }
  }

  function activateTagShortcut(slot: number): void {
    const matched = allTags.find((t) => t.shortcut_slot === slot);
    if (!matched) return;
    const activeId = editingTaskId ?? primarySelectedTask?.id ?? null;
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
      get preferencesOpen() { return preferencesOpen; },
      get quickEntryOpen() { return quickEntryOpen; },
      get tagManagerOpen() { return tagManagerOpen; },
      get shortcutsHubOpen() { return shortcutsHubOpen; },
      get hasOpenSurface() { return getSurfaceStackSize() > 0; },
      get editingTaskId() { return editingTaskId; },
      get activeTaskId() { return editingTaskId ?? primarySelectedTask?.id ?? null; },
      get inProject() { return activeRoute.kind === 'project'; },
      get todayIso() { return todayIso; },
    },
    selection: selectionStore,
    visibleTaskIds: () => visibleTaskIds,
    focusTaskRow,
    actions: {
      quickCapture: focusQuickCapture,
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
      editTask: (id) => { editingTaskId = id; },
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

  onMount(() => {
    const detachKeyboard = keyboardController.attach(window);

    const handleDeepLinkDomEvent = (event: Event): void => {
      const detail = (event as CustomEvent<DeepLinkEventPayload>).detail;
      if (detail) {
        void handleDeepLinkAction(detail);
      }
    };
    window.addEventListener('opending:deeplink', handleDeepLinkDomEvent);

    let unlistenTauriDeepLink: (() => void) | null = null;
    let tauriDeepLinkListenReady: Promise<void> = Promise.resolve();
    if (desktopRuntime) {
      void invokeTauriCommand<boolean>('get_window_focus_mode').then((savedFocusMode) => {
        if (!disposed && typeof savedFocusMode === 'boolean') {
          viewRouter.setFocusMode(savedFocusMode);
        }
      });

      const tauriInternals = (
        window as unknown as {
          __TAURI_INTERNALS__?: {
            invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
            transformCallback?: (callback: (payload: unknown) => void, once?: boolean) => number;
          };
        }
      ).__TAURI_INTERNALS__;
      if (tauriInternals?.invoke && tauriInternals?.transformCallback) {
        const callbackId = tauriInternals.transformCallback((rawEvent) => {
          const wrapped = rawEvent as { payload?: DeepLinkEventPayload } | DeepLinkEventPayload;
          const payload =
            wrapped && typeof wrapped === 'object' && 'payload' in wrapped
              ? wrapped.payload
              : (wrapped as DeepLinkEventPayload);
          if (payload) {
            void handleDeepLinkAction(payload);
          }
        });
        tauriDeepLinkListenReady = tauriInternals
          .invoke<number>('plugin:event|listen', {
            event: 'opending:deeplink',
            target: { kind: 'Any' },
            handler: callbackId,
          })
          .then((eventId) => {
            if (disposed) {
              void tauriInternals
                .invoke?.('plugin:event|unlisten', { event: 'opending:deeplink', eventId })
                ?.catch(() => undefined);
            } else {
              unlistenTauriDeepLink = () => {
                void tauriInternals
                  .invoke?.('plugin:event|unlisten', { event: 'opending:deeplink', eventId })
                  ?.catch(() => undefined);
              };
            }
          })
          .catch(() => undefined);
      }
    }

    const handlePopState = (): void => {
      inviteToken = parseInviteTokenFromPath(window.location.pathname);
    };
    window.addEventListener('popstate', handlePopState);
    void authStore.restoreSessionIfPreviouslySignedIn();

    const stopOnlineSync = pwaStore.syncOnlineStatus();
    let swController: SwController | null = null;
    if (import.meta.env.PROD && !isDesktopRuntime()) {
      void registerServiceWorker({
        onOfflineReady: () => {
          pwaStore.markOfflineReady();
        },
        onUpdateReady: (applyUpdate) => {
          pwaStore.markUpdateAvailable(applyUpdate);
          toast.show('Update ready — Reload', {
            duration: 0,
            action: {
              label: 'Reload',
              onClick: () => pwaStore.applyUpdate(),
            },
          });
        },
      }).then((controller) => {
        if (disposed) {
          controller?.dispose();
        } else {
          swController = controller;
        }
      });
    } else if (import.meta.env.DEV) {
      void unregisterServiceWorkers();
    }

    let disposed = false;
    const unsubscribeScopeRevoked = syncRuntime.onScopeRevoked(
      ({ resourceType, resourceId, evictedProjectIds }) => {
        const current = viewRouter.current;
        const viewingRevoked =
          (current.kind === 'project' && evictedProjectIds.includes(current.id)) ||
          (resourceType === 'area' && current.kind === 'area' && current.id === resourceId);
        if (viewingRevoked) {
          navigateTo({ kind: 'today' });
          toast.show('Access to this shared list was removed');
        }
      },
    );
    const { client, bootstrapSync, preview, ready } = takeBrowserBoot?.() ?? startEngineBoot();
    hasBootstrapSyncOverride = bootstrapSync !== null;
    const skeletonTimer = window.setTimeout(() => {
      showBootSkeleton = !initialHydrated && !engineError;
    }, 120);

    void (async () => {
      try {
        await Promise.all([
          ready,
          preview.then((value) => {
            if (disposed || !value) return;
            workspace.hydratePreview(value.snapshot, value.userId);
            window.clearTimeout(skeletonTimer);
          }),
        ]);
        if (disposed) {
          // The sync wrapper may have opened its outbox after the initial close.
          await client.close();
          return;
        }
        await workspace.onEngineReady(client);
        if (disposed) return;
        if (desktopRuntime && !disposed) {
          await tauriDeepLinkListenReady;
          while (!disposed) {
            const pending = await invokeTauriCommand<DeepLinkEventPayload | null>(
              'take_pending_deep_link',
            );
            if (!pending) break;
            await handleDeepLinkAction(pending);
          }
        }
        while (!disposed && queuedDeepLinksBeforeReady.length > 0) {
          const queued = queuedDeepLinksBeforeReady.shift();
          if (queued) {
            await handleDeepLinkAction(queued);
          }
        }
        if (bootstrapSync && !disposed) {
          void syncRuntime.configureRemote(bootstrapSync);
        }
      } catch (err) {
        if (!disposed) workspace.setEngineError(err);
      } finally {
        window.clearTimeout(skeletonTimer);
      }
    })();

    return () => {
      disposed = true;
      window.clearTimeout(skeletonTimer);
      window.removeEventListener('opending:deeplink', handleDeepLinkDomEvent);
      unlistenTauriDeepLink?.();
      window.removeEventListener('popstate', handlePopState);
      stopOnlineSync();
      swController?.dispose();
      detachKeyboard();
      unsubscribeScopeRevoked();
      workspace.detachEngine();
      modals.closeAll();
      void client.close();
    };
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

{#snippet loadingWorkspaceView()}
  <p class="chunk-loading" role="status">Loading view…</p>
{/snippet}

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

{#snippet loadingSurface(label: string, close: () => void, anchor: HTMLElement | null = null)}
  <FloatingSurface open={true} {anchor} align={anchor ? 'end' : 'center'} {label} onClose={close}>
    <div class="surface-stack">
      <p class="chunk-loading" role="status">Loading…</p>
      <button type="button" class="surface-action-row" onclick={close}>Cancel</button>
    </div>
  </FloatingSurface>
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

{#snippet defaultChecklistSlot(slot: ChecklistSlotProps)}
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
{/snippet}

{#snippet defaultNotesSlot(slot: NotesSlotProps)}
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
{/snippet}

{#snippet defaultTaskRow(ctx: TaskRowContext)}
  {@const taskSharing = sharingStore.getTaskSharingState(ctx.task, allProjects, activeUserId)}
  {@const assigneeLabel = taskSharing.isShared
    ? sharingStore.resolveAssigneeLabel(ctx.task.assignee_id, taskSharing.members)
    : null}
  {@const completedByLabel = taskSharing.isShared && ctx.task.completed_by
    ? sharingStore.resolveDisplayName(ctx.task.completed_by)
    : null}
  {#if editingTaskId === ctx.task.id && ctx.task.trashed_at === null}
    {@const capturedTaskId = ctx.task.id}
    <svelte:boundary failed={failedTaskEditor} onerror={reportRenderError}>
    {#await import('./features/task-editor/TaskEditorCard.svelte')}
      {@render loadingTaskEditor()}
    {:then { default: TaskEditorCard }}
    <TaskEditorCard
      task={ctx.task}
      plan={ctx.plan}
      {todayIso}
      allTags={allTags}
      projects={allProjects}
      areas={allAreas}
      headings={allHeadings}
      checklistItems={checklistByTask[ctx.task.id] ?? []}
      reminder={reminderByTask.get(ctx.task.id)}
      repeatTemplate={resolveTaskRepeatTemplate(ctx.task)}
      isShared={taskSharing.isShared}
      readOnly={taskSharing.readOnly}
      draftScope={activeUserId || 'local'}
      shareMembers={taskSharing.members}
      editingNotice={syncRuntime.presence.formatEditingNotice('task', capturedTaskId, presenceUserId)}
      onBeginEditing={(id, field) => syncRuntime.presence.beginEditing('task', id, field)}
      onEndEditing={(id) => syncRuntime.presence.endEditing('task', id)}
      onSelectAssignee={mutations.handleEditorSelectAssignee}
      onSaveContent={mutations.handleSaveTaskContent}
      onToggleComplete={mutations.handleToggleComplete}
      onSelectWhen={selectTaskWhen}
      onClearWhen={mutations.handleEditorClearWhen}
      onSelectDeadline={mutations.handleEditorSelectDeadline}
      onMoveTask={moveTask}
      onCreateProjectAndMove={mutations.handleEditorCreateProjectAndMove}
      onToggleTag={mutations.handleEditorToggleTag}
      onCreateAndAttachTag={mutations.handleEditorCreateAndAttachTag}
      onCreateAndAttachTags={mutations.handleEditorCreateAndAttachTags}
      onSetEffort={mutations.handleEditorSetEffort}
      onSetReminder={mutations.handleEditorSetReminder}
      onSaveRepeat={mutations.handleEditorSaveRepeat}
      onPauseRepeat={mutations.handleEditorPauseRepeat}
      onStopRepeat={mutations.handleEditorStopRepeat}
      onDuplicate={mutations.handleEditorDuplicate}
      onConvertToProject={mutations.handleEditorConvertToProject}
      onToggleCancel={mutations.handleEditorToggleCancel}
      onTrash={mutations.handleEditorTrash}
      onUndo={mutations.handleUndo}
      onClose={() => {
        if (editingTaskId === ctx.task.id) {
          cancelEditingTask();
        }
      }}
      notesSlot={notesSlot ?? defaultNotesSlot}
      checklistSlot={checklistSlot ?? defaultChecklistSlot}
    />
    {/await}
    </svelte:boundary>
  {:else}
    <EditorTaskRow
      context={ctx}
      {todayIso}
      allTags={allTags}
      projects={allProjects}
      areas={allAreas}
      headings={allHeadings}
      checklistItems={checklistByTask[ctx.task.id] ?? []}
      reminder={reminderByTask.get(ctx.task.id)}
      repeatTemplate={resolveTaskRepeatTemplate(ctx.task)}
      isShared={taskSharing.isShared}
      readOnly={taskSharing.readOnly}
      {assigneeLabel}
      {completedByLabel}
      isSelected={selectionStore.isSelected(ctx.task.id)}
      expandOnSelectedClick={viewport.isMobile}
      onSelect={(id, source) => {
        if (suppressNextFocusSelect) return;
        if (source === 'focus' && selectionStore.count > 1 && selectionStore.isSelected(id)) return;
        selectionStore.selectOnly(id);
      }}
      onExpand={(id) => {
        selectionStore.selectOnly(id);
        editingTaskId = id;
      }}
      onToggleComplete={(id) => void mutations.handleToggleComplete(id)}
      onMoveToEvening={mutations.handleMoveToEvening}
      onMoveToDaytime={mutations.handleMoveToDaytime}
      onScheduleInboxTask={mutations.handleInboxSchedule}
      onRestoreTask={mutations.handleRestoreTask}
      onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
      onOpenProject={(id) => navigateTo({ kind: 'project', id })}
      onOpenArea={(id) => navigateTo({ kind: 'area', id })}
      onNavigateRow={keyboardController.navigateRow}
      onQuickFind={() => toggleQuickFind()}
      onDragTaskStart={(id, e) => prepareTaskDragTransfer(id, selectionStore.ids, e)}
      checklistPeek={checklistPeek ?? defaultChecklistPeek}
    />
  {/if}
{/snippet}

{#snippet mobileTaskRow(ctx: TaskRowContext)}
  {#if sharingStore.getTaskSharingState(ctx.task, allProjects, activeUserId).isShared}
    {@render defaultTaskRow(ctx)}
  {:else if editingTaskId === ctx.task.id && ctx.task.trashed_at === null}
    {@const capturedTaskId = ctx.task.id}
    <svelte:boundary failed={failedTaskEditor} onerror={reportRenderError}>
    {#await import('./features/mobile-interactions/MobileTaskEditor.svelte')}
      {@render loadingTaskEditor()}
    {:then { default: MobileTaskEditor }}
    <MobileTaskEditor
      task={ctx.task}
      plan={ctx.plan}
      {todayIso}
      {allTags}
      projects={allProjects}
      areas={allAreas}
      headings={allHeadings}
      checklistItems={checklistByTask[ctx.task.id] ?? []}
      reminder={reminderByTask.get(ctx.task.id)}
      repeatTemplate={resolveTaskRepeatTemplate(ctx.task)}
      draftScope={activeUserId || 'local'}
      editingNotice={syncRuntime.presence.formatEditingNotice('task', capturedTaskId, presenceUserId)}
      onBeginEditing={(id, field) => syncRuntime.presence.beginEditing('task', id, field)}
      onEndEditing={(id) => syncRuntime.presence.endEditing('task', id)}
      onSaveContent={mutations.handleSaveTaskContent}
      onToggleComplete={mutations.handleToggleComplete}
      onSelectWhen={selectTaskWhen}
      onClearWhen={mutations.handleEditorClearWhen}
      onSelectDeadline={mutations.handleEditorSelectDeadline}
      onMoveTask={moveTask}
      onCreateProjectAndMove={mutations.handleEditorCreateProjectAndMove}
      onToggleTag={mutations.handleEditorToggleTag}
      onCreateAndAttachTag={mutations.handleEditorCreateAndAttachTag}
      onSetEffort={mutations.handleEditorSetEffort}
      onSetReminder={mutations.handleEditorSetReminder}
      onSaveRepeat={mutations.handleEditorSaveRepeat}
      onPauseRepeat={mutations.handleEditorPauseRepeat}
      onStopRepeat={mutations.handleEditorStopRepeat}
      onDuplicate={mutations.handleEditorDuplicate}
      onConvertToProject={mutations.handleEditorConvertToProject}
      onToggleCancel={mutations.handleEditorToggleCancel}
      onTrash={mutations.handleEditorTrash}
      onClose={cancelEditingTask}
      notesSlot={notesSlot ?? defaultNotesSlot}
      checklistSlot={checklistSlot ?? defaultChecklistSlot}
    />
    {/await}
    </svelte:boundary>
  {:else}
    <MobileTaskRow
      context={ctx}
      {todayIso}
      {allTags}
      projects={allProjects}
      areas={allAreas}
      headings={allHeadings}
      checklistItems={checklistByTask[ctx.task.id] ?? []}
      reminder={reminderByTask.get(ctx.task.id)}
      repeatTemplate={resolveTaskRepeatTemplate(ctx.task)}
      selectMode={mobileShell.viewOptions.selectMode}
      isSelected={mobileSelectedIds.includes(ctx.task.id)}
      isFocused={!mobileShell.viewOptions.selectMode && mobileFocusedTaskId === ctx.task.id}
      swipeWhenOpen={mobileSwipeWhenTaskId === ctx.task.id}
      onFocusTask={(id) => {
        mobileFocusedTaskId = id;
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
      onToggleSwipeWhen={(id) => (mobileSwipeWhenTaskId = id)}
      onTouchDrop={mutations.handleMobileTouchDrop}
      onRestoreTask={mutations.handleRestoreTask}
      onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
      onOpenProject={(id) => navigateTo({ kind: 'project', id })}
      onOpenArea={(id) => navigateTo({ kind: 'area', id })}
      checklistPeek={checklistPeek ?? defaultChecklistPeek}
    />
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
        <SyncStatusPill
          syncState={effectiveSyncState}
          pendingOps={syncRuntime.pendingOps}
          lastSyncedAt={syncRuntime.lastSyncedAt}
          transport={syncRuntime.transport}
          rejectedOps={syncRuntime.rejectedOps}
          remoteConfigured={syncRuntime.remoteConfigured}
          onSyncNow={() => syncRuntime.triggerSync()}
          onClearRejected={() => syncRuntime.clearRejectedOps()}
          onSignIn={(tab) => openAuthFromEntry(tab)}
        />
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

        <svelte:boundary onerror={reportRenderError}>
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

        {#if inviteToken}
          {#await import('./features/sharing/InviteAcceptView.svelte')}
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
          {#await import('./features/command-palette/ShortcutsHub.svelte')}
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
          {#await import('./features/task-editor/TagManagerView.svelte')}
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
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            {todayIso}
            userId={activeUserId || undefined}
            processedItems={processedInboxItems}
            onToggleComplete={(id) => void mutations.handleToggleComplete(id)}
            onScheduleTask={mutations.handleInboxSchedule}
            onDismissProcessed={() => (processedInboxItems = [])}
            onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
            onOpenProject={(id) => navigateTo({ kind: 'project', id })}
            onOpenArea={(id) => navigateTo({ kind: 'area', id })}
            taskRow={taskRow ?? (viewport.isMobile ? mobileTaskRow : defaultTaskRow)}
          />
        {:else if activeRoute.kind === 'today'}
          <TodayView
            tasks={activeViewTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            {todayIso}
            userId={activeUserId || undefined}
            overdueStyle={overdueStyle.style}
            bind:groupByProject={groupTodayByProject}
            bind:logMode
            bind:calendarVisible
            calendarEvents={effectiveCalendarEvents}
            onToggleComplete={(id) => void mutations.handleToggleComplete(id)}
            onMoveToEvening={mutations.handleMoveToEvening}
            onMoveToDaytime={mutations.handleMoveToDaytime}
            onCreateEveningTask={mutations.handleCreateEveningTask}
            onLogCompleted={mutations.handleLogCompleted}
            onRescheduleCarriedOver={mutations.handleRescheduleCarriedOver}
            onDropDaytime={(ids) => void mutations.handleDropDaytime(ids)}
            onDropEvening={(ids) => void mutations.handleDropEvening(ids)}
            onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
            onOpenProject={(id) => navigateTo({ kind: 'project', id })}
            onOpenArea={(id) => navigateTo({ kind: 'area', id })}
            {calendarSlot}
            taskRow={taskRow ?? (viewport.isMobile ? mobileTaskRow : defaultTaskRow)}
          />
        {:else if activeRoute.kind === 'upcoming'}
          <UpcomingView
            tasks={activeViewTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            repeatTemplates={allRepeatTemplates}
            calendarEvents={effectiveCalendarEvents}
            {calendarVisible}
            {todayIso}
            userId={activeUserId || undefined}
            onToggleComplete={(id) => void mutations.handleToggleComplete(id)}
            onPlanOnDate={mutations.handlePlanOnDate}
            onDropOnDate={(dateIso, ids) => void mutations.handleDropOnDate(dateIso, ids)}
            onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
            onOpenProject={(id) => navigateTo({ kind: 'project', id })}
            onOpenArea={(id) => navigateTo({ kind: 'area', id })}
            taskRow={taskRow ?? (viewport.isMobile ? mobileTaskRow : defaultTaskRow)}
          />
        {:else if activeRoute.kind === 'anytime'}
          <AnytimeView
            tasks={activeViewTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            {todayIso}
            userId={activeUserId || undefined}
            onToggleComplete={(id) => void mutations.handleToggleComplete(id)}
            onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
            onOpenProject={(id) => navigateTo({ kind: 'project', id })}
            onOpenArea={(id) => navigateTo({ kind: 'area', id })}
            taskRow={taskRow ?? (viewport.isMobile ? mobileTaskRow : defaultTaskRow)}
          />
        {:else if activeRoute.kind === 'someday'}
          {#await import('./features/views/SomedayView.svelte')}
            {@render loadingWorkspaceView()}
          {:then { default: SomedayView }}
          <SomedayView
            tasks={activeViewTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            {todayIso}
            userId={activeUserId || undefined}
            onToggleComplete={(id) => void mutations.handleToggleComplete(id)}
            onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
            onOpenProject={(id) => navigateTo({ kind: 'project', id })}
            onOpenArea={(id) => navigateTo({ kind: 'area', id })}
            taskRow={taskRow ?? (viewport.isMobile ? mobileTaskRow : defaultTaskRow)}
          />
          {/await}
        {:else if activeRoute.kind === 'logbook'}
          {#await import('./features/views/LogbookView.svelte')}
            {@render loadingWorkspaceView()}
          {:then { default: LogbookView }}
          <LogbookView
            tasks={viewTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            userId={activeUserId || undefined}
            onToggleComplete={(id) => void mutations.handleToggleComplete(id)}
            onLogCompleted={mutations.handleLogCompleted}
            onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
            onOpenProject={(id) => navigateTo({ kind: 'project', id })}
            onOpenArea={(id) => navigateTo({ kind: 'area', id })}
            taskRow={taskRow ?? (viewport.isMobile ? mobileTaskRow : defaultTaskRow)}
          />
          {/await}
        {:else if activeRoute.kind === 'trash'}
          {#await import('./features/views/TrashView.svelte')}
            {@render loadingWorkspaceView()}
          {:then { default: TrashView }}
          <TrashView
            tasks={viewTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            headings={allHeadings}
            userId={activeUserId || undefined}
            isHeadingReadOnly={(heading) =>
              mutations.isTargetContainerReadOnly({
                project: { project_id: heading.project_id, heading_id: null },
              })}
            isTaskReadOnly={(task) => mutations.isTaskReadOnly(task.id)}
            onRestoreTask={mutations.handleRestoreTask}
            onRestoreHeading={mutations.handleRestoreHeading}
            onEmptyTrash={mutations.handleEmptyTrash}
            onOpenProject={(id) => navigateTo({ kind: 'project', id })}
            onOpenArea={(id) => navigateTo({ kind: 'area', id })}
            taskRow={taskRow ?? (viewport.isMobile ? mobileTaskRow : defaultTaskRow)}
          />
          {/await}
        {:else if activeRoute.kind === 'project'}
          {@const activeProj = projectById[activeRoute.id]}
          {@const activeProjId = activeProj?.id ?? null}
          {#await import('./features/projects/ProjectView.svelte')}
            {@render loadingWorkspaceView()}
          {:then { default: ProjectView }}
          <ProjectView
            project={activeProj}
            tasks={viewTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            headings={allHeadings}
            checklistItems={allChecklistItems}
            orderEntries={allOrderEntries}
            {todayIso}
            {logMode}
            userId={activeUserId || undefined}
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
            onToggleComplete={(id) => void mutations.handleToggleComplete(id)}
            onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
            onOpenProject={(id) => navigateTo({ kind: 'project', id })}
            onOpenArea={(id) => navigateTo({ kind: 'area', id })}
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
            taskRow={taskRow ?? (viewport.isMobile ? mobileTaskRow : defaultTaskRow)}
          />
          {/await}
        {:else if activeRoute.kind === 'area'}
          {@const activeAreaObj = areaById[activeRoute.id]}
          {#await import('./features/projects/AreaView.svelte')}
            {@render loadingWorkspaceView()}
          {:then { default: AreaView }}
          <AreaView
            area={activeAreaObj}
            tasks={activeViewTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            checklistItems={allChecklistItems}
            orderEntries={allOrderEntries}
            {todayIso}
            userId={activeUserId || undefined}
            {engineClient}
            onMutated={refreshSnapshot}
            onToggleComplete={(id) => void mutations.handleToggleComplete(id)}
            onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
            onOpenProject={(id) => navigateTo({ kind: 'project', id })}
            onOpenArea={(id) => navigateTo({ kind: 'area', id })}
            isShared={activeAreaObj ? sharingStore.isShared('area', activeAreaObj.id) : false}
            memberCount={activeAreaObj ? sharingStore.getMemberCount('area', activeAreaObj.id) : 0}
            shareRole={activeAreaObj
              ? sharingStore.getUserRole('area', activeAreaObj.id, activeUserId)
              : null}
            onOpenShare={!viewport.isMobile && activeAreaObj
              ? (anchor) => openShareForArea(activeAreaObj, anchor)
              : undefined}
            taskRow={taskRow ?? (viewport.isMobile ? mobileTaskRow : defaultTaskRow)}
          />
          {/await}
        {:else}
          {#await import('./features/views/SpecialViews.svelte')}
            {@render loadingWorkspaceView()}
          {:then { default: SpecialViews }}
          <SpecialViews
            route={activeRoute}
            tasks={viewTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            headings={allHeadings}
            repeatTemplates={allRepeatTemplates}
            {todayIso}
            userId={activeUserId || undefined}
            canGoBack={viewRouter.canGoBack}
            onBack={() => {
              cancelEditingTask();
              viewRouter.back();
            }}
            onToggleComplete={(id) => void mutations.handleToggleComplete(id)}
            onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
            onOpenProject={(id) => navigateTo({ kind: 'project', id })}
            onOpenArea={(id) => navigateTo({ kind: 'area', id })}
            taskRow={taskRow ?? (viewport.isMobile ? mobileTaskRow : defaultTaskRow)}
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
        onNewTask={() => openQuickEntryModal(null)}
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
          onQuickAdd: focusQuickCapture,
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
          onQuickEntry={() => openQuickEntryModal(null)}
          onOpenLists={() => mobileShell.toggleDrawer()}
        />
      {/if}
    {/if}
  </main>
</div>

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
  >
    {#snippet syncStatus()}
      <SyncStatusPill
        variant="row"
        syncState={effectiveSyncState}
        pendingOps={syncRuntime.pendingOps}
        lastSyncedAt={syncRuntime.lastSyncedAt}
        transport={syncRuntime.transport}
        rejectedOps={syncRuntime.rejectedOps}
        remoteConfigured={syncRuntime.remoteConfigured}
        onSyncNow={() => syncRuntime.triggerSync()}
        onClearRejected={() => syncRuntime.clearRejectedOps()}
        onSignIn={(tab) => openAuthFromEntry(tab)}
      />
    {/snippet}
  </MobileViewOptionsSheet>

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
  {#await import('./features/sharing/ShareSheet.svelte')}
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
  {#await import('./features/preferences/PreferencesView.svelte')}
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
  {#await import('./features/auth/AuthScreen.svelte')}
    <p class="chunk-loading" role="status">Loading sign-in…</p>
  {:then { default: AuthScreen }}
    <AuthScreen
      reason={authStore.authSheetReason}
      onAuthenticated={(user) => {
        const wasExpired = syncRuntime.status.kind === 'auth_expired';
        toast.show(
          wasExpired
            ? `Signed in as ${user.display_name} — resuming sync`
            : `Signed in as ${user.display_name}`,
        );
        if (
          !hasBootstrapSyncOverride &&
          syncRuntime.remoteConfigured &&
          wiredAuthSyncKey === `${user.id}@${authStore.serverUrl}`
        ) {
          void syncRuntime.triggerSync();
        }
        void refreshSnapshot();
      }}
      onContinueOffline={() => {
        toast.show('Continuing offline (local-only)');
      }}
    />
  {/await}
</FloatingSurface>

{#if showFirstRunWelcome}
  {#await import('./features/auth/FirstRunWelcomeModal.svelte') then { default: FirstRunWelcomeModal }}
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

  .surface-stack {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .surface-meta {
    font-size: 11.5px;
    color: var(--muted);
  }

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
