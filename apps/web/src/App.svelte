<script lang="ts">
  import { onMount, tick, type Snippet } from 'svelte';
  import {
    extractChecklistItems,
    TaskRowWithPeek,
    type ChecklistItemEntity,
  } from './features/checklists';
  import { AreaView, ProjectView } from './features/projects';
  import { Sidebar, type SidebarDropTarget } from './features/sidebar';
  import {
    AnytimeView,
    buildPlanMap,
    extractHeadings,
    extractRepeatTemplates,
    extractTags,
    InboxView,
    isTaskInToday,
    isTaskOverdue,
    LogbookView,
    offsetIsoDate,
    routeLabel,
    SomedayView,
    SpecialViews,
    TodayView,
    TrashView,
    UpcomingView,
    viewRouter,
    type AppRoute,
    type BuiltInViewKind,
    type CalendarEvent,
    type HeadingEntity,
    type LogMode,
    type ProcessedInboxItem,
    type RepeatTemplateEntity,
    type TagEntity,
    type TaskRowContext,
  } from './features/views';
  import {
    createEngineClient,
    localTodayIso,
    type Area,
    type EngineClient,
    type OrderEntry,
    type PlanningBucket,
    type Project,
    type Snapshot,
    type Task,
    type UserTaskPlan,
    type ViewCounts,
  } from './lib/engine';
  import Icon from './lib/icons/Icon.svelte';
  import { createKeyboardRouter } from './lib/keyboard/router';
  import FloatingSurface from './lib/ui/FloatingSurface.svelte';
  import Toast from './lib/ui/Toast.svelte';
  import { theme } from './lib/ui/theme.svelte';
  import { toast } from './lib/ui/toastStore.svelte';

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
    /** Extension slot for M1-6 interactive task row / inline editor */
    taskRow?: Snippet<[TaskRowContext]>;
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
    taskRow,
    mobileHeader,
    mobileTabbar,
    calendarSlot,
    calendarEvents = [],
  }: Props = $props();

  let drawerOpen = $state(false);
  let scrolled = $state(false);
  let quickFindQuery = $state('');

  let quickFindOpen = $state(false);
  let optionsOpen = $state(false);
  let nestedThemeOpen = $state(false);
  let scheduleOpen = $state(false);
  let tagsSurfaceOpen = $state(false);
  let shortcutsSurfaceOpen = $state(false);

  let quickFindAnchor = $state<HTMLElement | null>(null);
  let optionsAnchor = $state<HTMLElement | null>(null);
  let nestedThemeAnchor = $state<HTMLButtonElement | null>(null);
  let scheduleAnchor = $state<HTMLElement | null>(null);
  let tagsAnchor = $state<HTMLElement | null>(null);
  let shortcutsAnchor = $state<HTMLElement | null>(null);
  let captureInputEl = $state<HTMLInputElement | null>(null);

  let engineClient = $state<EngineClient | null>(null);
  let engineReady = $state(false);
  let engineError = $state<string | null>(null);
  let engineUserId = $state('');

  let captureTitle = $state('');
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
  let allRepeatTemplates = $state<RepeatTemplateEntity[]>([]);
  let engineCounts = $state<ViewCounts>({
    inbox: 0,
    today: 0,
    upcoming: 0,
    anytime: 0,
    someday: 0,
    logbook: 0,
    trash: 0,
  });

  let groupTodayByProject = $state(false);
  let logMode = $state<LogMode>('manual');
  let calendarVisible = $state(true);
  let processedInboxItems = $state<ProcessedInboxItem[]>([]);
  let newTagName = $state('');

  const todayIso = $derived(localTodayIso());
  const activeRoute = $derived(viewRouter.current);

  const projectById = $derived(new Map(allProjects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(allAreas.map((a) => [a.id, a])));
  const planByTask = $derived(buildPlanMap(allPlans, engineUserId || undefined));

  const overdueTodayCount = $derived(
    allTasks.filter((task) => {
      const plan = planByTask.get(task.id);
      return isTaskInToday(task, plan, todayIso) && isTaskOverdue(task, plan, todayIso);
    }).length,
  );

  const activeTitle = $derived(
    routeLabel(viewRouter.current, {
      projectTitle: (id) => projectById.get(id)?.title,
      areaName: (id) => areaById.get(id)?.name,
    }),
  );

  const showQuickCapture = $derived(
    viewRouter.current.kind !== 'logbook' && viewRouter.current.kind !== 'trash',
  );

  const capturePlaceholder = $derived.by(() => {
    const r = viewRouter.current;
    if (r.kind === 'inbox') return 'Add a task to Inbox…';
    if (r.kind === 'project') {
      const p = projectById.get(r.id);
      return p ? `Add a task to ${p.title}…` : 'Add a task to Project…';
    }
    if (r.kind === 'area') {
      const a = areaById.get(r.id);
      return a ? `Add a task to ${a.name}…` : 'Add a task to Area…';
    }
    return 'Add a task to Inbox…';
  });

  const quickFindItems = $derived.by(() => {
    const q = quickFindQuery.trim().toLowerCase();
    const builtIns: Array<{ label: string; meta: string; route: AppRoute }> = [
      { label: 'Inbox', meta: 'List', route: { kind: 'inbox' } },
      { label: 'Today', meta: 'List', route: { kind: 'today' } },
      { label: 'Upcoming', meta: 'List', route: { kind: 'upcoming' } },
      { label: 'Anytime', meta: 'List', route: { kind: 'anytime' } },
      { label: 'Someday', meta: 'List', route: { kind: 'someday' } },
      { label: 'Logbook', meta: 'List', route: { kind: 'logbook' } },
      { label: 'Trash', meta: 'List', route: { kind: 'trash' } },
      { label: 'Tomorrow', meta: 'Special', route: { kind: 'tomorrow' } },
      { label: 'Deadlines', meta: 'Special', route: { kind: 'deadlines' } },
      { label: 'Repeating', meta: 'Special', route: { kind: 'repeating' } },
      { label: 'All Projects', meta: 'Special', route: { kind: 'all-projects' } },
      { label: 'Logged Projects', meta: 'Special', route: { kind: 'logged-projects' } },
    ];
    const areaEntries = allAreas.map((a) => ({
      label: a.name,
      meta: 'Area',
      route: { kind: 'area', id: a.id } as AppRoute,
    }));
    const projectEntries = allProjects
      .filter((p) => !p.trashed_at)
      .map((p) => ({
        label: p.title,
        meta: 'Project',
        route: { kind: 'project', id: p.id } as AppRoute,
      }));
    const tagEntries = allTags.map((t) => ({
      label: `#${t.name}`,
      meta: 'Tag',
      route: { kind: 'global-tag', tag: t.name } as AppRoute,
    }));
    const combined = [...builtIns, ...areaEntries, ...projectEntries, ...tagEntries];
    if (!q) return combined.slice(0, 12);
    return combined.filter(
      (item) => item.label.toLowerCase().includes(q) || item.meta.toLowerCase().includes(q),
    );
  });

  function navigateTo(route: AppRoute): void {
    viewRouter.navigate(route);
    drawerOpen = false;
  }

  function selectBuiltIn(kind: BuiltInViewKind): void {
    navigateTo({ kind });
  }

  async function refreshSnapshot(): Promise<void> {
    if (!engineClient || !engineReady) return;
    const [viewSnap, exportedJson] = await Promise.all([
      engineClient.queryView({ view: 'all', today: todayIso }),
      engineClient.exportJson(),
    ]);
    const full = JSON.parse(exportedJson) as Snapshot;
    allTasks = full.tasks;
    allPlans = full.user_task_plans;
    allProjects = full.projects;
    allAreas = full.areas;
    allTags = extractTags(full.tags);
    allHeadings = extractHeadings(full.headings);
    allChecklistItems = extractChecklistItems(full.checklist_items);
    allOrderEntries = full.order_entries;
    allRepeatTemplates = extractRepeatTemplates(full.repeat_templates);
    engineCounts = viewSnap.counts;
  }

  async function focusQuickCapture(): Promise<void> {
    if (!showQuickCapture) {
      viewRouter.navigate('inbox');
      await tick();
    }
    captureInputEl?.focus();
  }

  async function handleQuickCapture(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const raw = captureTitle.trim();
    if (!raw || !engineClient || !engineReady || captureBusy) return;

    captureBusy = true;
    try {
      const parsed = await engineClient.parseQuickEntry(raw, todayIso);
      const taskId = crypto.randomUUID();
      const title = parsed.title.trim() || raw;

      let planning: PlanningBucket | null = parsed.planning;
      let eveningIntent = parsed.evening_intent;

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
      const parent =
        route.kind === 'project'
          ? { project: { project_id: route.id, heading_id: null } }
          : route.kind === 'area'
            ? { area: route.id }
            : null;
      const processing = parent !== null || planning !== null ? 'processed' : 'inbox';

      await engineClient.dispatch({
        type: 'create_task',
        task_id: taskId,
        title,
        notes: '',
        processing,
        parent,
        deadline: parsed.deadline,
        effort_minutes: parsed.effort_minutes,
        assignee_id: null,
        source_url: null,
        tag_ids: [],
      });

      if (planning !== null) {
        await engineClient.dispatch({
          type: 'assign_personal_plan',
          user_id: engineClient.getUserId(),
          task_id: taskId,
          planning,
          evening_intent: eveningIntent,
          today_order: 'unchanged',
        });
      }

      captureTitle = '';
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

  async function handleToggleComplete(taskId: string): Promise<void> {
    if (!engineClient || !engineReady) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const isCompleted = task.lifecycle.status === 'completed';
    try {
      if (isCompleted) {
        await engineClient.dispatch({ type: 'reopen_task', task_id: taskId });
      } else {
        await engineClient.dispatch({
          type: 'complete_task',
          task_id: taskId,
          completed_by: engineClient.getUserId(),
        });
        if (logMode === 'immediate') {
          await engineClient.dispatch({
            type: 'log_completed',
            task_ids: [taskId],
            project_ids: [],
          });
        }
      }
      await refreshSnapshot();
      toast.show(isCompleted ? `Reopened "${task.title}"` : `Completed "${task.title}"`);
    } catch (err) {
      toast.show(`Update failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  function formatError(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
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
        user_id: engineClient.getUserId(),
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

  async function moveTasksToTodaySlot(taskIds: string[], evening: boolean): Promise<void> {
    if (!engineClient || !engineReady || taskIds.length === 0) return;
    const matchedTasks = taskIds
      .map((id) => allTasks.find((t) => t.id === id))
      .filter((t): t is Task => t !== undefined);
    if (matchedTasks.length === 0) return;

    try {
      for (const task of matchedTasks) {
        if (task.processing === 'inbox') {
          await engineClient.dispatch({
            type: 'move_task',
            task_id: task.id,
            parent: task.parent,
            processing: 'processed',
          });
        }
        await engineClient.dispatch({
          type: 'assign_personal_plan',
          user_id: engineClient.getUserId(),
          task_id: task.id,
          planning: { scheduled: todayIso },
          evening_intent: evening,
          today_order: 'unchanged',
        });
      }
      await refreshSnapshot();
      const targetLabel = evening ? 'This Evening' : 'Daytime';
      if (matchedTasks.length === 1) {
        toast.show(`Moved "${matchedTasks[0]!.title}" to ${targetLabel}`);
      } else {
        toast.show(`Moved ${matchedTasks.length} items to ${targetLabel}`);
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

  async function handleCreateEveningTask(title: string): Promise<void> {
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
        user_id: engineClient.getUserId(),
        task_id: taskId,
        planning: { scheduled: todayIso },
        evening_intent: true,
        today_order: 'unchanged',
      });
      await refreshSnapshot();
      toast.show(`Added "${title}" to This Evening`);
    } catch (err) {
      toast.show(`Save failed: ${formatError(err)}`);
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
        user_id: engineClient.getUserId(),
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
    try {
      await engineClient.dispatch({ type: 'restore_task', task_id: taskId });
      await refreshSnapshot();
      toast.show('Restored from Trash');
    } catch (err) {
      toast.show(`Restore failed: ${formatError(err)}`);
    }
  }

  async function handleEmptyTrash(taskIds: string[]): Promise<void> {
    if (!engineClient || !engineReady || taskIds.length === 0) return;
    try {
      for (const id of taskIds) {
        await engineClient.dispatch(
          { type: 'purge_trashed', target: { task: id } },
          { capabilities: { allow_permanent_purge: true } },
        );
      }
      await refreshSnapshot();
      toast.show(`Emptied ${taskIds.length} ${taskIds.length === 1 ? 'item' : 'items'} from Trash`);
    } catch (err) {
      toast.show(`Empty Trash failed: ${formatError(err)}`);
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
      viewRouter.openArea(areaId);
      toast.show(`Created area "${payload.name}"`);
    } catch (err) {
      toast.show(`Create area failed: ${formatError(err)}`);
    }
  }

  async function handleCreateTag(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const clean = newTagName.trim().replace(/^#/, '');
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

  async function handleSidebarDrop(
    target: SidebarDropTarget,
    taskIds: string[],
  ): Promise<void> {
    if (!engineClient || !engineReady || taskIds.length === 0) return;
    try {
      const logbookIds: string[] = [];
      for (const taskId of taskIds) {
        const task = allTasks.find((t) => t.id === taskId);
        if (!task) continue;
        if (target.kind === 'trash') {
          await engineClient.dispatch({ type: 'trash_task', task_id: taskId });
        } else if (target.kind === 'logbook') {
          if (task.lifecycle.status === 'open') {
            await engineClient.dispatch({
              type: 'complete_task',
              task_id: taskId,
              completed_by: engineClient.getUserId(),
            });
          }
          logbookIds.push(taskId);
        } else if (target.kind === 'inbox') {
          await engineClient.dispatch({
            type: 'move_task',
            task_id: taskId,
            parent: null,
            processing: 'inbox',
          });
        } else if (target.kind === 'today') {
          await engineClient.dispatch({
            type: 'move_task',
            task_id: taskId,
            parent: task.parent,
            processing: 'processed',
          });
          await engineClient.dispatch({
            type: 'assign_personal_plan',
            user_id: engineClient.getUserId(),
            task_id: taskId,
            planning: { scheduled: todayIso },
            evening_intent: false,
            today_order: 'unchanged',
          });
        } else if (target.kind === 'upcoming') {
          await engineClient.dispatch({
            type: 'move_task',
            task_id: taskId,
            parent: task.parent,
            processing: 'processed',
          });
          await engineClient.dispatch({
            type: 'assign_personal_plan',
            user_id: engineClient.getUserId(),
            task_id: taskId,
            planning: { scheduled: offsetIsoDate(todayIso, 1) },
            evening_intent: false,
            today_order: 'unchanged',
          });
        } else if (target.kind === 'anytime') {
          await engineClient.dispatch({
            type: 'move_task',
            task_id: taskId,
            parent: task.parent,
            processing: 'processed',
          });
          await engineClient.dispatch({
            type: 'assign_personal_plan',
            user_id: engineClient.getUserId(),
            task_id: taskId,
            planning: 'active',
            evening_intent: false,
            today_order: 'unchanged',
          });
        } else if (target.kind === 'someday') {
          await engineClient.dispatch({
            type: 'move_task',
            task_id: taskId,
            parent: task.parent,
            processing: 'processed',
          });
          await engineClient.dispatch({
            type: 'assign_personal_plan',
            user_id: engineClient.getUserId(),
            task_id: taskId,
            planning: 'someday',
            evening_intent: false,
            today_order: 'unchanged',
          });
        } else if (target.kind === 'area') {
          await engineClient.dispatch({
            type: 'move_task',
            task_id: taskId,
            parent: { area: target.id },
            processing: 'processed',
          });
        } else if (target.kind === 'project') {
          await engineClient.dispatch({
            type: 'move_task',
            task_id: taskId,
            parent: { project: { project_id: target.id, heading_id: null } },
            processing: 'processed',
          });
        }
      }
      if (logbookIds.length > 0) {
        await engineClient.dispatch({
          type: 'log_completed',
          task_ids: logbookIds,
          project_ids: [],
        });
      }
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Move failed: ${formatError(err)}`);
    }
  }

  async function handleDropOnDate(dateIso: string, taskIds: string[]): Promise<void> {
    if (!engineClient || !engineReady || taskIds.length === 0) return;
    try {
      for (const taskId of taskIds) {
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
          user_id: engineClient.getUserId(),
          task_id: taskId,
          planning: { scheduled: dateIso },
          evening_intent: false,
          today_order: 'unchanged',
        });
      }
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Schedule failed: ${formatError(err)}`);
    }
  }

  function toggleFocusMode(): void {
    const enabled = viewRouter.toggleFocusMode();
    toast.show(enabled ? 'Focus Mode enabled' : 'Sidebar restored');
  }

  function toggleThemeMode(): void {
    const next = theme.toggle();
    toast.show(next === 'graphite' ? 'Switched to Graphite Dark' : 'Switched to Calm Paper');
  }

  function handleScroll(event: Event): void {
    const el = event.currentTarget as HTMLDivElement | null;
    scrolled = (el?.scrollTop ?? 0) > 8;
  }

  function closeOptions(): void {
    optionsOpen = false;
    nestedThemeOpen = false;
  }

  function toggleQuickFind(trigger: HTMLElement | null = null): void {
    if (quickFindOpen && (trigger === null || quickFindAnchor === trigger)) {
      quickFindOpen = false;
      return;
    }
    quickFindAnchor = trigger;
    quickFindQuery = '';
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

  function toggleTagsSurface(trigger: HTMLElement | null = null): void {
    if (tagsSurfaceOpen && (trigger === null || tagsAnchor === trigger)) {
      tagsSurfaceOpen = false;
      return;
    }
    tagsAnchor = trigger;
    tagsSurfaceOpen = true;
  }

  function toggleShortcutsSurface(trigger: HTMLElement | null = null): void {
    if (shortcutsSurfaceOpen && (trigger === null || shortcutsAnchor === trigger)) {
      shortcutsSurfaceOpen = false;
      return;
    }
    shortcutsAnchor = trigger;
    shortcutsSurfaceOpen = true;
  }

  $effect(() => {
    if (!optionsOpen && nestedThemeOpen) {
      nestedThemeOpen = false;
    }
  });

  onMount(() => {
    const keyboard = createKeyboardRouter();

    keyboard.register({
      id: 'toggle-focus',
      keys: 'f',
      handler: () => toggleFocusMode(),
    });

    keyboard.register({
      id: 'toggle-theme',
      keys: 't',
      handler: () => toggleThemeMode(),
    });

    keyboard.register({
      id: 'quick-find',
      keys: ['Mod+k', '/'],
      handler: () => toggleQuickFind(),
    });

    keyboard.register({
      id: 'open-schedule',
      keys: 's',
      handler: () => toggleSchedule(),
    });

    keyboard.register({
      id: 'log-completed-sweep',
      keys: 'Mod+Shift+y',
      handler: () => {
        const unlogged = allTasks
          .filter((t) => !t.trashed_at && !t.logged_at && t.lifecycle.status !== 'open')
          .map((t) => t.id);
        if (unlogged.length > 0) {
          void handleLogCompleted(unlogged);
        }
      },
    });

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
        handler: () => selectBuiltIn(kind),
      });
    });

    const detach = keyboard.attach(window);

    let disposed = false;
    let unsubscribeEngine: (() => void) | null = null;
    const client = createEngineClient();
    engineClient = client;

    void (async () => {
      try {
        await client.init();
        if (disposed) {
          await client.close();
          return;
        }
        engineUserId = client.getUserId();
        engineReady = true;
        engineError = null;
        unsubscribeEngine = client.subscribe(() => {
          void refreshSnapshot();
        });
        await refreshSnapshot();
      } catch (err) {
        if (!disposed) {
          engineError = err instanceof Error ? err.message : String(err);
        }
      }
    })();

    return () => {
      disposed = true;
      detach();
      unsubscribeEngine?.();
      void client.close();
      engineClient = null;
    };
  });
</script>

<div
  class="shell"
  class:focus-mode={viewRouter.focusMode}
  class:drawer-open={drawerOpen}
  data-testid="shell"
  data-engine-ready={engineReady ? 'true' : 'false'}
>
  <button
    type="button"
    class="drawer-backdrop"
    aria-label="Close navigation drawer"
    onclick={() => (drawerOpen = false)}
  ></button>

  <Sidebar
    activeRoute={viewRouter.current}
    counts={engineCounts}
    {overdueTodayCount}
    areas={allAreas}
    projects={allProjects}
    tasks={allTasks}
    onNavigate={navigateTo}
    onOpenQuickFind={toggleQuickFind}
    onCreateProject={handleCreateProject}
    onCreateArea={handleCreateArea}
    onToggleTheme={toggleThemeMode}
    onOpenManageTags={toggleTagsSurface}
    onOpenShortcuts={toggleShortcutsSurface}
    onOpenPreferences={toggleOptions}
    onDropTask={(target, ids) => void handleSidebarDrop(target, ids)}
  />

  <main>
    <header class="canvas-top" class:is-scrolled={scrolled}>
      {#if mobileHeader}
        {@render mobileHeader({
          title: activeTitle,
          openDrawer: () => (drawerOpen = true),
          openQuickFind: toggleQuickFind,
          openOptions: toggleOptions,
          toggleTheme: toggleThemeMode,
        })}
      {:else}
        <button
          type="button"
          class="icon-btn mobile-menu"
          data-testid="mobile-menu"
          aria-label="Open navigation menu"
          onclick={() => (drawerOpen = true)}
        >
          <Icon name="menu" size={18} />
        </button>

        <span class="mob-top-title mobile-only-inline">{activeTitle}</span>

        <button
          type="button"
          class="mob-top-btn mobile-only-inline"
          aria-label="Quick Find"
          onclick={(event) => toggleQuickFind(event.currentTarget)}
        >
          <Icon name="search" size={17} />
        </button>

        <button
          type="button"
          class="mob-top-btn mobile-only-inline"
          aria-label="Toggle theme"
          onclick={toggleThemeMode}
        >
          <Icon name={theme.resolved === 'graphite' ? 'sun' : 'moon-theme'} size={17} />
        </button>

        <button
          type="button"
          class="mob-top-btn mobile-only-inline"
          data-testid="mob-more-btn"
          aria-label="View options"
          onclick={(event) => toggleOptions(event.currentTarget)}
        >
          <Icon name="more-dots" size={17} />
        </button>
      {/if}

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

      <button
        type="button"
        class="focus-pill"
        data-testid="quick-entry-trigger"
        title="Quick Entry"
        onclick={focusQuickCapture}
      >
        <Icon name="bolt" size={16} />
        <span>Quick Entry</span>
      </button>

      <span class="top-spacer"></span>
    </header>

    <div class="scroll-zone" onscroll={handleScroll}>
      <div class="sheet" data-testid="workspace-sheet">
        {#if engineError}
          <p class="engine-error" role="alert" data-testid="engine-error">{engineError}</p>
        {/if}

        {#if showQuickCapture}
          <form
            class="quick-capture"
            onsubmit={handleQuickCapture}
            aria-label="Quick capture"
          >
            <input
              bind:this={captureInputEl}
              type="text"
              class="quick-capture-input"
              data-testid="quick-capture-input"
              placeholder={capturePlaceholder}
              bind:value={captureTitle}
              disabled={!engineReady || captureBusy}
              aria-label="New task title"
            />
            <button
              type="button"
              class="meta-pill capture-when-pill"
              class:active={capturePreset !== 'inbox'}
              data-testid="schedule-popover-trigger"
              onclick={(event) => toggleSchedule(event.currentTarget)}
            >
              <Icon name="calendar" size={14} />
              <span>
                {capturePreset === 'inbox'
                  ? 'When'
                  : capturePreset === 'today'
                    ? 'Today'
                    : capturePreset === 'evening'
                      ? 'Evening'
                      : 'Someday'}
              </span>
            </button>
            <button
              type="submit"
              class="meta-pill quick-capture-submit"
              data-testid="quick-capture-submit"
              disabled={!engineReady || captureBusy || !captureTitle.trim()}
            >
              <Icon name="plus" size={14} />
              <span>Add</span>
            </button>
          </form>
        {/if}

        {#snippet checklistPeekRow(ctx: TaskRowContext)}
          <TaskRowWithPeek
            context={ctx}
            checklistItems={allChecklistItems}
            orderEntries={allOrderEntries}
            {engineClient}
            onMutated={refreshSnapshot}
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onSelectTag={(tag) => viewRouter.openTag(tag)}
            onOpenProject={(id) => viewRouter.openProject(id)}
            onOpenArea={(id) => viewRouter.openArea(id)}
          />
        {/snippet}

        {#if activeRoute.kind === 'inbox'}
          <InboxView
            tasks={allTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            {todayIso}
            userId={engineUserId || undefined}
            processedItems={processedInboxItems}
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onScheduleTask={handleInboxSchedule}
            onDismissProcessed={() => (processedInboxItems = [])}
            onSelectTag={(tag) => viewRouter.openTag(tag)}
            onOpenProject={(id) => viewRouter.openProject(id)}
            onOpenArea={(id) => viewRouter.openArea(id)}
            {taskRow}
          />
        {:else if activeRoute.kind === 'today'}
          <TodayView
            tasks={allTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            {todayIso}
            userId={engineUserId || undefined}
            bind:groupByProject={groupTodayByProject}
            bind:logMode
            bind:calendarVisible
            {calendarEvents}
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onMoveToEvening={handleMoveToEvening}
            onMoveToDaytime={handleMoveToDaytime}
            onCreateEveningTask={handleCreateEveningTask}
            onLogCompleted={handleLogCompleted}
            onDropDaytime={(ids) => void moveTasksToTodaySlot(ids, false)}
            onDropEvening={(ids) => void moveTasksToTodaySlot(ids, true)}
            onSelectTag={(tag) => viewRouter.openTag(tag)}
            onOpenProject={(id) => viewRouter.openProject(id)}
            onOpenArea={(id) => viewRouter.openArea(id)}
            {calendarSlot}
            {taskRow}
          />
        {:else if activeRoute.kind === 'upcoming'}
          <UpcomingView
            tasks={allTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            repeatTemplates={allRepeatTemplates}
            {calendarEvents}
            {calendarVisible}
            {todayIso}
            userId={engineUserId || undefined}
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onPlanOnDate={handlePlanOnDate}
            onDropOnDate={(dateIso, ids) => void handleDropOnDate(dateIso, ids)}
            onSelectTag={(tag) => viewRouter.openTag(tag)}
            onOpenProject={(id) => viewRouter.openProject(id)}
            onOpenArea={(id) => viewRouter.openArea(id)}
            taskRow={taskRow ?? checklistPeekRow}
          />
        {:else if activeRoute.kind === 'anytime'}
          <AnytimeView
            tasks={allTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            {todayIso}
            userId={engineUserId || undefined}
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onSelectTag={(tag) => viewRouter.openTag(tag)}
            onOpenProject={(id) => viewRouter.openProject(id)}
            onOpenArea={(id) => viewRouter.openArea(id)}
            taskRow={taskRow ?? checklistPeekRow}
          />
        {:else if activeRoute.kind === 'someday'}
          <SomedayView
            tasks={allTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            {todayIso}
            userId={engineUserId || undefined}
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onSelectTag={(tag) => viewRouter.openTag(tag)}
            onOpenProject={(id) => viewRouter.openProject(id)}
            onOpenArea={(id) => viewRouter.openArea(id)}
            taskRow={taskRow ?? checklistPeekRow}
          />
        {:else if activeRoute.kind === 'logbook'}
          <LogbookView
            tasks={allTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            userId={engineUserId || undefined}
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onLogCompleted={handleLogCompleted}
            onSelectTag={(tag) => viewRouter.openTag(tag)}
            onOpenProject={(id) => viewRouter.openProject(id)}
            onOpenArea={(id) => viewRouter.openArea(id)}
            {taskRow}
          />
        {:else if activeRoute.kind === 'trash'}
          <TrashView
            tasks={allTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            userId={engineUserId || undefined}
            onRestoreTask={handleRestoreTask}
            onEmptyTrash={handleEmptyTrash}
            onOpenProject={(id) => viewRouter.openProject(id)}
            onOpenArea={(id) => viewRouter.openArea(id)}
            {taskRow}
          />
        {:else if activeRoute.kind === 'project'}
          <ProjectView
            project={projectById.get(activeRoute.id)}
            tasks={allTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            headings={allHeadings}
            checklistItems={allChecklistItems}
            orderEntries={allOrderEntries}
            {todayIso}
            userId={engineUserId || undefined}
            {engineClient}
            onMutated={refreshSnapshot}
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onSelectTag={(tag) => viewRouter.openTag(tag)}
            onOpenProject={(id) => viewRouter.openProject(id)}
            onOpenArea={(id) => viewRouter.openArea(id)}
            onNavigateAfterTrash={() => selectBuiltIn('today')}
            {taskRow}
          />
        {:else if activeRoute.kind === 'area'}
          <AreaView
            area={areaById.get(activeRoute.id)}
            tasks={allTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            checklistItems={allChecklistItems}
            orderEntries={allOrderEntries}
            {todayIso}
            userId={engineUserId || undefined}
            {engineClient}
            onMutated={refreshSnapshot}
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onSelectTag={(tag) => viewRouter.openTag(tag)}
            onOpenProject={(id) => viewRouter.openProject(id)}
            onOpenArea={(id) => viewRouter.openArea(id)}
            {taskRow}
          />
        {:else}
          <SpecialViews
            route={activeRoute}
            tasks={allTasks}
            plans={allPlans}
            projects={allProjects}
            areas={allAreas}
            tags={allTags}
            headings={allHeadings}
            repeatTemplates={allRepeatTemplates}
            {todayIso}
            userId={engineUserId || undefined}
            canGoBack={viewRouter.canGoBack}
            onBack={() => viewRouter.back()}
            onToggleComplete={(id) => void handleToggleComplete(id)}
            onSelectTag={(tag) => viewRouter.openTag(tag)}
            onOpenProject={(id) => viewRouter.openProject(id)}
            onOpenArea={(id) => viewRouter.openArea(id)}
            taskRow={taskRow ?? checklistPeekRow}
          />
        {/if}
      </div>
    </div>

    <div class="dock-wrap">
      <div class="dock" role="toolbar" aria-label="Quick actions">
        <button type="button" onclick={focusQuickCapture}>
          <Icon name="plus" size={16} />
          <span>New</span>
        </button>
        <span class="dock-sep"></span>
        <button type="button" onclick={(event) => toggleSchedule(event.currentTarget)}>
          <Icon name="star" size={16} />
          <span>When</span>
        </button>
        <button type="button" onclick={() => selectBuiltIn('today')}>
          <Icon name="moon" size={16} />
          <span>Evening</span>
        </button>
        <button type="button" onclick={() => navigateTo({ kind: 'all-projects' })}>
          <Icon name="folder" size={16} />
          <span>Projects</span>
        </button>
      </div>
    </div>

    {#if mobileTabbar}
      {@render mobileTabbar({
        activeKind: viewRouter.current.kind,
        inboxCount: engineCounts.inbox,
        todayCount: engineCounts.today,
        onSelect: selectBuiltIn,
        onQuickAdd: focusQuickCapture,
        onOpenLists: () => (drawerOpen = true),
      })}
    {:else}
      <nav class="mobile-tabbar" data-testid="mobile-tabbar" aria-label="Mobile navigation">
        <button
          type="button"
          class="mtab-btn"
          class:active={viewRouter.current.kind === 'inbox'}
          data-testid="mtab-inbox"
          onclick={() => selectBuiltIn('inbox')}
        >
          <Icon name="inbox" size={20} />
          <span>Inbox</span>
          {#if engineCounts.inbox > 0}
            <span class="mtab-badge">{engineCounts.inbox}</span>
          {/if}
        </button>

        <button
          type="button"
          class="mtab-btn"
          class:active={viewRouter.current.kind === 'today'}
          data-testid="mtab-today"
          onclick={() => selectBuiltIn('today')}
        >
          <Icon name="star" size={20} />
          <span>Today</span>
          {#if engineCounts.today > 0}
            <span class="mtab-badge">{engineCounts.today}</span>
          {/if}
        </button>

        <button
          type="button"
          class="mtab-add-btn"
          data-testid="mtab-add"
          aria-label="New task"
          onclick={focusQuickCapture}
        >
          <Icon name="plus" size={20} strokeWidth={1.8} />
        </button>

        <button
          type="button"
          class="mtab-btn"
          class:active={viewRouter.current.kind === 'upcoming'}
          data-testid="mtab-upcoming"
          onclick={() => selectBuiltIn('upcoming')}
        >
          <Icon name="calendar" size={20} />
          <span>Upcoming</span>
        </button>

        <button
          type="button"
          class="mtab-btn"
          data-testid="mtab-lists"
          onclick={() => (drawerOpen = true)}
        >
          <Icon name="menu" size={20} />
          <span>Lists</span>
        </button>
      </nav>
    {/if}
  </main>
</div>

<FloatingSurface
  bind:open={quickFindOpen}
  anchor={quickFindAnchor}
  label="Jump or Run"
  mobileTitle="Jump or Run"
  testId="quick-find-surface"
>
  <div class="surface-stack">
    <input
      type="search"
      placeholder="Jump to a list, project, area, or #tag…"
      bind:value={quickFindQuery}
      aria-label="Quick Find query"
    />
    {#each quickFindItems as item (`${item.meta}:${item.label}`)}
      <button
        type="button"
        class="surface-action-row"
        onclick={() => {
          navigateTo(item.route);
          quickFindOpen = false;
        }}
      >
        <span class="surface-action-lead">
          <span>{item.label}</span>
        </span>
        <span class="surface-meta">{item.meta}</span>
      </button>
    {/each}
  </div>
</FloatingSurface>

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
        logMode = logMode === 'manual' ? 'immediate' : 'manual';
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
  </div>
</FloatingSurface>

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
        placeholder="New tag name…"
        bind:value={newTagName}
        aria-label="New tag name"
      />
      <button type="submit" class="btn-primary tag-add-btn" disabled={!newTagName.trim()}>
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
            viewRouter.openTag(tag.name);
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

<FloatingSurface
  bind:open={shortcutsSurfaceOpen}
  anchor={shortcutsAnchor}
  label="Keyboard Shortcuts"
  mobileTitle="Shortcuts"
  testId="shortcuts-surface"
>
  <div class="shortcut-list">
    <div class="shortcut-row"><kbd>⌘K /</kbd><span>Jump or Run</span></div>
    <div class="shortcut-row"><kbd>F</kbd><span>Toggle Focus Mode</span></div>
    <div class="shortcut-row"><kbd>T</kbd><span>Toggle Paper / Graphite theme</span></div>
    <div class="shortcut-row"><kbd>1 – 6</kbd><span>Inbox, Today, Upcoming, Anytime, Someday, Logbook</span></div>
    <div class="shortcut-row"><kbd>⇧⌘Y</kbd><span>Log completed items</span></div>
  </div>
</FloatingSurface>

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

  .surface-empty {
    margin: 6px 4px;
    font-size: 12.5px;
    color: var(--muted);
  }

  .tag-create-form {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 4px;
  }

  .tag-create-form input {
    flex: 1;
    min-width: 0;
    font-size: 13px;
  }

  .tag-add-btn {
    font-size: 12px;
    padding: 5px 10px;
  }

  .shortcut-list {
    display: flex;
    flex-direction: column;
    gap: 7px;
    font-size: 12.5px;
  }

  .shortcut-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    color: var(--popover-text);
  }

  .shortcut-row kbd {
    font-size: 11px;
    font-family: inherit;
    font-weight: 600;
    padding: 2px 6px;
    border-radius: 5px;
    background: var(--line-soft);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    white-space: nowrap;
  }

  .quick-capture {
    display: flex;
    align-items: center;
    gap: 7px;
    width: 100%;
    min-width: 0;
    margin-bottom: 16px;
  }

  .quick-capture-input {
    flex: 1 1 auto;
    min-width: 0;
    height: 36px;
    padding: 0 12px;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--ink);
    font: inherit;
    font-size: 14px;
  }

  .quick-capture-input::placeholder {
    color: var(--muted-faint);
  }

  .capture-when-pill,
  .quick-capture-submit {
    flex: 0 0 auto;
    white-space: nowrap;
  }

  .engine-error {
    margin: 0 0 12px;
    font-size: 13px;
    color: var(--danger);
  }
</style>
