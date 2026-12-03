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
  import { clearAllFieldDrafts, createScopedSaveQueue, setDraftScope } from './lib/drafts';
  import {
    ChecklistEditor,
    extractChecklistItems,
    InlineChecklistPeek,
    sortChecklistItems,
    type ChecklistItemEntity,
  } from './features/checklists';
  import type { DragDropTarget } from './features/mobile-interactions/gestures';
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
    type MobileProjectAction,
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
  import { dispatchCompleteProject } from './features/projects/actions';
  import {
    OfflineStatusBadge,
    pwaStore,
    registerServiceWorker,
    StorageQuotaBanner,
    unregisterServiceWorkers,
    type SwController,
  } from './features/pwa';
  import { Sidebar, type SidebarAuthAccount, type SidebarDropTarget } from './features/sidebar';
  import { SyncStatusPill } from './features/sync-status';
  import {
    buildRepeatCadence,
    cleanTagName,
    countTagUsage,
    extractReminders,
    getLocalTimezone,
    indexRemindersByTask,
    type ExtendedDomainAction,
    type ReminderEntity,
    type RepeatCadencePreset,
    type RepeatModeOption,
  } from './features/task-editor/model';
  import type { ChecklistSlotProps, NotesSlotProps } from './features/task-editor/TaskEditorCard.svelte';
  import EditorTaskRow, { type ChecklistPeekSlotProps } from './features/task-editor/TaskRow.svelte';
  import { TaskUndoStack, type UndoEntry } from './features/task-editor/undo';
  import InboxView, { type ProcessedInboxItem } from './features/views/InboxView.svelte';
  import AnytimeView from './features/views/AnytimeView.svelte';
  import TodayView from './features/views/TodayView.svelte';
  import UpcomingView from './features/views/UpcomingView.svelte';
  import {
    buildArchivedHeadingIdSet,
    buildPlanMap,
    computeProjectProgress,
    computeTaskOverdueState,
    extractHeadings,
    extractRepeatTemplates,
    extractTags,
    getTaskHeadingId,
    getTaskProjectId,
    isTaskClosed,
    isTaskEvening,
    isTaskInArchivedHeading,
    isTaskInToday,
    isTaskOpen,
    isTaskOverdue,
    offsetIsoDate,
    type CalendarEvent,
    type HeadingEntity,
    type LogMode,
    type RepeatTemplateEntity,
    type TagEntity,
    type TaskRowContext,
  } from './features/views/model';
  import { routeLabel, viewRouter, type AppRoute, type BuiltInViewKind } from './features/views/router.svelte';
  import {
    BatchDock,
    executeBatchComplete,
    executeBatchDuplicate,
    executeBatchEvening,
    executeBatchMove,
    executeBatchTrash,
    executeBatchWhen,
    selectionStore,
  } from './features/batch-dock';
  import CommandPalette from './features/command-palette/CommandPalette.svelte';
  import { resolveTaskRoute } from './features/command-palette/search';
  import { shouldTriggerTypeToSearch } from './features/command-palette/typeToSearch';
  import type { PaletteCommandId } from './features/command-palette/types';
  import {
    buildOrderMapForContext,
    computeReorderInversePositions,
    computeReorderPositions,
    desktopDnd,
    getActiveDragIds,
    prepareTaskDragTransfer,
    resolveOrderContextForRoute,
    sortTasksByOrderContext,
    type HeadingDropPayload,
    type RowReorderPayload,
    type TodayDropZone,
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
    type DomainAction,
    type EngineClient,
    type OrderEntry,
    type PlanningBucket,
    type ProcessingState,
    type Project,
    type Task,
    type TaskParent,
    type UserTaskPlan,
    type ViewCounts,
    type ViewSnapshot,
  } from './lib/engine';
  import Icon from './lib/icons/Icon.svelte';
  import type { IconName } from './lib/icons/icons';
  import type { SyncState } from './lib/sync';
  import {
    canTriggerNewBelowSelection,
    createDesktopKeyAdapter,
    isDesktopRuntime,
  } from './lib/keyboard/desktop-map';
  import { createKeyboardRouter } from './lib/keyboard/router';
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

  let drawerOpen = $state(false);
  let scrolled = $state(false);
  let quickFindInitialQuery = $state('');

  let quickFindOpen = $state(false);
  let quickEntryOpen = $state(false);
  let quickEntryContextOverride = $state<QuickEntryInitialContext | null>(null);
  let optionsOpen = $state(false);
  let nestedThemeOpen = $state(false);
  let scheduleOpen = $state(false);
  let tagsSurfaceOpen = $state(false);
  let tagManagerOpen = $state(false);
  let shortcutsHubOpen = $state(false);
  let preferencesOpen = $state(false);
  let preferencesInitialCategory = $state<PreferenceCategory>('general');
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
  let shareSheetOpen = $state(false);
  let shareSheetAnchor = $state<HTMLElement | null>(null);
  let shareSheetTarget = $state<{
    resourceType: ResourceType;
    resourceId: string;
    resourceName: string;
    parentAreaId: string | null;
  } | null>(null);

  let optionsAnchor = $state<HTMLElement | null>(null);
  let nestedThemeAnchor = $state<HTMLElement | null>(null);
  let scheduleAnchor = $state<HTMLElement | null>(null);
  let tagsAnchor = $state<HTMLElement | null>(null);
  let scrollZoneEl = $state<HTMLDivElement | null>(null);
  let workspaceSheetEl = $state<HTMLDivElement | null>(null);
  let mobileHeaderEl = $state<HTMLElement | null>(null);
  let suppressNextFocusSelect = false;

  let editingTaskId = $state<string | null>(null);
  let mobileSwipeWhenTaskId = $state<string | null>(null);
  let mobileFocusedTaskId = $state<string | null>(null);
  let mobileSelectedIds = $state<string[]>([]);
  let projectAddHeadingSignal = $state(0);

  let engineClient = $state<EngineClient | null>(null);
  let engineReady = $state(false);
  let initialHydrated = $state(false);
  let showBootSkeleton = $state(false);
  let snapshotUserId = '';
  let snapshotGeneration = 0;
  let engineError = $state<string | null>(null);
  let engineUserId = $state('');
  let hasBootstrapSyncOverride = $state(false);
  let wiredAuthSyncKey: string | null = null;

  let captureBusy = $state(false);
  let capturePreset = $state<'inbox' | 'today' | 'evening' | 'someday'>('inbox');

  let allTasks = $state<Task[]>([]);
  let allPlans = $state<UserTaskPlan[]>([]);
  let allProjects = $state<Project[]>([]);
  let allAreas = $state<Area[]>([]);
  let allTags = $state<TagEntity[]>([]);
  let allHeadings = $state<HeadingEntity[]>([]);
  let allChecklistItems = $state<ChecklistItemEntity[]>([]);
  let allOrderEntries = $state<OrderEntry[]>([]);
  let allReminders = $state<ReminderEntity[]>([]);
  let allRepeatTemplates = $state<RepeatTemplateEntity[]>([]);
  let taskRepeatTemplateMap = $state<Record<string, string>>({});
  let newTagName = $state('');
  const undoStack = new TaskUndoStack();
  let undoVersion = $state(0);
  const canUndo = $derived(undoVersion >= 0 && undoStack.canUndo);

  function bumpUndo(): void {
    undoVersion += 1;
  }
  let engineCounts = $state<ViewCounts>({
    inbox: 0,
    today: 0,
    upcoming: 0,
    anytime: 0,
    someday: 0,
    logbook: 0,
    trash: 0,
  });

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

  const projectById = $derived(
    Object.fromEntries(allProjects.map((p) => [p.id, p])) as Record<string, Project>,
  );
  const areaById = $derived(
    Object.fromEntries(allAreas.map((a) => [a.id, a])) as Record<string, Area>,
  );
  let lastAuthenticatedUserId = $state<string | null>(null);

  $effect(() => {
    if (authStore.user) {
      lastAuthenticatedUserId = authStore.user.id;
    } else if (authStore.isLocalOnly) {
      lastAuthenticatedUserId = null;
    }
  });

  const activeUserId = $derived(
    authStore.user?.id ||
      (authStore.isAuthExpired ? lastAuthenticatedUserId : null) ||
      engineUserId,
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
      !quickEntryOpen &&
      !shortcutsHubOpen &&
      !tagManagerOpen &&
      allTasks.length === 0 &&
      allProjects.length === 0 &&
      allAreas.length === 0,
  );
  const planByTask = $derived(buildPlanMap(allPlans, activeUserId || undefined));
  const sharedResourceKeys = $derived(sharingStore.getSharedResourceKeys(allProjects));

  const activeRouteReadOnly = $derived.by(() => {
    const r = viewRouter.current;
    if (r.kind === 'project') {
      const proj = projectById[r.id];
      return sharingStore.getUserRole('project', r.id, activeUserId, proj?.area_id ?? null) === 'viewer';
    }
    if (r.kind === 'area') {
      return sharingStore.getUserRole('area', r.id, activeUserId) === 'viewer';
    }
    return false;
  });

  function getCurrentActorId(): string {
    return authStore.user?.id || engineClient?.getUserId() || engineUserId;
  }

  const VIEWER_LOCK_TOAST = 'Read-only (Viewer) — shared items cannot be modified';

  function isTaskReadOnly(taskId: string): boolean {
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return false;
    return sharingStore.getTaskSharingState(task, allProjects, activeUserId).readOnly;
  }

  function isTargetContainerReadOnly(parent: TaskParent | null): boolean {
    if (!parent) return false;
    if ('project' in parent) {
      const proj = projectById[parent.project.project_id];
      return (
        sharingStore.getUserRole(
          'project',
          parent.project.project_id,
          activeUserId,
          proj?.area_id ?? null,
        ) === 'viewer'
      );
    }
    return sharingStore.getUserRole('area', parent.area, activeUserId) === 'viewer';
  }

  function blockReadOnlyTask(taskId: string): boolean {
    if (!isTaskReadOnly(taskId)) return false;
    toast.show(VIEWER_LOCK_TOAST);
    return true;
  }

  function blockReadOnlyRoute(): boolean {
    if (!activeRouteReadOnly) return false;
    toast.show(VIEWER_LOCK_TOAST);
    return true;
  }

  function filterEditableTaskIds(ids: readonly string[]): string[] {
    const editable = ids.filter((id) => !isTaskReadOnly(id));
    if (editable.length < ids.length) {
      toast.show(VIEWER_LOCK_TOAST);
    }
    return editable;
  }

  $effect(() => {
    const u = authStore.user;
    if (u) {
      untrack(() => {
        sharingStore.registerUser({
          id: u.id,
          displayName: u.display_name,
          username: u.username,
          email: u.email,
        });
      });
    }
  });

  $effect(() => {
    setDraftScope(activeUserId || 'local');
  });

  $effect(() => {
    const uid = activeUserId;
    if (engineReady && uid !== snapshotUserId) {
      untrack(() => void refreshSnapshot());
    }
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

  const archivedHeadingIds = $derived(buildArchivedHeadingIdSet(allHeadings));

  const visibleTrashedHeadingsCount = $derived(
    allHeadings.filter((h) => h.trashed_at != null && projectById[h.project_id] !== undefined)
      .length,
  );

  const navCounts = $derived<ViewCounts>({
    ...engineCounts,
    trash: engineCounts.trash + visibleTrashedHeadingsCount,
  });

  const activeAllTasks = $derived(
    archivedHeadingIds.size === 0
      ? allTasks
      : allTasks.filter((task) => !isTaskInArchivedHeading(task, archivedHeadingIds)),
  );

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
        const openCount = activeAllTasks.filter(
          (t) =>
            !t.trashed_at &&
            !t.logged_at &&
            !isTaskClosed(t) &&
            getTaskProjectId(t) === project.id,
        ).length;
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
          progress: computeProjectProgress(project.id, allTasks, archivedHeadingIds).ratio,
          areaId: project.area_id,
          when,
          deadline: project.deadline,
          notes: project.notes,
          completed: project.lifecycle.status === 'completed' || project.logged_at !== null,
          openCount,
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
      count: allTasks.filter((t) => !t.trashed_at && t.tag_ids.includes(tag.id)).length,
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
      (p) => !isTargetContainerReadOnly({ project: { project_id: p.id, heading_id: null } }),
    ),
  );

  const quickEntryWritableProjectIds = $derived(
    new Set(quickEntryWritableProjects.map((p) => p.id)),
  );

  const quickEntryWritableAreas = $derived(
    allAreas.filter((a) => !isTargetContainerReadOnly({ area: a.id })),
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
    if (activeRoute.kind !== 'project' || activeRouteReadOnly) return undefined;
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
    const route = activeRouteReadOnly ? ({ kind: 'inbox' } as const) : activeRoute;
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
        const unlogged = activeAllTasks
          .filter((t) => !t.trashed_at && !t.logged_at && t.lifecycle.status !== 'open')
          .map((t) => t.id);
        if (unlogged.length > 0) {
          void handleLogCompleted(unlogged);
        } else {
          toast.show('No completed items to log');
        }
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

  const checklistByTask = $derived.by(() => {
    const grouped: Record<string, ChecklistItemEntity[]> = {};
    const seenIds: Record<string, true> = {};
    for (const item of allChecklistItems) {
      if (seenIds[item.task_id]) continue;
      seenIds[item.task_id] = true;
      grouped[item.task_id] = sortChecklistItems(
        item.task_id,
        allChecklistItems,
        allOrderEntries,
      );
    }
    return grouped;
  });
  const reminderByTask = $derived(indexRemindersByTask(allReminders));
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

  async function handleMobileCompleteAndLog(taskId: string): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const wasOpen = task.lifecycle.status === 'open';
    try {
      if (wasOpen) {
        await engineClient.dispatch({
          type: 'complete_task',
          task_id: taskId,
          completed_by: getCurrentActorId(),
        });
      }
      await engineClient.dispatch({
        type: 'log_completed',
        task_ids: [taskId],
        project_ids: [],
      });
      if (activeRoute.kind !== 'logbook') {
        if (editingTaskId === taskId) {
          cancelEditingTask();
        }
        if (selectionStore.isSelected(taskId)) {
          selectionStore.toggle(taskId);
        }
      }
      let undoEntry: UndoEntry | undefined;
      if (wasOpen) {
        undoEntry = {
          label: `complete "${task.title}"`,
          inverseActions: [{ type: 'reopen_task', task_id: taskId }],
        };
        undoStack.push(undoEntry);
        bumpUndo();
      }
      await refreshSnapshot();
      toast.show(
        `Completed & logged "${task.title}"`,
        undoEntry
          ? {
              action: {
                label: 'Undo',
                onClick: () => {
                  void handleUndoEntry(undoEntry);
                },
              },
            }
          : undefined,
      );
    } catch (err) {
      toast.show(`Complete & log failed: ${formatError(err)}`);
    }
  }

  async function handleMobileSwipeSchedule(
    taskId: string,
    planning: PlanningBucket,
    evening: boolean,
    label?: string,
  ): Promise<void> {
    const task = allTasks.find((t) => t.id === taskId);
    await handleEditorSelectWhen(taskId, planning, evening);
    if (task) {
      toast.show(`Scheduled "${task.title}"${label ? ` for ${label}` : ''}`);
    }
  }

  async function handleMobileTouchDrop(taskId: string, target: DragDropTarget): Promise<void> {
    if (!target || !engineClient || !engineReady) return;
    if (target.kind === 'evening') {
      await handleMoveToEvening(taskId);
      return;
    }
    if (target.kind === 'daytime') {
      await handleDropDaytime([taskId]);
      return;
    }
    if (target.kind === 'date') {
      await handleDropOnDate(target.dateIso, [taskId]);
      toast.show(`Scheduled for ${target.dateIso}`);
      return;
    }
    if (target.kind === 'heading') {
      await handleDropHeading({ draggedIds: [taskId], headingId: target.headingId });
      return;
    }
    if (target.kind === 'row') {
      if (target.taskId === taskId) return;
      const targetPlan = planByTask.get(target.taskId);
      const targetZone: TodayDropZone =
        activeRoute.kind === 'today'
          ? targetPlan?.evening_intent
            ? 'evening'
            : overdueStyle.style === 'section' && isDaytimeCarriedOverTask(target.taskId)
              ? 'carried_over'
              : 'daytime'
          : null;

      if (targetZone === 'carried_over' && !isDaytimeCarriedOverTask(taskId)) {
        return;
      }

      const escapedTargetId =
        typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
          ? CSS.escape(target.taskId)
          : target.taskId;
      const targetRowEl = document.querySelector<HTMLElement>(
        `[data-testid="engine-task-row"][data-task-id="${escapedTargetId}"]`,
      );
      const siblingScope = targetRowEl?.closest('ul.spine-list') ?? document;
      const renderedIds = Array.from(
        siblingScope.querySelectorAll<HTMLElement>('[data-testid="engine-task-row"][data-task-id]'),
      )
        .map((el) => el.dataset.taskId)
        .filter((id): id is string => Boolean(id));
      const orderedIds = renderedIds.includes(target.taskId)
        ? renderedIds
        : viewTasks.map((t) => t.id);

      const wasCarriedOverToToday =
        targetZone === 'daytime' && isDaytimeCarriedOverTask(taskId);

      await handleReorderRow({
        draggedIds: [taskId],
        targetTaskId: target.taskId,
        edge: target.position === 'before' ? 'above' : 'below',
        orderedIds,
        targetZone,
      });
      if (!wasCarriedOverToToday) {
        toast.show('Reordered task');
      }
    }
  }

  async function handleMobileBatchWhen(planning: PlanningBucket, evening: boolean): Promise<void> {
    if (!engineClient || !engineReady || mobileSelectedIds.length === 0) return;
    const ids = [...mobileSelectedIds];
    try {
      for (const taskId of ids) {
        const task = allTasks.find((t) => t.id === taskId);
        if (!task) continue;
        if (task.processing === 'inbox') {
          await engineClient.dispatch({
            type: 'move_task',
            task_id: taskId,
            parent: task.parent,
            processing: 'processed',
          });
        }
        await engineClient.dispatch({
          type: 'assign_personal_plan',
          user_id: getCurrentActorId(),
          task_id: taskId,
          planning,
          evening_intent: evening,
          today_order: 'unchanged',
        });
      }
      await refreshSnapshot();
      exitMobileSelectMode();
      toast.show(`Scheduled ${ids.length} ${ids.length === 1 ? 'task' : 'tasks'}`);
    } catch (err) {
      toast.show(`Batch schedule failed: ${formatError(err)}`);
    }
  }

  async function handleMobileBatchEvening(): Promise<void> {
    const ids = [...mobileSelectedIds];
    if (ids.length === 0) return;
    await moveTasksToTodaySlot(ids, true);
    exitMobileSelectMode();
  }

  async function handleMobileBatchMove(
    parent: TaskParent | null,
    processing: ProcessingState,
  ): Promise<void> {
    if (!engineClient || !engineReady || mobileSelectedIds.length === 0) return;
    if (isTargetContainerReadOnly(parent)) {
      toast.show(VIEWER_LOCK_TOAST);
      return;
    }
    const ids = filterEditableTaskIds(mobileSelectedIds);
    if (ids.length === 0) return;
    try {
      for (const taskId of ids) {
        await engineClient.dispatch({
          type: 'move_task',
          task_id: taskId,
          parent,
          processing,
        });
      }
      await refreshSnapshot();
      exitMobileSelectMode();
      toast.show(`Moved ${ids.length} ${ids.length === 1 ? 'task' : 'tasks'}`);
    } catch (err) {
      toast.show(`Batch move failed: ${formatError(err)}`);
    }
  }

  async function handleMobileBatchCreateProjectAndMove(projectTitle: string): Promise<void> {
    if (!engineClient || !engineReady || mobileSelectedIds.length === 0) return;
    const ids = filterEditableTaskIds(mobileSelectedIds);
    if (ids.length === 0) return;
    const cleanTitle = projectTitle.trim();
    if (!cleanTitle) return;
    const projectId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_project',
        project_id: projectId,
        title: cleanTitle,
        notes: '',
        area_id: null,
        planning: 'active',
        deadline: null,
        tag_ids: [],
      });
      await handleMobileBatchMove(
        { project: { project_id: projectId, heading_id: null } },
        'processed',
      );
    } catch (err) {
      toast.show(`Create & move failed: ${formatError(err)}`);
    }
  }

  async function handleMobileBatchComplete(): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || mobileSelectedIds.length === 0) return;
    const ids = filterEditableTaskIds(mobileSelectedIds);
    if (ids.length === 0) return;
    try {
      const result = await executeBatchComplete(ctx, ids, logMode);
      if (result.affectedCount === 0) return;
      const undoEntry = undoStack.peek();
      bumpUndo();
      await refreshSnapshot();
      exitMobileSelectMode();
      const verb = result.completed ? 'Completed' : 'Reopened';
      toast.show(
        `${verb} ${result.affectedCount} ${result.affectedCount === 1 ? 'task' : 'tasks'}`,
        undoEntry
          ? {
              action: {
                label: 'Undo',
                onClick: () => {
                  void handleUndoEntry(undoEntry);
                },
              },
            }
          : undefined,
      );
    } catch (err) {
      toast.show(`Batch complete failed: ${formatError(err)}`);
    }
  }

  async function handleMobileBatchTrash(): Promise<void> {
    if (!engineClient || !engineReady || mobileSelectedIds.length === 0) return;
    const ids = filterEditableTaskIds(mobileSelectedIds);
    if (ids.length === 0) return;
    try {
      for (const taskId of ids) {
        await engineClient.dispatch({ type: 'trash_task', task_id: taskId });
      }
      await refreshSnapshot();
      exitMobileSelectMode();
      toast.show(`Moved ${ids.length} ${ids.length === 1 ? 'task' : 'tasks'} to Trash`);
    } catch (err) {
      toast.show(`Batch trash failed: ${formatError(err)}`);
    }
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
    tagManagerOpen = false;
    shortcutsHubOpen = false;
    preferencesOpen = false;
    quickEntryOpen = false;
    quickEntryContextOverride = null;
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

  function applySnapshot(full: Snapshot): void {
    allTasks = [...full.tasks].sort(
      (a, b) => a.created_at - b.created_at || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0),
    );
    allPlans = full.user_task_plans;
    allProjects = full.projects;
    allAreas = full.areas;
    allTags = extractTags(full.tags);
    allHeadings = extractHeadings(full.headings);
    allChecklistItems = extractChecklistItems(full.checklist_items);
    allOrderEntries = full.order_entries ?? [];
    allReminders = extractReminders(full.reminders);
    allRepeatTemplates = extractRepeatTemplates(full.repeat_templates);
  }

  async function updateSnapshot(client: EngineClient, countsOnly = false): Promise<void> {
    const generation = ++snapshotGeneration;
    const uid = activeUserId;
    const [viewSnap, exportedJson] = await Promise.all([
      client.queryView({ view: 'all', today: todayIso, user_id: uid || undefined }),
      countsOnly ? null : client.exportJson(),
    ]);
    // A newer refresh (or teardown) supersedes both halves of this read.
    if (generation !== snapshotGeneration) return;
    if (exportedJson !== null) applySnapshot(JSON.parse(exportedJson) as Snapshot);
    engineCounts = viewSnap.counts;
    snapshotUserId = uid;
    bumpUndo();
  }

  async function refreshSnapshot(): Promise<void> {
    if (engineClient && engineReady) await updateSnapshot(engineClient);
  }

  function openShareForProject(project: Project, anchor: HTMLElement | null): void {
    shareSheetTarget = {
      resourceType: 'project',
      resourceId: project.id,
      resourceName: project.title,
      parentAreaId: project.area_id,
    };
    shareSheetAnchor = anchor;
    shareSheetOpen = true;
  }

  function openShareForArea(area: Area, anchor: HTMLElement | null): void {
    shareSheetTarget = {
      resourceType: 'area',
      resourceId: area.id,
      resourceName: area.name,
      parentAreaId: null,
    };
    shareSheetAnchor = anchor;
    shareSheetOpen = true;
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
    preferencesOpen = false;
    quickEntryOpen = false;
    quickEntryContextOverride = null;
    shortcutsHubOpen = false;
    tagManagerOpen = false;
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

  async function handleEditorSelectAssignee(
    taskId: string,
    assigneeId: string | null,
  ): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const prev = allTasks.find((t) => t.id === taskId);
    if (!prev || prev.assignee_id === assigneeId) return;
    try {
      await engineClient.dispatch({
        type: 'update_task_content',
        task_id: taskId,
        title: null,
        notes: null,
        assignee_id: assigneeId ? { set: assigneeId } : 'clear',
        source_url: 'unchanged',
      });
      await refreshSnapshot();
      const label = assigneeId ? sharingStore.resolveAssigneeLabel(assigneeId) : null;
      toast.show(label ? `Assigned to ${label}` : 'Cleared assignee');
    } catch (err) {
      toast.show(`Assignee update failed: ${formatError(err)}`);
    }
  }

  function openQuickEntryModal(contextOverride: QuickEntryInitialContext | null = null): void {
    cancelEditingTask();
    quickFindOpen = false;
    optionsOpen = false;
    nestedThemeOpen = false;
    scheduleOpen = false;
    tagsSurfaceOpen = false;
    quickEntryContextOverride = contextOverride;
    if (viewport.isMobile) {
      mobileShell.quickEntryOpen = true;
      return;
    }
    quickEntryOpen = true;
  }

  function closeQuickEntryModal(): void {
    quickEntryOpen = false;
    quickEntryContextOverride = null;
  }

  async function focusQuickCapture(): Promise<void> {
    openQuickEntryModal(null);
  }

  async function handleToggleComplete(taskId: string): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const isCompleted = task.lifecycle.status === 'completed';
    const actorId = getCurrentActorId();
    try {
      const inverseActions: ExtendedDomainAction[] = [];
      if (isCompleted) {
        await engineClient.dispatch({ type: 'reopen_task', task_id: taskId });
        inverseActions.push({
          type: 'complete_task',
          task_id: taskId,
          completed_by: task.completed_by ?? actorId,
        });
        if (task.logged_at !== null) {
          inverseActions.push({
            type: 'log_completed',
            task_ids: [taskId],
            project_ids: [],
          });
        }
      } else {
        await engineClient.dispatch({
          type: 'complete_task',
          task_id: taskId,
          completed_by: actorId,
        });
        if (logMode === 'immediate') {
          await engineClient.dispatch({
            type: 'log_completed',
            task_ids: [taskId],
            project_ids: [],
          });
          if (activeRoute.kind !== 'logbook') {
            if (editingTaskId === taskId) {
              cancelEditingTask();
            }
            if (selectionStore.isSelected(taskId)) {
              selectionStore.toggle(taskId);
            }
          }
        }
        inverseActions.push({ type: 'reopen_task', task_id: taskId });
      }
      const undoEntry: UndoEntry = {
        label: isCompleted ? `reopen "${task.title}"` : `complete "${task.title}"`,
        inverseActions,
      };
      undoStack.push(undoEntry);
      bumpUndo();
      await refreshSnapshot();
      toast.show(isCompleted ? `Reopened "${task.title}"` : `Completed "${task.title}"`, {
        action: {
          label: 'Undo',
          onClick: () => {
            void handleUndoEntry(undoEntry);
          },
        },
      });
    } catch (err) {
      toast.show(`Update failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  function formatError(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
  }

  const projectSaveQueue = createScopedSaveQueue();

  function canEditProject(projectId: string): boolean {
    const targetProject = projectById[projectId];
    if (!targetProject) return false;
    return (
      sharingStore.getUserRole('project', projectId, activeUserId, targetProject.area_id) !==
      'viewer'
    );
  }

  async function executeSaveProjectContent(
    projectId: string,
    patch: { title?: string; notes?: string },
  ): Promise<boolean> {
    if (!engineClient || !engineReady) return false;
    const targetProject = projectById[projectId];
    if (!targetProject) return false;
    if (!canEditProject(projectId)) {
      toast.show(VIEWER_LOCK_TOAST);
      return false;
    }
    const nextTitle =
      patch.title !== undefined && patch.title !== targetProject.title ? patch.title : null;
    const nextNotes =
      patch.notes !== undefined && patch.notes !== targetProject.notes ? patch.notes : null;
    if (nextTitle === null && nextNotes === null) return true;
    try {
      await engineClient.dispatch({
        type: 'update_project',
        project_id: projectId,
        title: nextTitle,
        notes: nextNotes,
        area_id: 'unchanged',
        planning: null,
        deadline: 'unchanged',
        evening_intent: null,
      });
      await refreshSnapshot();
      return true;
    } catch (err) {
      toast.show(
        nextTitle !== null
          ? `Rename failed: ${formatError(err)}`
          : `Notes save failed: ${formatError(err)}`,
      );
      throw err;
    }
  }

  function handleSaveProjectTitle(
    projectId: string,
    title: string,
    originScope?: string,
  ): Promise<boolean> {
    return projectSaveQueue.enqueue(
      projectId,
      () => executeSaveProjectContent(projectId, { title }),
      originScope,
    );
  }

  function handleSaveProjectNotes(
    projectId: string,
    notes: string,
    originScope?: string,
  ): Promise<boolean> {
    return projectSaveQueue.enqueue(
      projectId,
      () => executeSaveProjectContent(projectId, { notes }),
      originScope,
    );
  }

  function handleProjectNotesChange(
    notes: string,
    projectId?: string,
    originScope?: string,
  ): Promise<boolean> {
    const targetId = projectId ?? (activeRoute.kind === 'project' ? activeRoute.id : null);
    if (!targetId) return Promise.resolve(false);
    return handleSaveProjectNotes(targetId, notes, originScope);
  }

  function requestProjectAddHeading(): void {
    if (!engineClient || !engineReady || activeRoute.kind !== 'project' || blockReadOnlyRoute()) return;
    projectAddHeadingSignal += 1;
  }

  async function handleMobileProjectAction(action: MobileProjectAction): Promise<void> {
    if (!engineClient || !engineReady || activeRoute.kind !== 'project' || blockReadOnlyRoute()) return;
    const project = projectById[activeRoute.id];
    if (!project) return;
    try {
      if (action === 'add-heading') {
        requestProjectAddHeading();
      } else if (action === 'park-someday') {
        const nextPlanning: PlanningBucket =
          project.planning === 'someday' ? 'active' : 'someday';
        await engineClient.dispatch({
          type: 'update_project',
          project_id: project.id,
          title: null,
          notes: null,
          area_id: 'unchanged',
          planning: nextPlanning,
          deadline: 'unchanged',
          evening_intent: null,
        });
        await refreshSnapshot();
        toast.show(
          nextPlanning === 'someday'
            ? `Parked "${project.title}" in Someday`
            : `Activated "${project.title}"`,
        );
      } else if (action === 'duplicate') {
        const copyId = crypto.randomUUID();
        await engineClient.dispatch({
          type: 'create_project',
          project_id: copyId,
          title: `${project.title} (Copy)`,
          notes: project.notes,
          area_id: project.area_id,
          planning: project.planning,
          deadline: project.deadline,
          tag_ids: [...project.tag_ids],
        });
        await refreshSnapshot();
        toast.show(`Duplicated "${project.title}"`);
      } else if (action === 'complete-project') {
        const { dispatched, previousSnapshotJson } = await dispatchCompleteProject(
          engineClient,
          project.id,
          logMode,
        );
        if (dispatched) {
          await refreshSnapshot();
          toast.show(
            `Completed "${project.title}"`,
            previousSnapshotJson
              ? {
                  duration: 6000,
                  action: {
                    label: 'Undo',
                    onClick: () => {
                      if (!engineClient) return;
                      void engineClient
                        .importJson(previousSnapshotJson)
                        .then(() => refreshSnapshot());
                    },
                  },
                }
              : undefined,
          );
        }
      } else if (action === 'trash-project') {
        navigateTo({ kind: 'today' });
        toast.show(`Moved "${project.title}" to Trash`);
      }
    } catch (err) {
      toast.show(`Action failed: ${formatError(err)}`);
    }
  }

  async function handleInboxSchedule(
    taskId: string,
    planning: PlanningBucket,
    evening: boolean,
    label?: string,
  ): Promise<void> {
    if (!engineClient || !engineReady) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    try {
      await engineClient.dispatch({
        type: 'move_task',
        task_id: taskId,
        parent: task.parent,
        processing: 'processed',
      });
      await engineClient.dispatch({
        type: 'assign_personal_plan',
        user_id: getCurrentActorId(),
        task_id: taskId,
        planning,
        evening_intent: evening,
        today_order: 'unchanged',
      });
      processedInboxItems = [
        ...processedInboxItems,
        { id: task.id, title: task.title, destination: label },
      ];
      await refreshSnapshot();
      toast.show(`Scheduled "${task.title}"${label ? ` for ${label}` : ''}`);
    } catch (err) {
      toast.show(`Schedule failed: ${formatError(err)}`);
    }
  }

  function getBatchContext() {
    if (!engineClient || !engineReady) return null;
    return {
      client: engineClient,
      undoStack,
      tasks: allTasks,
      planByTask,
      userId: getCurrentActorId(),
      logMode,
    };
  }

  async function moveTasksToTodaySlot(taskIds: string[], evening: boolean): Promise<void> {
    const ctx = getBatchContext();
    const resolvedIds = taskIds.length > 0 ? taskIds : [...getActiveDragIds()];
    if (!ctx || resolvedIds.length === 0) return;

    try {
      const result = await executeBatchEvening(ctx, resolvedIds, todayIso, evening);
      if (result.affectedCount === 0) return;
      bumpUndo();
      await refreshSnapshot();
      const targetLabel = evening ? 'This Evening' : 'Daytime';
      if (result.affectedCount === 1) {
        const single = allTasks.find((t) => t.id === resolvedIds[0]);
        toast.show(
          single ? `Moved "${single.title}" to ${targetLabel}` : `Moved 1 item to ${targetLabel}`,
        );
      } else {
        toast.show(`Moved ${result.affectedCount} items to ${targetLabel}`);
      }
    } catch (err) {
      toast.show(`Move failed: ${formatError(err)}`);
    }
  }

  async function handleMoveToEvening(taskId: string): Promise<void> {
    await moveTasksToTodaySlot([taskId], true);
  }

  async function handleMoveToDaytime(taskId: string): Promise<void> {
    await moveTasksToTodaySlot([taskId], false);
  }

  function isDaytimeCarriedOverTask(taskId: string): boolean {
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return false;
    const plan = planByTask.get(taskId);
    if (isTaskEvening(task, plan, todayIso)) return false;
    return computeTaskOverdueState(task, plan, todayIso).carriedOver !== null;
  }

  function canDropOnRow(payload: {
    draggedIds: readonly string[];
    targetTaskId: string;
    targetZone: TodayDropZone;
  }): boolean {
    if (payload.targetZone === 'carried_over') {
      if (payload.draggedIds.length === 0) return false;
      return payload.draggedIds.every((id) => isDaytimeCarriedOverTask(id));
    }
    return true;
  }

  async function handleRescheduleCarriedOver(
    taskIds: string[],
    planning: PlanningBucket,
    targetLabel: string,
  ): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || taskIds.length === 0) return;
    const editableIds = filterEditableTaskIds(taskIds);
    if (editableIds.length === 0) return;
    const noun = editableIds.length === 1 ? 'task' : 'tasks';
    const verb = planning === 'active' || planning === 'someday' ? 'move' : 'reschedule';
    try {
      const result = await executeBatchWhen(
        ctx,
        editableIds,
        planning,
        false,
        `${verb} ${editableIds.length} ${noun} to ${targetLabel}`,
      );
      if (result.affectedCount === 0) return;
      bumpUndo();
      await refreshSnapshot();
      const count = result.affectedCount;
      const countLabel = count === 1 ? '1 task' : `${count} tasks`;
      if (planning === 'active') {
        toast.show(`Moved ${countLabel} to Anytime`);
      } else if (planning === 'someday') {
        toast.show(`Moved ${countLabel} to Someday`);
      } else {
        toast.show(`Rescheduled ${countLabel} to ${targetLabel}`);
      }
    } catch (err) {
      toast.show(`Reschedule failed: ${formatError(err)}`);
    }
  }

  async function handleDropDaytime(taskIds: string[]): Promise<void> {
    const resolvedIds = taskIds.length > 0 ? taskIds : [...getActiveDragIds()];
    if (resolvedIds.length === 0) return;
    const hasCarriedOver = resolvedIds.some((id) => isDaytimeCarriedOverTask(id));
    if (hasCarriedOver) {
      await handleRescheduleCarriedOver(resolvedIds, { scheduled: todayIso }, 'Today');
      return;
    }
    await moveTasksToTodaySlot(resolvedIds, false);
  }

  async function handleCreateEveningTask(title: string): Promise<boolean> {
    if (!engineClient || !engineReady) return false;
    const taskId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_task',
        task_id: taskId,
        title,
        notes: '',
        processing: 'processed',
        parent: null,
        deadline: null,
        effort_minutes: null,
        assignee_id: null,
        source_url: null,
        tag_ids: [],
      });
      await engineClient.dispatch({
        type: 'assign_personal_plan',
        user_id: getCurrentActorId(),
        task_id: taskId,
        planning: { scheduled: todayIso },
        evening_intent: true,
        today_order: 'unchanged',
      });
      await refreshSnapshot();
      toast.show(`Added "${title}" to This Evening`);
      return true;
    } catch (err) {
      toast.show(`Save failed: ${formatError(err)}`);
      return false;
    }
  }

  async function handlePlanOnDate(dateIso: string, title: string): Promise<void> {
    if (!engineClient || !engineReady) return;
    const taskId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_task',
        task_id: taskId,
        title,
        notes: '',
        processing: 'processed',
        parent: null,
        deadline: null,
        effort_minutes: null,
        assignee_id: null,
        source_url: null,
        tag_ids: [],
      });
      await engineClient.dispatch({
        type: 'assign_personal_plan',
        user_id: getCurrentActorId(),
        task_id: taskId,
        planning: { scheduled: dateIso },
        evening_intent: false,
        today_order: 'unchanged',
      });
      await refreshSnapshot();
      toast.show(`Planned "${title}" for ${dateIso}`);
    } catch (err) {
      toast.show(`Plan failed: ${formatError(err)}`);
    }
  }

  async function handleLogCompleted(taskIds: string[]): Promise<void> {
    if (!engineClient || !engineReady || taskIds.length === 0) return;
    try {
      await engineClient.dispatch({
        type: 'log_completed',
        task_ids: taskIds,
        project_ids: [],
      });
      await refreshSnapshot();
      toast.show(`Logged ${taskIds.length} ${taskIds.length === 1 ? 'item' : 'items'} to Logbook`);
    } catch (err) {
      toast.show(`Log failed: ${formatError(err)}`);
    }
  }

  async function handleRestoreTask(taskId: string): Promise<void> {
    if (!engineClient || !engineReady) return;
    if (blockReadOnlyTask(taskId)) return;
    try {
      await engineClient.dispatch({ type: 'restore_task', task_id: taskId });
      await refreshSnapshot();
      toast.show('Restored from Trash');
    } catch (err) {
      toast.show(`Restore failed: ${formatError(err)}`);
    }
  }

  async function handleRestoreHeading(headingId: string): Promise<void> {
    if (!engineClient || !engineReady) return;
    const heading = allHeadings.find((h) => h.id === headingId);
    if (
      heading &&
      isTargetContainerReadOnly({
        project: { project_id: heading.project_id, heading_id: null },
      })
    ) {
      toast.show(VIEWER_LOCK_TOAST);
      return;
    }
    const beforeOpenUnderHeading = new Set(
      allTasks
        .filter((t) => isTaskOpen(t) && getTaskHeadingId(t) === headingId)
        .map((t) => t.id),
    );
    try {
      await engineClient.dispatch({ type: 'restore_heading', heading_id: headingId });
      await refreshSnapshot();
      const restoredLinkedOpen = allTasks.some(
        (t) =>
          isTaskOpen(t) &&
          getTaskHeadingId(t) === headingId &&
          !beforeOpenUnderHeading.has(t.id),
      );
      const undoEntry: UndoEntry = {
        label: heading ? `restore heading "${heading.title}"` : 'restore heading',
        inverseActions: [
          {
            type: 'trash_heading',
            heading_id: headingId,
            trash_open_tasks: restoredLinkedOpen,
          },
        ],
      };
      handlePushUndo(undoEntry);
      toast.show(
        heading ? `Restored heading "${heading.title}"` : 'Restored heading from Trash',
        {
          duration: 5000,
          action: {
            label: 'Undo',
            onClick: () => void handleUndoEntry(undoEntry),
          },
        },
      );
    } catch (err) {
      toast.show(`Restore failed: ${formatError(err)}`);
    }
  }

  async function handleEmptyTrash(taskIds: string[], headingIds: string[] = []): Promise<void> {
    if (!engineClient || !engineReady) return;
    if (taskIds.length + headingIds.length === 0) return;
    const editableTaskIds = taskIds.filter((id) => !isTaskReadOnly(id));
    const editableHeadingIds = headingIds.filter((id) => {
      const heading = allHeadings.find((h) => h.id === id);
      return (
        !heading ||
        !isTargetContainerReadOnly({
          project: { project_id: heading.project_id, heading_id: null },
        })
      );
    });
    const total = editableTaskIds.length + editableHeadingIds.length;
    if (total === 0) {
      toast.show(VIEWER_LOCK_TOAST);
      return;
    }
    let anyPurged = false;
    let refreshed = false;
    try {
      for (const id of editableTaskIds) {
        await engineClient.dispatch(
          { type: 'purge_trashed', target: { task: id } },
          { capabilities: { allow_permanent_purge: true } },
        );
        anyPurged = true;
      }
      for (const id of editableHeadingIds) {
        await engineClient.dispatch(
          { type: 'purge_trashed', target: { heading: id } },
          { capabilities: { allow_permanent_purge: true } },
        );
        anyPurged = true;
      }
      await refreshSnapshot();
      refreshed = true;
      toast.show(`Emptied ${total} ${total === 1 ? 'item' : 'items'} from Trash`);
    } catch (err) {
      toast.show(`Empty Trash failed: ${formatError(err)}`);
    } finally {
      if (anyPurged && !refreshed) {
        try {
          await refreshSnapshot();
        } catch {
          // Ignore secondary refresh error after partial purge failure.
        }
      }
    }
  }

  async function handleCreateProject(payload: {
    title: string;
    areaId: string | null;
  }): Promise<void> {
    if (!engineClient || !engineReady) return;
    const projectId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_project',
        project_id: projectId,
        title: payload.title,
        notes: '',
        area_id: payload.areaId,
        planning: 'active',
        deadline: null,
        tag_ids: [],
      });
      await refreshSnapshot();
      cancelEditingTask();
      viewRouter.openProject(projectId);
      toast.show(`Created project "${payload.title}"`);
    } catch (err) {
      toast.show(`Create project failed: ${formatError(err)}`);
    }
  }

  async function handleCreateArea(payload: { name: string }): Promise<void> {
    if (!engineClient || !engineReady) return;
    const areaId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_area',
        area_id: areaId,
        name: payload.name,
        tag_ids: [],
      });
      await refreshSnapshot();
      cancelEditingTask();
      viewRouter.openArea(areaId);
      toast.show(`Created area "${payload.name}"`);
    } catch (err) {
      toast.show(`Create area failed: ${formatError(err)}`);
    }
  }

  async function dispatchAction(action: ExtendedDomainAction): Promise<void> {
    if (!engineClient || !engineReady) return;
    await engineClient.dispatch(action as DomainAction);
  }

  function handlePushUndo(entry: UndoEntry): void {
    undoStack.push(entry);
    bumpUndo();
  }

  async function handleUndo(): Promise<void> {
    if (!engineClient || !engineReady || !undoStack.canUndo) return;
    try {
      const label = await undoStack.undo(engineClient);
      bumpUndo();
      await refreshSnapshot();
      if (label) {
        toast.show(`Undid ${label}`);
      }
    } catch (err) {
      toast.show(`Undo failed: ${formatError(err)}`);
    }
  }

  async function handleUndoEntry(entry: UndoEntry): Promise<void> {
    if (!engineClient || !engineReady) return;
    try {
      const label = await undoStack.undoEntry(engineClient, entry);
      bumpUndo();
      if (label) {
        await refreshSnapshot();
        toast.show(`Undid ${label}`);
      }
    } catch (err) {
      toast.show(`Undo failed: ${formatError(err)}`);
    }
  }

  const taskSaveQueue = createScopedSaveQueue();

  async function executeSaveTaskContent(
    taskId: string,
    patch: { title?: string; notes?: string },
  ): Promise<boolean> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return false;
    const prev = allTasks.find((t) => t.id === taskId);
    if (!prev) return false;
    const nextTitle =
      patch.title !== undefined && patch.title !== prev.title ? patch.title : null;
    const nextNotes =
      patch.notes !== undefined && patch.notes !== prev.notes ? patch.notes : null;
    if (nextTitle === null && nextNotes === null) return true;
    try {
      await engineClient.dispatch({
        type: 'update_task_content',
        task_id: taskId,
        title: nextTitle,
        notes: nextNotes,
        assignee_id: 'unchanged',
        source_url: 'unchanged',
      });
      undoStack.push({
        label: 'edit task',
        inverseActions: [
          {
            type: 'update_task_content',
            task_id: taskId,
            title: nextTitle !== null ? prev.title : null,
            notes: nextNotes !== null ? prev.notes : null,
            assignee_id: 'unchanged',
            source_url: 'unchanged',
          },
        ],
      });
      await refreshSnapshot();
      return true;
    } catch (err) {
      toast.show(`Save failed: ${formatError(err)}`);
      throw err;
    }
  }

  function handleSaveTaskContent(
    taskId: string,
    patch: { title?: string; notes?: string },
    originScope?: string,
  ): Promise<boolean> {
    return taskSaveQueue.enqueue(
      taskId,
      () => executeSaveTaskContent(taskId, patch),
      originScope,
    );
  }

  async function handleEditorSelectWhen(
    taskId: string,
    planning: PlanningBucket,
    evening: boolean,
  ): Promise<void> {
    if (!engineClient || !engineReady) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const prevPlan = planByTask.get(taskId);
    try {
      const inverseActions: ExtendedDomainAction[] = [];
      if (task.processing === 'inbox' && !isTaskReadOnly(taskId)) {
        await engineClient.dispatch({
          type: 'move_task',
          task_id: taskId,
          parent: task.parent,
          processing: 'processed',
        });
        inverseActions.push({
          type: 'move_task',
          task_id: taskId,
          parent: task.parent,
          processing: 'inbox',
        });
      }
      await engineClient.dispatch({
        type: 'assign_personal_plan',
        user_id: getCurrentActorId(),
        task_id: taskId,
        planning,
        evening_intent: evening,
        today_order: 'unchanged',
      });
      inverseActions.push({
        type: 'assign_personal_plan',
        user_id: getCurrentActorId(),
        task_id: taskId,
        planning: prevPlan?.planning ?? 'active',
        evening_intent: prevPlan?.evening_intent ?? false,
        today_order: 'unchanged',
      });
      undoStack.push({ label: 'schedule change', inverseActions });
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Schedule failed: ${formatError(err)}`);
    }
  }

  async function handleEditorClearWhen(taskId: string): Promise<void> {
    // Clearing When moves task to Anytime (`planning: 'active'`, `evening_intent: false`)
    // and NEVER touches `deadline`.
    await handleEditorSelectWhen(taskId, 'active', false);
  }

  async function handleEditorSelectDeadline(
    taskId: string,
    deadlineIso: string | null,
  ): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const prevDeadline = task.deadline;
    try {
      // Clearing or setting deadline NEVER touches start_date / personal plan.
      await engineClient.dispatch({
        type: 'assign_deadline',
        task_id: taskId,
        deadline: deadlineIso,
      });
      undoStack.push({
        label: 'deadline change',
        inverseActions: [
          {
            type: 'assign_deadline',
            task_id: taskId,
            deadline: prevDeadline,
          },
        ],
      });
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Deadline update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorMoveTask(
    taskId: string,
    parent: TaskParent | null,
    processing: ProcessingState,
  ): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    if (isTargetContainerReadOnly(parent)) {
      toast.show(VIEWER_LOCK_TOAST);
      return;
    }
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const prevParent = task.parent;
    const prevProcessing = task.processing;
    try {
      await engineClient.dispatch({
        type: 'move_task',
        task_id: taskId,
        parent,
        processing,
      });
      undoStack.push({
        label: 'move task',
        inverseActions: [
          {
            type: 'move_task',
            task_id: taskId,
            parent: prevParent,
            processing: prevProcessing,
          },
        ],
      });
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Move failed: ${formatError(err)}`);
    }
  }

  async function handleEditorCreateProjectAndMove(
    taskId: string,
    projectTitle: string,
  ): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const cleanTitle = projectTitle.trim();
    if (!cleanTitle) return;
    const projectId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_project',
        project_id: projectId,
        title: cleanTitle,
        notes: '',
        area_id: null,
        planning: 'active',
        deadline: null,
        tag_ids: [],
      });
      await handleEditorMoveTask(
        taskId,
        { project: { project_id: projectId, heading_id: null } },
        'processed',
      );
      toast.show(`Created "${cleanTitle}" and moved task`);
    } catch (err) {
      toast.show(`Create & move failed: ${formatError(err)}`);
    }
  }

  async function handleEditorToggleTag(taskId: string, tagId: string): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const prevTags = [...task.tag_ids];
    const nextTags = prevTags.includes(tagId)
      ? prevTags.filter((id) => id !== tagId)
      : [...prevTags, tagId];
    try {
      await engineClient.dispatch({
        type: 'set_item_tags',
        target: { task: taskId },
        tag_ids: nextTags,
      });
      undoStack.push({
        label: 'tag change',
        inverseActions: [
          {
            type: 'set_item_tags',
            target: { task: taskId },
            tag_ids: prevTags,
          },
        ],
      });
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Tag update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorCreateAndAttachTags(
    taskId: string,
    rawNames: readonly string[],
  ): Promise<void> {
    if (!engineClient || !engineReady || rawNames.length === 0 || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;

    const cleanedNames: string[] = [];
    for (const raw of rawNames) {
      const clean = cleanTagName(raw);
      if (clean && !cleanedNames.some((n) => n.toLowerCase() === clean.toLowerCase())) {
        cleanedNames.push(clean);
      }
    }
    if (cleanedNames.length === 0) return;

    try {
      const prevTags = [...task.tag_ids];
      const nextTags = [...prevTags];
      const createdByLower: Record<string, string> = {};

      for (const clean of cleanedNames) {
        const lower = clean.toLowerCase();
        const existing = allTags.find((t) => cleanTagName(t.name).toLowerCase() === lower);
        let tagId = existing?.id ?? createdByLower[lower];
        if (!tagId) {
          tagId = crypto.randomUUID();
          await engineClient.dispatch({
            type: 'upsert_tag',
            tag_id: tagId,
            name: clean,
            parent_id: null,
            shortcut_slot: null,
          });
          createdByLower[lower] = tagId;
        }
        if (!nextTags.includes(tagId)) {
          nextTags.push(tagId);
        }
      }

      if (nextTags.length !== prevTags.length) {
        await engineClient.dispatch({
          type: 'set_item_tags',
          target: { task: taskId },
          tag_ids: nextTags,
        });
        undoStack.push({
          label: cleanedNames.map((n) => `#${n}`).join(', '),
          inverseActions: [
            {
              type: 'set_item_tags',
              target: { task: taskId },
              tag_ids: prevTags,
            },
          ],
        });
      }
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Tag attach failed: ${formatError(err)}`);
    }
  }

  async function handleEditorCreateAndAttachTag(
    taskId: string,
    rawName: string,
  ): Promise<void> {
    await handleEditorCreateAndAttachTags(taskId, [rawName]);
  }

  async function handleEditorSetEffort(
    taskId: string,
    minutes: number | null,
  ): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const prevMinutes = task.effort_minutes;
    try {
      await engineClient.dispatch({
        type: 'set_effort',
        task_id: taskId,
        effort_minutes: minutes,
      });
      undoStack.push({
        label: 'effort change',
        inverseActions: [
          {
            type: 'set_effort',
            task_id: taskId,
            effort_minutes: prevMinutes,
          },
        ],
      });
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Effort update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorSetReminder(
    taskId: string,
    time: string | null,
  ): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const existing = reminderByTask.get(taskId);
    try {
      if (!time) {
        if (existing) {
          await dispatchAction({
            type: 'dismiss_reminder',
            reminder_id: existing.id,
          });
        }
      } else {
        await dispatchAction({
          type: 'upsert_reminder',
          reminder_id: existing?.id ?? crypto.randomUUID(),
          task_id: taskId,
          time,
          timezone: getLocalTimezone(),
        });
      }
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Reminder update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorSaveRepeat(
    taskId: string,
    config: { cadence: RepeatCadencePreset; interval: number; mode: RepeatModeOption },
  ): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const existingTemplate = resolveTaskRepeatTemplate(task);
    try {
      if (config.cadence === 'none') {
        if (existingTemplate && existingTemplate.stopped_at === null) {
          await dispatchAction({
            type: 'stop_repeat_template',
            template_id: existingTemplate.id,
          });
        }
      } else {
        const templateId =
          existingTemplate && existingTemplate.stopped_at === null
            ? existingTemplate.id
            : crypto.randomUUID();
        const activeReminder = reminderByTask.get(taskId);
        await dispatchAction({
          type: 'upsert_repeat_template',
          template_id: templateId,
          target_kind: 'task',
          title: task.title,
          notes: task.notes,
          parent: task.parent,
          mode: config.mode,
          cadence: buildRepeatCadence(config.cadence, config.interval, todayIso),
          deadline_offset_days: null,
          reminder_time: activeReminder?.time ?? null,
          end_date: null,
        });
        taskRepeatTemplateMap = { ...taskRepeatTemplateMap, [taskId]: templateId };
      }
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Repeat update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorPauseRepeat(taskId: string, paused: boolean): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const existingTemplate = resolveTaskRepeatTemplate(task);
    if (!existingTemplate) return;
    try {
      await dispatchAction({
        type: 'pause_repeat_template',
        template_id: existingTemplate.id,
        paused,
      });
      await refreshSnapshot();
      toast.show(paused ? 'Repeat paused' : 'Repeat resumed');
    } catch (err) {
      toast.show(`Repeat pause failed: ${formatError(err)}`);
    }
  }

  async function handleEditorStopRepeat(taskId: string): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const existingTemplate = resolveTaskRepeatTemplate(task);
    if (!existingTemplate) return;
    try {
      await dispatchAction({
        type: 'stop_repeat_template',
        template_id: existingTemplate.id,
      });
      await refreshSnapshot();
      toast.show('Repeat stopped');
    } catch (err) {
      toast.show(`Repeat stop failed: ${formatError(err)}`);
    }
  }

  async function handleEditorDuplicate(taskId: string): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const plan = planByTask.get(taskId);
    const copyId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_task',
        task_id: copyId,
        title: `${task.title} (copy)`,
        notes: task.notes,
        processing: task.processing,
        parent: task.parent,
        deadline: task.deadline,
        effort_minutes: task.effort_minutes,
        assignee_id: task.assignee_id,
        source_url: task.source_url,
        tag_ids: [...task.tag_ids],
      });
      if (plan) {
        await engineClient.dispatch({
          type: 'assign_personal_plan',
          user_id: getCurrentActorId(),
          task_id: copyId,
          planning: plan.planning,
          evening_intent: plan.evening_intent,
          today_order: 'unchanged',
        });
      }
      await refreshSnapshot();
      toast.show(`Duplicated "${task.title}"`);
    } catch (err) {
      toast.show(`Duplicate failed: ${formatError(err)}`);
    }
  }

  async function handleEditorConvertToProject(taskId: string): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const plan = planByTask.get(taskId);
    const projectId = crypto.randomUUID();
    const areaId =
      task.parent && 'area' in task.parent
        ? task.parent.area
        : task.parent && 'project' in task.parent
          ? (projectById[task.parent.project.project_id]?.area_id ?? null)
          : null;
    try {
      await engineClient.dispatch({
        type: 'create_project',
        project_id: projectId,
        title: task.title,
        notes: task.notes,
        area_id: areaId,
        planning: plan?.planning ?? 'active',
        deadline: task.deadline,
        tag_ids: [...task.tag_ids],
      });
      await engineClient.dispatch({
        type: 'trash_task',
        task_id: taskId,
      });
      await refreshSnapshot();
      viewRouter.openProject(projectId);
      toast.show(`Converted "${task.title}" to Project`);
    } catch (err) {
      toast.show(`Convert failed: ${formatError(err)}`);
    }
  }

  async function handleEditorToggleCancel(taskId: string): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const wasCanceled = task.lifecycle.status === 'canceled';
    try {
      const inverseActions: ExtendedDomainAction[] = [];
      if (wasCanceled) {
        await engineClient.dispatch({ type: 'reopen_task', task_id: taskId });
        inverseActions.push({ type: 'cancel_task', task_id: taskId });
        if (task.logged_at !== null) {
          inverseActions.push({
            type: 'log_completed',
            task_ids: [taskId],
            project_ids: [],
          });
        }
      } else {
        await engineClient.dispatch({ type: 'cancel_task', task_id: taskId });
        if (logMode === 'immediate') {
          await engineClient.dispatch({
            type: 'log_completed',
            task_ids: [taskId],
            project_ids: [],
          });
          if (activeRoute.kind !== 'logbook') {
            if (editingTaskId === taskId) {
              cancelEditingTask();
            }
            if (selectionStore.isSelected(taskId)) {
              selectionStore.toggle(taskId);
            }
          }
        }
        inverseActions.push({ type: 'reopen_task', task_id: taskId });
      }
      const undoEntry: UndoEntry = {
        label: wasCanceled ? `reopen "${task.title}"` : `cancel "${task.title}"`,
        inverseActions,
      };
      undoStack.push(undoEntry);
      bumpUndo();
      await refreshSnapshot();
      toast.show(wasCanceled ? `Reopened "${task.title}"` : `Canceled "${task.title}"`, {
        action: {
          label: 'Undo',
          onClick: () => {
            void handleUndoEntry(undoEntry);
          },
        },
      });
    } catch (err) {
      toast.show(`Update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorTrash(taskId: string): Promise<void> {
    if (!engineClient || !engineReady || blockReadOnlyTask(taskId)) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    try {
      await engineClient.dispatch({ type: 'trash_task', task_id: taskId });
      undoStack.push({
        label: 'move to Trash',
        inverseActions: [{ type: 'restore_task', task_id: taskId }],
      });
      await refreshSnapshot();
      toast.show(`Moved "${task.title}" to Trash`);
    } catch (err) {
      toast.show(`Trash failed: ${formatError(err)}`);
    }
  }

  async function handleTagManagerCreate(payload: {
    name: string;
    parentId: string | null;
    shortcutSlot: number | null;
  }): Promise<void> {
    if (!engineClient || !engineReady) return;
    const clean = cleanTagName(payload.name);
    if (!clean) return;
    try {
      if (payload.shortcutSlot !== null) {
        for (const existing of allTags) {
          if (existing.shortcut_slot === payload.shortcutSlot) {
            await engineClient.dispatch({
              type: 'upsert_tag',
              tag_id: existing.id,
              name: cleanTagName(existing.name),
              parent_id: existing.parent_id,
              shortcut_slot: null,
            });
          }
        }
      }
      await engineClient.dispatch({
        type: 'upsert_tag',
        tag_id: crypto.randomUUID(),
        name: clean,
        parent_id: payload.parentId,
        shortcut_slot: payload.shortcutSlot,
      });
      await refreshSnapshot();
      toast.show(`Added tag #${clean}`);
    } catch (err) {
      toast.show(`Create tag failed: ${formatError(err)}`);
    }
  }

  async function handleTagManagerUpdate(payload: {
    tagId: string;
    name: string;
    parentId: string | null;
    shortcutSlot: number | null;
  }): Promise<void> {
    if (!engineClient || !engineReady) return;
    const clean = cleanTagName(payload.name);
    if (!clean) return;
    try {
      if (payload.shortcutSlot !== null) {
        for (const existing of allTags) {
          if (existing.id !== payload.tagId && existing.shortcut_slot === payload.shortcutSlot) {
            await engineClient.dispatch({
              type: 'upsert_tag',
              tag_id: existing.id,
              name: cleanTagName(existing.name),
              parent_id: existing.parent_id,
              shortcut_slot: null,
            });
          }
        }
      }
      await engineClient.dispatch({
        type: 'upsert_tag',
        tag_id: payload.tagId,
        name: clean,
        parent_id: payload.parentId,
        shortcut_slot: payload.shortcutSlot,
      });
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Update tag failed: ${formatError(err)}`);
    }
  }

  async function handleTagManagerDelete(tagId: string): Promise<void> {
    if (!engineClient || !engineReady) return;
    const targetTag = allTags.find((t) => t.id === tagId);
    if (!targetTag) return;
    try {
      // Non-destructive delete: detach tag from all tasks/projects/areas and reparent children.
      for (const task of allTasks) {
        if (task.tag_ids.includes(tagId)) {
          await engineClient.dispatch({
            type: 'set_item_tags',
            target: { task: task.id },
            tag_ids: task.tag_ids.filter((id) => id !== tagId),
          });
        }
      }
      for (const proj of allProjects) {
        if (proj.tag_ids.includes(tagId)) {
          await engineClient.dispatch({
            type: 'set_item_tags',
            target: { project: proj.id },
            tag_ids: proj.tag_ids.filter((id) => id !== tagId),
          });
        }
      }
      for (const area of allAreas) {
        if (area.tag_ids.includes(tagId)) {
          await engineClient.dispatch({
            type: 'set_item_tags',
            target: { area: area.id },
            tag_ids: area.tag_ids.filter((id) => id !== tagId),
          });
        }
      }
      for (const child of allTags) {
        if (child.parent_id === tagId) {
          await engineClient.dispatch({
            type: 'upsert_tag',
            tag_id: child.id,
            name: cleanTagName(child.name),
            parent_id: targetTag.parent_id,
            shortcut_slot: child.shortcut_slot,
          });
        }
      }
      const exported = JSON.parse(await engineClient.exportJson()) as Snapshot;
      exported.tags = exported.tags.filter((raw) => raw.id !== tagId);
      await engineClient.importJson(JSON.stringify(exported));
      await refreshSnapshot();
      toast.show(`Deleted #${cleanTagName(targetTag.name)} (tasks preserved)`);
    } catch (err) {
      toast.show(`Delete tag failed: ${formatError(err)}`);
    }
  }

  function getVisibleTaskIds(): string[] {
    const scope = workspaceSheetEl ?? document;
    return Array.from(scope.querySelectorAll<HTMLElement>('[data-testid="engine-task-row"]'))
      .map((el) => el.dataset.taskId ?? '')
      .filter(Boolean);
  }

  function handleNavigateRow(direction: 'up' | 'down', currentId: string): void {
    const rows = Array.from(
      document.querySelectorAll<HTMLElement>('[data-testid="engine-task-row"]'),
    );
    const idx = rows.findIndex((el) => el.dataset.taskId === currentId);
    if (idx === -1) return;
    const nextIdx = direction === 'down' ? idx + 1 : idx - 1;
    const target = rows[nextIdx];
    if (!target) return;
    const nextId = target.dataset.taskId ?? null;
    if (nextId) {
      selectionStore.selectOnly(nextId);
    }
    target.focus();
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
    editingTaskId = null;
    selectionStore.handleRowClick(taskId, event, getVisibleTaskIds());
  }

  async function handleBatchWhen(planning: PlanningBucket, evening: boolean): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || !selectionStore.hasSelection) return;
    try {
      const result = await executeBatchWhen(ctx, selectionStore.ids, planning, evening);
      if (result.affectedCount === 0) return;
      bumpUndo();
      await refreshSnapshot();
      toast.show(`Scheduled ${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'}`);
    } catch (err) {
      toast.show(`Schedule failed: ${formatError(err)}`);
    }
  }

  async function handleBatchClearWhen(): Promise<void> {
    await handleBatchWhen('active', false);
  }

  async function handleBatchEvening(): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || !selectionStore.hasSelection) return;
    try {
      const result = await executeBatchEvening(ctx, selectionStore.ids, todayIso);
      if (result.affectedCount === 0) return;
      bumpUndo();
      await refreshSnapshot();
      const dest = result.movedToEvening ? 'This Evening' : 'Daytime';
      toast.show(
        `Moved ${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'} to ${dest}`,
      );
    } catch (err) {
      toast.show(`Evening move failed: ${formatError(err)}`);
    }
  }

  async function handleBatchMove(
    parent: TaskParent | null,
    processing: ProcessingState,
  ): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || !selectionStore.hasSelection) return;
    if (isTargetContainerReadOnly(parent)) {
      toast.show(VIEWER_LOCK_TOAST);
      return;
    }
    const editableIds = filterEditableTaskIds(selectionStore.ids);
    if (editableIds.length === 0) return;
    try {
      const result = await executeBatchMove(ctx, editableIds, parent, processing);
      if (result.affectedCount === 0) return;
      bumpUndo();
      await refreshSnapshot();
      toast.show(`Moved ${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'}`);
    } catch (err) {
      toast.show(`Move failed: ${formatError(err)}`);
    }
  }

  async function handleBatchCreateProjectAndMove(projectTitle: string): Promise<void> {
    if (!engineClient || !engineReady || !selectionStore.hasSelection) return;
    const editableIds = filterEditableTaskIds(selectionStore.ids);
    if (editableIds.length === 0) return;
    const cleanTitle = projectTitle.trim();
    if (!cleanTitle) return;
    const projectId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_project',
        project_id: projectId,
        title: cleanTitle,
        notes: '',
        area_id: null,
        planning: 'active',
        deadline: null,
        tag_ids: [],
      });
      await handleBatchMove(
        { project: { project_id: projectId, heading_id: null } },
        'processed',
      );
    } catch (err) {
      toast.show(`Create & move failed: ${formatError(err)}`);
    }
  }

  async function handleBatchDone(): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || !selectionStore.hasSelection) return;
    const editableIds = filterEditableTaskIds(selectionStore.ids);
    if (editableIds.length === 0) return;
    try {
      const result = await executeBatchComplete(ctx, editableIds, logMode);
      if (result.affectedCount === 0) return;
      const undoEntry = undoStack.peek();
      if (result.completed && logMode === 'immediate') {
        selectionStore.clear();
      }
      bumpUndo();
      await refreshSnapshot();
      const verb = result.completed ? 'Completed' : 'Reopened';
      toast.show(
        `${verb} ${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'}`,
        undoEntry
          ? {
              action: {
                label: 'Undo',
                onClick: () => {
                  void handleUndoEntry(undoEntry);
                },
              },
            }
          : undefined,
      );
    } catch (err) {
      toast.show(`Update failed: ${formatError(err)}`);
    }
  }

  async function handleBatchDuplicate(): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || !selectionStore.hasSelection) return;
    const editableIds = filterEditableTaskIds(selectionStore.ids);
    if (editableIds.length === 0) return;
    try {
      const result = await executeBatchDuplicate(ctx, editableIds);
      if (result.affectedCount === 0) return;
      bumpUndo();
      await refreshSnapshot();
      toast.show(`Duplicated ${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'}`);
    } catch (err) {
      toast.show(`Duplicate failed: ${formatError(err)}`);
    }
  }

  async function handleBatchTrash(): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || !selectionStore.hasSelection) return;
    const editableIds = filterEditableTaskIds(selectionStore.ids);
    if (editableIds.length === 0) return;
    try {
      const result = await executeBatchTrash(ctx, editableIds);
      if (result.affectedCount === 0) return;
      selectionStore.clear();
      bumpUndo();
      await refreshSnapshot();
      toast.show(`Moved ${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'} to Trash`);
    } catch (err) {
      toast.show(`Trash failed: ${formatError(err)}`);
    }
  }

  async function handleReorderRow(payload: RowReorderPayload): Promise<void> {
    if (!engineClient || !engineReady || payload.draggedIds.length === 0) return;
    // Block reordering inside read-only shared Projects/Areas while still allowing personal Today reorder.
    if (
      (activeRoute.kind === 'project' || activeRoute.kind === 'area') &&
      blockReadOnlyRoute()
    ) {
      return;
    }
    const targetTask = allTasks.find((t) => t.id === payload.targetTaskId);
    if (!targetTask) return;

    // Disallow dropping non-carried-over tasks (Today, This Evening, or mixed batches) into Carried over.
    if (
      payload.targetZone === 'carried_over' &&
      !payload.draggedIds.every((id) => isDaytimeCarriedOverTask(id))
    ) {
      return;
    }

    let effectiveDraggedIds = payload.draggedIds;
    if (payload.targetZone === 'daytime') {
      const hasCarriedOver = payload.draggedIds.some((id) => isDaytimeCarriedOverTask(id));
      if (hasCarriedOver) {
        const editableIds = filterEditableTaskIds(payload.draggedIds);
        if (editableIds.length === 0) return;
        effectiveDraggedIds = editableIds;
      }
    }

    const inverseActions: ExtendedDomainAction[] = [];
    let rescheduledToTodayCount = 0;

    try {
      // Cross-zone move in Today (Carried over -> Today, Daytime <-> This Evening) when dropping onto a row.
      // Within Carried over (`targetZone === 'carried_over'`), preserve scheduled dates and only update order.
      if (payload.targetZone === 'daytime' || payload.targetZone === 'evening') {
        const wantEvening = payload.targetZone === 'evening';
        for (const id of effectiveDraggedIds) {
          const task = allTasks.find((t) => t.id === id);
          if (!task) continue;
          const prevPlan = planByTask.get(id);
          const wasEvening = Boolean(prevPlan?.evening_intent);
          const wasCarriedOver =
            !wasEvening && computeTaskOverdueState(task, prevPlan, todayIso).carriedOver !== null;
          if (task.processing === 'inbox') {
            await engineClient.dispatch({
              type: 'move_task',
              task_id: id,
              parent: task.parent,
              processing: 'processed',
            });
            inverseActions.push({
              type: 'move_task',
              task_id: id,
              parent: task.parent,
              processing: 'inbox',
            });
          }
          if (wasEvening !== wantEvening || (!wantEvening && wasCarriedOver)) {
            await engineClient.dispatch({
              type: 'assign_personal_plan',
              user_id: getCurrentActorId(),
              task_id: id,
              planning: { scheduled: todayIso },
              evening_intent: wantEvening,
              today_order: 'unchanged',
            });
            inverseActions.push({
              type: 'assign_personal_plan',
              user_id: getCurrentActorId(),
              task_id: id,
              planning: prevPlan?.planning ?? 'active',
              evening_intent: prevPlan?.evening_intent ?? false,
              today_order: 'unchanged',
            });
            if (!wantEvening && wasCarriedOver) {
              rescheduledToTodayCount += 1;
            }
          }
        }
      }

      // Cross-heading move inside a Project when dropping onto a row under a different heading
      if (
        activeRoute.kind === 'project' &&
        targetTask.parent &&
        'project' in targetTask.parent
      ) {
        const targetHeadingId = targetTask.parent.project.heading_id;
        for (const id of effectiveDraggedIds) {
          const task = allTasks.find((t) => t.id === id);
          if (!task) continue;
          const prevHeadingId =
            task.parent && 'project' in task.parent ? task.parent.project.heading_id : null;
          if (prevHeadingId !== targetHeadingId) {
            await engineClient.dispatch({
              type: 'move_task',
              task_id: id,
              parent: { project: { project_id: activeRoute.id, heading_id: targetHeadingId } },
              processing: 'processed',
            });
            inverseActions.push({
              type: 'move_task',
              task_id: id,
              parent: task.parent,
              processing: task.processing,
            });
          }
        }
      }

      const orderContext = resolveOrderContextForRoute(activeRoute, activeUserId, targetTask);
      if (orderContext) {
        const existingPositions = buildOrderMapForContext(allOrderEntries, orderContext);
        const updates = computeReorderPositions({
          orderedIds: payload.orderedIds,
          draggedIds: effectiveDraggedIds,
          targetTaskId: payload.targetTaskId,
          edge: payload.edge,
          existingPositions,
        });
        for (const upd of updates) {
          await engineClient.dispatch({
            type: 'reorder_item',
            context: orderContext,
            item_id: upd.taskId,
            position: upd.position,
          });
        }
        const inversePositions = computeReorderInversePositions({
          orderedIds: payload.orderedIds,
          updates,
        });
        for (const inv of inversePositions) {
          inverseActions.push({
            type: 'reorder_item',
            context: orderContext,
            item_id: inv.taskId,
            position: inv.position,
          });
        }
      }

      if (inverseActions.length > 0) {
        const undoLabel =
          rescheduledToTodayCount > 0
            ? `reschedule ${rescheduledToTodayCount === 1 ? '1 task' : `${rescheduledToTodayCount} tasks`} to Today`
            : effectiveDraggedIds.length > 1
              ? `reorder ${effectiveDraggedIds.length} items`
              : 'reorder task';
        undoStack.push({
          label: undoLabel,
          inverseActions: inverseActions.reverse(),
        });
        bumpUndo();
      }
      await refreshSnapshot();
      if (rescheduledToTodayCount > 0) {
        toast.show(
          `Rescheduled ${rescheduledToTodayCount === 1 ? '1 task' : `${rescheduledToTodayCount} tasks`} to Today`,
        );
      }
    } catch (err) {
      toast.show(`Reorder failed: ${formatError(err)}`);
    }
  }

  async function handleDropHeading(payload: HeadingDropPayload): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || activeRoute.kind !== 'project' || payload.draggedIds.length === 0) return;
    if (blockReadOnlyRoute()) return;
    const editableIds = filterEditableTaskIds(payload.draggedIds);
    if (editableIds.length === 0) return;
    try {
      const result = await executeBatchMove(
        ctx,
        editableIds,
        { project: { project_id: activeRoute.id, heading_id: payload.headingId } },
        'processed',
      );
      if (result.affectedCount === 0) return;
      bumpUndo();
      await refreshSnapshot();
      const heading = allHeadings.find((h) => h.id === payload.headingId);
      toast.show(
        heading
          ? `Moved ${result.affectedCount === 1 ? 'item' : `${result.affectedCount} items`} to "${heading.title}"`
          : `Moved ${result.affectedCount} items`,
      );
    } catch (err) {
      toast.show(`Heading move failed: ${formatError(err)}`);
    }
  }

  async function handleSidebarDrop(
    target: SidebarDropTarget,
    taskIds: string[],
  ): Promise<void> {
    const ctx = getBatchContext();
    const resolvedIds = taskIds.length > 0 ? taskIds : [...getActiveDragIds()];
    if (!ctx || !engineClient || resolvedIds.length === 0) return;

    try {
      if (target.kind === 'trash') {
        const editableIds = filterEditableTaskIds(resolvedIds);
        if (editableIds.length === 0) return;
        await executeBatchTrash(ctx, editableIds);
      } else if (target.kind === 'logbook') {
        const editableIds = filterEditableTaskIds(resolvedIds);
        if (editableIds.length === 0) return;
        const logbookIds: string[] = [];
        for (const taskId of editableIds) {
          const task = allTasks.find((t) => t.id === taskId);
          if (!task) continue;
          if (task.lifecycle.status === 'open') {
            await engineClient.dispatch({
              type: 'complete_task',
              task_id: taskId,
              completed_by: getCurrentActorId(),
            });
          }
          logbookIds.push(taskId);
        }
        if (logbookIds.length > 0) {
          await engineClient.dispatch({
            type: 'log_completed',
            task_ids: logbookIds,
            project_ids: [],
          });
        }
      } else if (target.kind === 'inbox') {
        const editableIds = filterEditableTaskIds(resolvedIds);
        if (editableIds.length === 0) return;
        await executeBatchMove(ctx, editableIds, null, 'inbox');
      } else if (target.kind === 'today') {
        await executeBatchWhen(ctx, resolvedIds, { scheduled: todayIso }, false);
      } else if (target.kind === 'upcoming') {
        await executeBatchWhen(ctx, resolvedIds, { scheduled: offsetIsoDate(todayIso, 1) }, false);
      } else if (target.kind === 'anytime') {
        await executeBatchWhen(ctx, resolvedIds, 'active', false);
      } else if (target.kind === 'someday') {
        await executeBatchWhen(ctx, resolvedIds, 'someday', false);
      } else if (target.kind === 'area') {
        const targetParent: TaskParent = { area: target.id };
        if (isTargetContainerReadOnly(targetParent)) {
          toast.show(VIEWER_LOCK_TOAST);
          return;
        }
        const editableIds = filterEditableTaskIds(resolvedIds);
        if (editableIds.length === 0) return;
        await executeBatchMove(ctx, editableIds, targetParent, 'processed');
      } else if (target.kind === 'project') {
        const targetParent: TaskParent = { project: { project_id: target.id, heading_id: null } };
        if (isTargetContainerReadOnly(targetParent)) {
          toast.show(VIEWER_LOCK_TOAST);
          return;
        }
        const editableIds = filterEditableTaskIds(resolvedIds);
        if (editableIds.length === 0) return;
        await executeBatchMove(ctx, editableIds, targetParent, 'processed');
      }
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Move failed: ${formatError(err)}`);
    }
  }

  async function handleDropOnDate(dateIso: string, taskIds: string[]): Promise<void> {
    const ctx = getBatchContext();
    const resolvedIds = taskIds.length > 0 ? taskIds : [...getActiveDragIds()];
    if (!ctx || resolvedIds.length === 0) return;
    try {
      await executeBatchWhen(ctx, resolvedIds, { scheduled: dateIso }, false);
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Schedule failed: ${formatError(err)}`);
    }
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
    optionsOpen = false;
    nestedThemeOpen = false;
  }

  function toggleQuickFind(_trigger: HTMLElement | null = null): void {
    if (quickFindOpen) {
      quickFindOpen = false;
      return;
    }
    quickEntryOpen = false;
    quickEntryContextOverride = null;
    quickFindInitialQuery = '';
    quickFindOpen = true;
  }

  function openQuickFindWithSeed(seed: string): void {
    quickEntryOpen = false;
    quickEntryContextOverride = null;
    quickFindInitialQuery = seed;
    quickFindOpen = true;
  }

  function toggleOptions(trigger: HTMLElement | null = null): void {
    if (optionsOpen && (trigger === null || optionsAnchor === trigger)) {
      closeOptions();
      return;
    }
    optionsAnchor = trigger;
    optionsOpen = true;
  }

  function toggleSchedule(trigger: HTMLElement | null = null): void {
    if (scheduleOpen && (trigger === null || scheduleAnchor === trigger)) {
      scheduleOpen = false;
      return;
    }
    scheduleAnchor = trigger;
    scheduleOpen = true;
  }

  function openTagManager(): void {
    cancelEditingTask();
    shortcutsHubOpen = false;
    preferencesOpen = false;
    quickEntryOpen = false;
    quickEntryContextOverride = null;
    drawerOpen = false;
    tagManagerOpen = true;
  }

  function openShortcutsHub(): void {
    cancelEditingTask();
    tagManagerOpen = false;
    preferencesOpen = false;
    quickEntryOpen = false;
    quickEntryContextOverride = null;
    drawerOpen = false;
    mobileShell.closeDrawer();
    shortcutsHubOpen = true;
  }

  function openPreferencesView(category: PreferenceCategory = 'general'): void {
    cancelEditingTask();
    quickFindOpen = false;
    quickEntryOpen = false;
    quickEntryContextOverride = null;
    tagManagerOpen = false;
    shortcutsHubOpen = false;
    optionsOpen = false;
    nestedThemeOpen = false;
    drawerOpen = false;
    mobileShell.closeDrawer();
    preferencesInitialCategory = category;
    preferencesOpen = true;
  }

  function closePreferencesView(): void {
    preferencesOpen = false;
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
    quickFindOpen = false;
    closeQuickEntryModal();
    mobileShell.quickEntryOpen = false;
    closeOptions();
    scheduleOpen = false;
    tagsSurfaceOpen = false;
    shareSheetOpen = false;
    closePreferencesView();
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
        const unlogged = activeAllTasks
          .filter((t) => !t.trashed_at && !t.logged_at && t.lifecycle.status !== 'open')
          .map((t) => t.id);
        if (unlogged.length > 0) {
          void handleLogCompleted(unlogged);
        } else {
          toast.show('No completed items to log');
        }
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
    if (tagsSurfaceOpen && (trigger === null || tagsAnchor === trigger)) {
      tagsSurfaceOpen = false;
      return;
    }
    tagsAnchor = trigger;
    tagsSurfaceOpen = true;
  }

  async function handleCreateTag(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const clean = cleanTagName(newTagName);
    if (!clean || !engineClient || !engineReady) return;
    try {
      await engineClient.dispatch({
        type: 'upsert_tag',
        tag_id: crypto.randomUUID(),
        name: clean,
        parent_id: null,
        shortcut_slot: null,
      });
      newTagName = '';
      await refreshSnapshot();
      toast.show(`Added tag #${clean}`);
    } catch (err) {
      toast.show(`Create tag failed: ${formatError(err)}`);
    }
  }

  $effect(() => {
    if (!optionsOpen && nestedThemeOpen) {
      nestedThemeOpen = false;
    }
  });

  function openAuthFromEntry(tab: 'signin' | 'signup' = 'signin'): void {
    optionsOpen = false;
    nestedThemeOpen = false;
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

  type DeepLinkAddEventPayload = {
    action: 'add';
    title: string;
    notes?: string;
    when?: string;
    deadline?: string;
    tags?: readonly string[];
    list?: string;
    checklist?: readonly string[];
    source_url?: string;
    requires_confirmation?: boolean;
  };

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

  function resolveDeepLinkParent(listName?: string): TaskParent | null {
    const trimmed = listName?.trim();
    if (!trimmed || trimmed.toLowerCase() === 'inbox') return null;
    const lower = trimmed.toLowerCase();
    const matchedProject = allProjects.find(
      (p) => !p.trashed_at && p.title.trim().toLowerCase() === lower,
    );
    if (matchedProject) {
      return { project: { project_id: matchedProject.id, heading_id: null } };
    }
    const matchedArea = allAreas.find((a) => a.name.trim().toLowerCase() === lower);
    if (matchedArea) {
      return { area: matchedArea.id };
    }
    return null;
  }

  function resolveDeepLinkWhen(rawWhen?: string): {
    planning: PlanningBucket | null;
    eveningIntent: boolean;
  } {
    const normalized = rawWhen?.trim().toLowerCase() ?? '';
    if (!normalized) return { planning: null, eveningIntent: false };
    if (normalized === 'today') {
      return { planning: { scheduled: todayIso }, eveningIntent: false };
    }
    if (normalized === 'evening' || normalized === 'this evening' || normalized === 'tonight') {
      return { planning: { scheduled: todayIso }, eveningIntent: true };
    }
    if (normalized === 'tomorrow') {
      return { planning: { scheduled: offsetIsoDate(todayIso, 1) }, eveningIntent: false };
    }
    if (normalized === 'anytime') {
      return { planning: 'active', eveningIntent: false };
    }
    if (normalized === 'someday') {
      return { planning: 'someday', eveningIntent: false };
    }
    if (/^\d{4}-\d{2}-\d{2}$/.test(normalized)) {
      return { planning: { scheduled: normalized }, eveningIntent: false };
    }
    return { planning: null, eveningIntent: false };
  }

  async function resolveDeepLinkTagIds(rawTags?: readonly string[]): Promise<string[]> {
    if (!engineClient || !rawTags || rawTags.length === 0) return [];
    const tagIds: string[] = [];
    const createdByLower: Record<string, string> = {};

    for (const raw of rawTags) {
      const clean = cleanTagName(raw);
      if (!clean) continue;
      const lower = clean.toLowerCase();
      const existing = allTags.find((t) => cleanTagName(t.name).toLowerCase() === lower);
      let tagId = existing?.id ?? createdByLower[lower];
      if (!tagId) {
        tagId = crypto.randomUUID();
        await engineClient.dispatch({
          type: 'upsert_tag',
          tag_id: tagId,
          name: clean,
          parent_id: null,
          shortcut_slot: null,
        });
        createdByLower[lower] = tagId;
      }
      if (!tagIds.includes(tagId)) {
        tagIds.push(tagId);
      }
    }
    return tagIds;
  }

  async function createTaskFromDeepLink(payload: DeepLinkAddEventPayload): Promise<void> {
    if (!engineClient || !engineReady || captureBusy) return;
    const title = payload.title.trim();
    if (!title) return;

    captureBusy = true;
    try {
      const taskId = crypto.randomUUID();
      let { planning, eveningIntent } = resolveDeepLinkWhen(payload.when);

      if (planning === null && payload.when?.trim()) {
        const parsedWhen = await engineClient.parseQuickEntry(payload.when.trim(), todayIso);
        planning = parsedWhen.planning;
        eveningIntent = parsedWhen.evening_intent;
      }

      if (planning === null && capturePreset !== 'inbox') {
        if (capturePreset === 'today') {
          planning = { scheduled: todayIso };
        } else if (capturePreset === 'evening') {
          planning = { scheduled: todayIso };
          eveningIntent = true;
        } else if (capturePreset === 'someday') {
          planning = 'someday';
        }
      }

      const route = viewRouter.current;
      const listParent = resolveDeepLinkParent(payload.list);
      const fallbackRouteParent: TaskParent | null =
        route.kind === 'project'
          ? { project: { project_id: route.id, heading_id: null } }
          : route.kind === 'area'
            ? { area: route.id }
            : null;
      const parent = payload.list?.trim() ? listParent : fallbackRouteParent;

      if (isTargetContainerReadOnly(parent)) {
        toast.show(VIEWER_LOCK_TOAST);
        return;
      }

      const processing: ProcessingState =
        parent !== null || planning !== null ? 'processed' : 'inbox';
      const tagIds = await resolveDeepLinkTagIds(payload.tags);

      await engineClient.dispatch({
        type: 'create_task',
        task_id: taskId,
        title,
        notes: payload.notes ?? '',
        processing,
        parent,
        deadline: payload.deadline ?? null,
        effort_minutes: null,
        assignee_id: null,
        source_url: payload.source_url ?? null,
        tag_ids: tagIds,
      });

      if (planning !== null) {
        await engineClient.dispatch({
          type: 'assign_personal_plan',
          user_id: getCurrentActorId(),
          task_id: taskId,
          planning,
          evening_intent: eveningIntent,
          today_order: 'unchanged',
        });
      }

      if (payload.checklist && payload.checklist.length > 0) {
        for (const stepText of payload.checklist) {
          const trimmedStep = stepText.trim();
          if (!trimmedStep) continue;
          await engineClient.dispatch({
            type: 'upsert_checklist_item',
            item_id: crypto.randomUUID(),
            task_id: taskId,
            text: trimmedStep,
            completed: false,
          } as unknown as DomainAction);
        }
      }

      capturePreset = 'inbox';
      if (processing === 'inbox' && viewRouter.current.kind !== 'inbox') {
        viewRouter.navigate('inbox');
      }
      await refreshSnapshot();
      toast.show(`Captured "${title}"`);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      engineError = msg;
      toast.show(`Save failed: ${msg}`);
    } finally {
      captureBusy = false;
    }
  }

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
        await createTaskFromDeepLink(payload);
      } else {
        const listParent = resolveDeepLinkParent(payload.list);
        let defaultDest: QuickEntryDefaultDest = 'inbox';
        if (listParent && !isTargetContainerReadOnly(listParent)) {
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

  function getActiveTaskIdForDesktopShortcut(): string | null {
    return editingTaskId ?? primarySelectedTask?.id ?? null;
  }

  async function handleDesktopReorder(direction: 'up' | 'down'): Promise<void> {
    const activeId = getActiveTaskIdForDesktopShortcut();
    if (!activeId) return;
    const orderedIds = getVisibleTaskIds();
    const idx = orderedIds.indexOf(activeId);
    if (idx === -1) return;
    const targetIdx = direction === 'up' ? idx - 1 : idx + 1;
    const targetTaskId = orderedIds[targetIdx];
    if (!targetTaskId) return;
    await handleReorderRow({
      draggedIds: selectionStore.isSelected(activeId) && selectionStore.count > 1 ? [...selectionStore.ids] : [activeId],
      targetTaskId,
      edge: direction === 'up' ? 'above' : 'below',
      orderedIds,
      targetZone: null,
    });
  }

  function handleDesktopShowParentList(): void {
    const activeId = getActiveTaskIdForDesktopShortcut();
    if (!activeId) return;
    const task = allTasks.find((t) => t.id === activeId);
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

  onMount(() => {
    const desktopRuntime = isDesktopRuntime();
    const keyboard = createKeyboardRouter(createDesktopKeyAdapter({ isDesktop: desktopRuntime }));
    const noOverlayOpen = (): boolean =>
      !quickFindOpen &&
      !preferencesOpen &&
      !quickEntryOpen &&
      !mobileShell.quickEntryOpen &&
      getSurfaceStackSize() === 0;

    keyboard.register({
      id: 'quick-entry',
      keys: 'Ctrl+Space',
      when: () => !viewport.isMobile && noOverlayOpen(),
      handler: () => void focusQuickCapture(),
    });

    keyboard.register({
      id: 'toggle-focus',
      keys: 'f',
      when: noOverlayOpen,
      handler: () => toggleFocusMode(),
    });

    keyboard.register({
      id: 'toggle-theme',
      keys: 't',
      when: noOverlayOpen,
      handler: () => toggleThemeMode(),
    });

    keyboard.register({
      id: 'quick-find',
      keys: ['Mod+k', '/'],
      when: (event) => event.metaKey || event.ctrlKey || noOverlayOpen(),
      handler: () => toggleQuickFind(),
    });

    keyboard.register({
      id: 'open-schedule',
      keys: 's',
      when: () => viewport.isMobile && noOverlayOpen(),
      handler: () => toggleSchedule(),
    });

    keyboard.register({
      id: 'log-completed-sweep',
      keys: 'Mod+Shift+y',
      handler: () => {
        const unlogged = activeAllTasks
          .filter((t) => !t.trashed_at && !t.logged_at && t.lifecycle.status !== 'open')
          .map((t) => t.id);
        if (unlogged.length > 0) {
          void handleLogCompleted(unlogged);
        }
      },
    });

    keyboard.register({
      id: 'open-shortcuts-hub',
      keys: '?',
      when: noOverlayOpen,
      handler: () => openShortcutsHub(),
    });

    keyboard.register({
      id: 'open-preferences-view',
      keys: 'Mod+,',
      handler: () => openPreferencesView(),
    });

    keyboard.register({
      id: 'select-all-visible',
      keys: 'Mod+a',
      when: () =>
        !viewport.isMobile &&
        !quickFindOpen &&
        !editingTaskId &&
        !tagManagerOpen &&
        !shortcutsHubOpen &&
        !preferencesOpen &&
        !quickEntryOpen &&
        getSurfaceStackSize() === 0,
      handler: () => {
        const visible = getVisibleTaskIds();
        if (visible.length > 0) {
          selectionStore.selectAll(visible);
        }
      },
    });

    keyboard.register({
      id: 'clear-selection-or-hub',
      keys: 'Escape',
      when: () =>
        !quickFindOpen &&
        !editingTaskId &&
        !preferencesOpen &&
        !quickEntryOpen &&
        getSurfaceStackSize() === 0 &&
        (selectionStore.hasSelection || shortcutsHubOpen || tagManagerOpen),
      handler: () => {
        if (selectionStore.hasSelection) {
          selectionStore.clear();
        } else if (shortcutsHubOpen) {
          shortcutsHubOpen = false;
        } else if (tagManagerOpen) {
          tagManagerOpen = false;
        }
      },
    });

    keyboard.register({
      id: 'undo-task-mutation',
      keys: 'Mod+z',
      handler: () => void handleUndo(),
    });

    for (let slot = 1; slot <= 6; slot += 1) {
      keyboard.register({
        id: `tag-quick-key-${slot}`,
        keys: `Alt+${slot}`,
        handler: () => {
          const matched = allTags.find((t) => t.shortcut_slot === slot);
          if (!matched) return;
          const activeId = editingTaskId ?? primarySelectedTask?.id ?? null;
          if (activeId) {
            void handleEditorToggleTag(activeId, matched.id);
          } else {
            tagManagerOpen = false;
            shortcutsHubOpen = false;
            preferencesOpen = false;
            quickEntryOpen = false;
            quickEntryContextOverride = null;
            viewRouter.openTag(cleanTagName(matched.name));
          }
        },
      });
    }

    const numericViews: BuiltInViewKind[] = [
      'inbox',
      'today',
      'upcoming',
      'anytime',
      'someday',
      'logbook',
    ];
    numericViews.forEach((kind, index) => {
      keyboard.register({
        id: `nav-${kind}`,
        keys: String(index + 1),
        when: noOverlayOpen,
        handler: () => selectBuiltIn(kind),
      });
    });

    keyboard.register({
      id: 'new-task',
      keys: 'Mod+n',
      when: () => (!viewport.isMobile || desktopRuntime) && noOverlayOpen(),
      handler: () => openQuickEntryModal(null),
    });

    keyboard.register({
      id: 'new-below-selection',
      keys: 'Space',
      when: (event) => {
        if ((!desktopRuntime && viewport.isMobile) || !noOverlayOpen() || Boolean(editingTaskId)) {
          return false;
        }
        if (
          event.target instanceof Element &&
          !event.target.matches('[data-testid="engine-task-row"]')
        ) {
          return false;
        }
        const activeEl = document.activeElement;
        const rowTaskId = activeEl?.getAttribute('data-task-id') ?? null;
        const rowTask = rowTaskId ? allTasks.find((t) => t.id === rowTaskId) : undefined;
        return canTriggerNewBelowSelection(activeEl, {
          isReadOnly: activeRouteReadOnly || (rowTaskId ? isTaskReadOnly(rowTaskId) : false),
          isTrashed:
            activeRoute.kind === 'trash' ||
            activeRoute.kind === 'logbook' ||
            Boolean(rowTask?.trashed_at),
        });
      },
      handler: () => {
        const focusedTaskId = document.activeElement?.getAttribute('data-task-id') ?? null;
        const focusedTask = focusedTaskId
          ? allTasks.find((t) => t.id === focusedTaskId)
          : undefined;
        if (
          activeRoute.kind === 'project' &&
          !activeRouteReadOnly &&
          focusedTask?.parent &&
          'project' in focusedTask.parent &&
          focusedTask.parent.project.project_id === activeRoute.id
        ) {
          const focusedHeadingId = focusedTask.parent.project.heading_id;
          if (
            focusedHeadingId &&
            !archivedHeadingIds.has(focusedHeadingId) &&
            quickEntryHeadings.some(
              (h) => h.id === focusedHeadingId && h.project_id === activeRoute.id,
            )
          ) {
            openQuickEntryModal(
              buildQuickEntryContextForRoute(activeRoute, {
                todayIso,
                knownTags: quickEntryTags,
                headingId: focusedHeadingId,
              }),
            );
            return;
          }
          openQuickEntryModal(
            buildQuickEntryContextForRoute(activeRoute, {
              todayIso,
              knownTags: quickEntryTags,
            }),
          );
          return;
        }
        openQuickEntryModal(null);
      },
    });

    if (desktopRuntime) {

      keyboard.register({
        id: 'new-project',
        keys: 'Alt+Mod+n',
        when: noOverlayOpen,
        handler: () => void openSidebarCreator('project'),
      });

      keyboard.register({
        id: 'new-heading',
        keys: 'Shift+Mod+n',
        when: () => noOverlayOpen() && activeRoute.kind === 'project',
        handler: () => requestProjectAddHeading(),
      });

      keyboard.register({
        id: 'add-checklist',
        keys: 'Shift+Mod+c',
        when: noOverlayOpen,
        handler: () => {
          const activeId = getActiveTaskIdForDesktopShortcut();
          if (activeId) {
            editingTaskId = activeId;
          }
        },
      });

      keyboard.register({
        id: 'schedule-today',
        keys: 'Mod+t',
        when: noOverlayOpen,
        handler: () => {
          if (selectionStore.count > 1) {
            void handleBatchWhen({ scheduled: todayIso }, false);
            return;
          }
          const activeId = getActiveTaskIdForDesktopShortcut();
          if (activeId) {
            void handleEditorSelectWhen(activeId, { scheduled: todayIso }, false);
          }
        },
      });

      keyboard.register({
        id: 'schedule-evening',
        keys: 'Mod+e',
        when: noOverlayOpen,
        handler: () => {
          if (selectionStore.count > 1) {
            void handleBatchEvening();
            return;
          }
          const activeId = getActiveTaskIdForDesktopShortcut();
          if (activeId) {
            void handleMoveToEvening(activeId);
          }
        },
      });

      keyboard.register({
        id: 'schedule-anytime',
        keys: 'Mod+r',
        when: noOverlayOpen,
        handler: () => {
          if (selectionStore.count > 1) {
            void handleBatchWhen('active', false);
            return;
          }
          const activeId = getActiveTaskIdForDesktopShortcut();
          if (activeId) {
            void handleEditorSelectWhen(activeId, 'active', false);
          }
        },
      });

      keyboard.register({
        id: 'schedule-someday',
        keys: 'Mod+o',
        when: noOverlayOpen,
        handler: () => {
          if (selectionStore.count > 1) {
            void handleBatchWhen('someday', false);
            return;
          }
          const activeId = getActiveTaskIdForDesktopShortcut();
          if (activeId) {
            void handleEditorSelectWhen(activeId, 'someday', false);
          }
        },
      });

      keyboard.register({
        id: 'edit-deadline',
        keys: 'Shift+Mod+d',
        when: noOverlayOpen,
        handler: () => {
          const activeId = getActiveTaskIdForDesktopShortcut();
          if (activeId) {
            editingTaskId = activeId;
          }
        },
      });

      keyboard.register({
        id: 'edit-repeat',
        keys: 'Shift+Mod+r',
        when: noOverlayOpen,
        handler: () => {
          const activeId = getActiveTaskIdForDesktopShortcut();
          if (activeId) {
            editingTaskId = activeId;
          }
        },
      });

      keyboard.register({
        id: 'edit-tags',
        keys: 'Shift+Mod+t',
        when: noOverlayOpen,
        handler: () => {
          const activeId = getActiveTaskIdForDesktopShortcut();
          if (activeId) {
            editingTaskId = activeId;
          } else {
            openTagManager();
          }
        },
      });

      keyboard.register({
        id: 'complete-task',
        keys: 'Mod+k',
        when: noOverlayOpen,
        handler: () => {
          if (selectionStore.count > 1) {
            void handleBatchDone();
            return;
          }
          const activeId = getActiveTaskIdForDesktopShortcut();
          if (activeId) {
            void handleToggleComplete(activeId);
          }
        },
      });

      keyboard.register({
        id: 'cancel-task',
        keys: 'Alt+Mod+k',
        when: noOverlayOpen,
        handler: () => {
          const activeId = getActiveTaskIdForDesktopShortcut();
          if (activeId) {
            void handleEditorToggleCancel(activeId);
          }
        },
      });

      keyboard.register({
        id: 'move-task',
        keys: 'Shift+Mod+m',
        when: noOverlayOpen,
        handler: () => {
          const activeId = getActiveTaskIdForDesktopShortcut();
          if (activeId) {
            editingTaskId = activeId;
          }
        },
      });

      keyboard.register({
        id: 'duplicate-task',
        keys: 'Mod+d',
        when: noOverlayOpen,
        handler: () => {
          if (selectionStore.count > 1) {
            void handleBatchDuplicate();
            return;
          }
          const activeId = getActiveTaskIdForDesktopShortcut();
          if (activeId) {
            void handleEditorDuplicate(activeId);
          }
        },
      });

      keyboard.register({
        id: 'reorder-up',
        keys: 'Mod+ArrowUp',
        when: noOverlayOpen,
        handler: () => void handleDesktopReorder('up'),
      });

      keyboard.register({
        id: 'reorder-down',
        keys: 'Mod+ArrowDown',
        when: noOverlayOpen,
        handler: () => void handleDesktopReorder('down'),
      });

      keyboard.register({
        id: 'show-parent-list',
        keys: 'Mod+l',
        when: noOverlayOpen,
        handler: () => handleDesktopShowParentList(),
      });
    }

    const detach = keyboard.attach(window);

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

    const handleTypeToSearch = (event: KeyboardEvent): void => {
      if (
        !shouldTriggerTypeToSearch(event, {
          isBlocked:
            viewport.isMobile ||
            quickFindOpen ||
            Boolean(editingTaskId) ||
            tagManagerOpen ||
            shortcutsHubOpen ||
            preferencesOpen ||
            quickEntryOpen ||
            getSurfaceStackSize() > 0,
        })
      ) {
        return;
      }
      event.preventDefault();
      openQuickFindWithSeed(event.key);
    };
    window.addEventListener('keydown', handleTypeToSearch);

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
    let unsubscribeEngine: (() => void) | null = null;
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
        const [, previewApplied] = await Promise.all([
          ready,
          preview.then((value) => {
            if (disposed || !value) return false;
            engineUserId = value.userId;
            applySnapshot(value.snapshot);
            initialHydrated = true;
            window.clearTimeout(skeletonTimer);
            return true;
          }),
        ]);
        if (disposed) {
          // The sync wrapper may have opened its outbox after the initial close.
          await client.close();
          return;
        }
        engineUserId = client.getUserId();
        let changedDuringBoot = false;
        unsubscribeEngine = client.subscribe(() => {
          if (engineReady) void refreshSnapshot();
          else changedDuringBoot = true;
        });
        // Use the IDB snapshot unless an engine event invalidates it during boot.
        let countsOnly = previewApplied;
        do {
          if (changedDuringBoot) countsOnly = false;
          changedDuringBoot = false;
          await updateSnapshot(client, countsOnly);
          if (disposed) return;
        } while (changedDuringBoot || snapshotUserId !== activeUserId);

        initialHydrated = true;
        engineError = null;
        engineClient = client;
        engineReady = true;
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
        if (!disposed) {
          engineError = err instanceof Error ? err.message : String(err);
        }
      } finally {
        window.clearTimeout(skeletonTimer);
      }
    })();

    return () => {
      disposed = true;
      snapshotGeneration += 1;
      window.clearTimeout(skeletonTimer);
      window.removeEventListener('opending:deeplink', handleDeepLinkDomEvent);
      unlistenTauriDeepLink?.();
      window.removeEventListener('popstate', handlePopState);
      stopOnlineSync();
      swController?.dispose();
      window.removeEventListener('keydown', handleTypeToSearch);
      detach();
      unsubscribeScopeRevoked();
      unsubscribeEngine?.();
      void client.close();
      engineClient = null;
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
      onSelectAssignee={handleEditorSelectAssignee}
      onSaveContent={handleSaveTaskContent}
      onToggleComplete={handleToggleComplete}
      onSelectWhen={handleEditorSelectWhen}
      onClearWhen={handleEditorClearWhen}
      onSelectDeadline={handleEditorSelectDeadline}
      onMoveTask={handleEditorMoveTask}
      onCreateProjectAndMove={handleEditorCreateProjectAndMove}
      onToggleTag={handleEditorToggleTag}
      onCreateAndAttachTag={handleEditorCreateAndAttachTag}
      onCreateAndAttachTags={handleEditorCreateAndAttachTags}
      onSetEffort={handleEditorSetEffort}
      onSetReminder={handleEditorSetReminder}
      onSaveRepeat={handleEditorSaveRepeat}
      onPauseRepeat={handleEditorPauseRepeat}
      onStopRepeat={handleEditorStopRepeat}
      onDuplicate={handleEditorDuplicate}
      onConvertToProject={handleEditorConvertToProject}
      onToggleCancel={handleEditorToggleCancel}
      onTrash={handleEditorTrash}
      onUndo={handleUndo}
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
      onToggleComplete={(id) => void handleToggleComplete(id)}
      onMoveToEvening={handleMoveToEvening}
      onMoveToDaytime={handleMoveToDaytime}
      onScheduleInboxTask={handleInboxSchedule}
      onRestoreTask={handleRestoreTask}
      onSelectTag={(tag) => navigateTo({ kind: 'global-tag', tag })}
      onOpenProject={(id) => navigateTo({ kind: 'project', id })}
      onOpenArea={(id) => navigateTo({ kind: 'area', id })}
      onNavigateRow={handleNavigateRow}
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
      onSaveContent={handleSaveTaskContent}
      onToggleComplete={handleToggleComplete}
      onSelectWhen={handleEditorSelectWhen}
      onClearWhen={handleEditorClearWhen}
      onSelectDeadline={handleEditorSelectDeadline}
      onMoveTask={handleEditorMoveTask}
      onCreateProjectAndMove={handleEditorCreateProjectAndMove}
      onToggleTag={handleEditorToggleTag}
      onCreateAndAttachTag={handleEditorCreateAndAttachTag}
      onSetEffort={handleEditorSetEffort}
      onSetReminder={handleEditorSetReminder}
      onSaveRepeat={handleEditorSaveRepeat}
      onPauseRepeat={handleEditorPauseRepeat}
      onStopRepeat={handleEditorStopRepeat}
      onDuplicate={handleEditorDuplicate}
      onConvertToProject={handleEditorConvertToProject}
      onToggleCancel={handleEditorToggleCancel}
      onTrash={handleEditorTrash}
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
      onToggleComplete={(id) => void handleToggleComplete(id)}
      onCompleteAndLog={(id) => void handleMobileCompleteAndLog(id)}
      onMoveToEvening={(id) => void handleMoveToEvening(id)}
      onScheduleTask={handleMobileSwipeSchedule}
      onToggleSwipeWhen={(id) => (mobileSwipeWhenTaskId = id)}
      onTouchDrop={handleMobileTouchDrop}
      onRestoreTask={handleRestoreTask}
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
      onCreateProject={handleCreateProject}
      onCreateArea={handleCreateArea}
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
      onCreateProject={handleCreateProject}
      onCreateArea={handleCreateArea}
      onToggleTheme={toggleThemeMode}
      onOpenManageTags={() => openTagManager()}
      onOpenShortcuts={() => openShortcutsHub()}
      onOpenPreferences={toggleOptions}
      onDropTask={(target, ids) => void handleSidebarDrop(target, ids)}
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
          canDropOnRow,
          onReorderRow: handleReorderRow,
          onDropHeading: handleDropHeading,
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
            projectReadOnly={activeRouteReadOnly}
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
              handleProjectNotesChange(notes, projectId, originScope)}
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
              onBack={() => (shortcutsHubOpen = false)}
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
              onBack={() => (tagManagerOpen = false)}
              onCreateTag={handleTagManagerCreate}
              onUpdateTag={handleTagManagerUpdate}
              onDeleteTag={handleTagManagerDelete}
              onOpenTag={(tagName) => {
                tagManagerOpen = false;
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
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onScheduleTask={handleInboxSchedule}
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
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onMoveToEvening={handleMoveToEvening}
            onMoveToDaytime={handleMoveToDaytime}
            onCreateEveningTask={handleCreateEveningTask}
            onLogCompleted={handleLogCompleted}
            onRescheduleCarriedOver={handleRescheduleCarriedOver}
            onDropDaytime={(ids) => void handleDropDaytime(ids)}
            onDropEvening={(ids) => void moveTasksToTodaySlot(ids, true)}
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
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onPlanOnDate={handlePlanOnDate}
            onDropOnDate={(dateIso, ids) => void handleDropOnDate(dateIso, ids)}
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
            onToggleComplete={(id) => void handleToggleComplete(id)}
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
            onToggleComplete={(id) => void handleToggleComplete(id)}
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
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onLogCompleted={handleLogCompleted}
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
              isTargetContainerReadOnly({
                project: { project_id: heading.project_id, heading_id: null },
              })}
            isTaskReadOnly={(task) => isTaskReadOnly(task.id)}
            onRestoreTask={handleRestoreTask}
            onRestoreHeading={handleRestoreHeading}
            onEmptyTrash={handleEmptyTrash}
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
            onPushUndo={handlePushUndo}
            onUndoEntry={handleUndoEntry}
            {canEditProject}
            onSaveProjectTitle={handleSaveProjectTitle}
            onSaveProjectNotes={handleSaveProjectNotes}
            onToggleComplete={(id) => void handleToggleComplete(id)}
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
            onToggleComplete={(id) => void handleToggleComplete(id)}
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
            onToggleComplete={(id) => void handleToggleComplete(id)}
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
              inviteToken ? dismissInviteView : shortcutsHubOpen ? () => (shortcutsHubOpen = false)
                : tagManagerOpen ? () => (tagManagerOpen = false) : undefined,
            )}
          </div>
        {/snippet}
        </svelte:boundary>
      </div>
    </div>

    {#if !viewport.isMobile}
      <BatchDock
        selectedCount={selectionStore.count}
        {canUndo}
        {todayIso}
        areas={allAreas}
        projects={allProjects}
        headings={allHeadings}
        currentStartDate={primarySelectedStartDate}
        currentPlanning={primarySelectedPlan?.planning}
        currentEvening={primarySelectedPlan?.evening_intent ?? false}
        currentParent={primarySelectedTask?.parent ?? null}
        onNewTask={() => openQuickEntryModal(null)}
        onBatchWhen={handleBatchWhen}
        onBatchClearWhen={handleBatchClearWhen}
        onBatchEvening={handleBatchEvening}
        onBatchMove={handleBatchMove}
        onCreateProjectAndMove={handleBatchCreateProjectAndMove}
        onBatchDone={handleBatchDone}
        onBatchDuplicate={handleBatchDuplicate}
        onBatchTrash={handleBatchTrash}
        onUndo={handleUndo}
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
          onBatchWhen={handleMobileBatchWhen}
          onBatchClearWhen={() => handleMobileBatchWhen('active', false)}
          onBatchEvening={handleMobileBatchEvening}
          onBatchMove={handleMobileBatchMove}
          onBatchCreateProjectAndMove={handleMobileBatchCreateProjectAndMove}
          onBatchComplete={handleMobileBatchComplete}
          onBatchTrash={handleMobileBatchTrash}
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
    bind:open={quickFindOpen}
    tasks={allTasks}
    projects={allProjects}
    areas={allAreas}
    tags={allTags}
    {archivedHeadingIds}
    commands={mobileSearchCommands}
    onNavigate={navigateTo}
    onSelectTask={(task) => void handleMobileSearchSelectTask(task)}
    onClose={() => (quickFindInitialQuery = '')}
  />
{:else}
  <CommandPalette
    bind:open={quickFindOpen}
    initialQuery={quickFindInitialQuery}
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
    onClose={() => (quickFindInitialQuery = '')}
  />
{/if}

<FloatingSurface
  bind:open={scheduleOpen}
  anchor={scheduleAnchor}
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
        scheduleOpen = false;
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
        scheduleOpen = false;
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
        scheduleOpen = false;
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
        scheduleOpen = false;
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
    bind:open={optionsOpen}
    anchor={optionsAnchor}
    activeView={mobileViewId}
    project={activeMobileProject}
    options={mobileOptionsState}
    testId="options-surface"
    onClose={closeOptions}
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
    onProjectAction={(action) => void handleMobileProjectAction(action)}
    onOpenThemePicker={(anchorEl) => {
      nestedThemeAnchor = anchorEl;
      nestedThemeOpen = !nestedThemeOpen;
    }}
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
    bind:open={mobileShell.quickEntryOpen}
    engine={engineClient}
    snapshot={quickEntrySnapshot}
    {todayIso}
    headings={quickEntryHeadings}
    tags={quickEntryTags}
    initialContext={mobileQuickEntryInitialContext}
    onClose={() => {
      mobileShell.quickEntryOpen = false;
      quickEntryContextOverride = null;
    }}
    onCommitted={(count) => {
      capturePreset = 'inbox';
      void refreshSnapshot();
      toast.show(count === 1 ? 'Captured to-do' : `Captured ${count} to-dos`);
    }}
  />
{:else}
  <FloatingSurface
    bind:open={optionsOpen}
    anchor={optionsAnchor}
    align="end"
    label="Preferences"
    mobileTitle="Preferences"
    testId="options-surface"
    onClose={closeOptions}
  >
    <div class="surface-stack">
      <button
        bind:this={nestedThemeAnchor}
        type="button"
        class="surface-action-row"
        data-testid="nested-theme-trigger"
        onclick={() => (nestedThemeOpen = !nestedThemeOpen)}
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
  bind:open={nestedThemeOpen}
  anchor={nestedThemeAnchor}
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
        nestedThemeOpen = false;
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
        nestedThemeOpen = false;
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
        nestedThemeOpen = false;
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
  bind:open={tagsSurfaceOpen}
  anchor={tagsAnchor}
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
          onclick={() => {
            navigateTo({ kind: 'global-tag', tag: tag.name });
            tagsSurfaceOpen = false;
          }}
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

{#if shareSheetOpen && shareSheetTarget}
  {#await import('./features/sharing/ShareSheet.svelte')}
    {@render loadingSurface(`Share ${shareSheetTarget.resourceName}`, () => (shareSheetOpen = false), shareSheetAnchor)}
  {:then { default: ShareSheet }}
    <ShareSheet
      bind:open={shareSheetOpen}
      anchor={shareSheetAnchor}
      resourceType={shareSheetTarget.resourceType}
      resourceId={shareSheetTarget.resourceId}
      resourceName={shareSheetTarget.resourceName}
      parentAreaId={shareSheetTarget.parentAreaId}
      onRequireAuth={() => authStore.openAuthSheet()}
      onLeftResource={() => {
        shareSheetOpen = false;
        selectBuiltIn('today');
      }}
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

{#if preferencesOpen}
  {#await import('./features/preferences/PreferencesView.svelte')}
    {@render loadingSurface('Preferences', closePreferencesView)}
  {:then { default: PreferencesView }}
    <PreferencesView
      presentation="modal"
      initialCategory={preferencesInitialCategory}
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
