<script lang="ts">
  import { onMount, tick, type Snippet } from 'svelte';
  import { Sidebar, type SidebarDropTarget } from './features/sidebar';
  import {
    buildRepeatCadence,
    cleanTagName,
    countTagUsage,
    extractChecklistItems,
    extractReminders,
    getLocalTimezone,
    groupChecklistByTask,
    indexRemindersByTask,
    TagManagerView,
    TaskEditorCard,
    TaskRow as EditorTaskRow,
    TaskUndoStack,
    type ChecklistItemEntity,
    type ChecklistPeekSlotProps,
    type ChecklistSlotProps,
    type ExtendedDomainAction,
    type NotesSlotProps,
    type ReminderEntity,
    type RepeatCadencePreset,
    type RepeatModeOption,
  } from './features/task-editor';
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
    type DomainAction,
    type EngineClient,
    type PlanningBucket,
    type ProcessingState,
    type Project,
    type Snapshot,
    type Task,
    type TaskParent,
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
  let quickFindQuery = $state('');

  let quickFindOpen = $state(false);
  let optionsOpen = $state(false);
  let nestedThemeOpen = $state(false);
  let scheduleOpen = $state(false);
  let tagManagerOpen = $state(false);
  let shortcutsSurfaceOpen = $state(false);

  let quickFindAnchor = $state<HTMLElement | null>(null);
  let optionsAnchor = $state<HTMLElement | null>(null);
  let nestedThemeAnchor = $state<HTMLButtonElement | null>(null);
  let scheduleAnchor = $state<HTMLElement | null>(null);
  let shortcutsAnchor = $state<HTMLElement | null>(null);
  let captureInputEl = $state<HTMLInputElement | null>(null);

  let engineClient: EngineClient | null = null;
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
  let allReminders = $state<ReminderEntity[]>([]);
  let allRepeatTemplates = $state<RepeatTemplateEntity[]>([]);
  let taskRepeatTemplateMap = $state<Record<string, string>>({});
  let selectedTaskId = $state<string | null>(null);
  let editingTaskId = $state<string | null>(null);
  const undoStack = new TaskUndoStack();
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
    !tagManagerOpen &&
      viewRouter.current.kind !== 'logbook' &&
      viewRouter.current.kind !== 'trash',
  );

  const checklistByTask = $derived(groupChecklistByTask(allChecklistItems));
  const reminderByTask = $derived(indexRemindersByTask(allReminders));
  const repeatTemplateById = $derived(new Map(allRepeatTemplates.map((t) => [t.id, t])));
  const tagUsageCounts = $derived(countTagUsage(allTasks, allProjects, allAreas));

  function resolveTaskRepeatTemplate(task: Task): RepeatTemplateEntity | undefined {
    const id = task.repeat_occurrence?.template_id ?? taskRepeatTemplateMap[task.id];
    return id ? repeatTemplateById.get(id) : undefined;
  }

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
    tagManagerOpen = false;
    editingTaskId = null;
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
    allReminders = extractReminders(full.reminders);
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

  async function dispatchAction(action: ExtendedDomainAction): Promise<void> {
    if (!engineClient || !engineReady) return;
    await engineClient.dispatch(action as DomainAction);
  }

  async function handleUndo(): Promise<void> {
    if (!engineClient || !engineReady || !undoStack.canUndo) return;
    try {
      const label = await undoStack.undo(engineClient);
      await refreshSnapshot();
      if (label) {
        toast.show(`Undid ${label}`);
      }
    } catch (err) {
      toast.show(`Undo failed: ${formatError(err)}`);
    }
  }

  async function handleSaveTaskContent(
    taskId: string,
    patch: { title: string; notes: string },
  ): Promise<void> {
    if (!engineClient || !engineReady) return;
    const prev = allTasks.find((t) => t.id === taskId);
    if (!prev) return;
    if (prev.title === patch.title && prev.notes === patch.notes) return;
    try {
      await engineClient.dispatch({
        type: 'update_task_content',
        task_id: taskId,
        title: patch.title,
        notes: patch.notes,
        assignee_id: 'unchanged',
        source_url: 'unchanged',
      });
      undoStack.push({
        label: 'edit task',
        inverseActions: [
          {
            type: 'update_task_content',
            task_id: taskId,
            title: prev.title,
            notes: prev.notes,
            assignee_id: 'unchanged',
            source_url: 'unchanged',
          },
        ],
      });
      await refreshSnapshot();
    } catch (err) {
      toast.show(`Save failed: ${formatError(err)}`);
    }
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
      if (task.processing === 'inbox') {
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
        user_id: engineClient.getUserId(),
        task_id: taskId,
        planning,
        evening_intent: evening,
        today_order: 'unchanged',
      });
      inverseActions.push({
        type: 'assign_personal_plan',
        user_id: engineClient.getUserId(),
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
    if (!engineClient || !engineReady) return;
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
    if (!engineClient || !engineReady) return;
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
    if (!engineClient || !engineReady) return;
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
    if (!engineClient || !engineReady) return;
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
    if (!engineClient || !engineReady || rawNames.length === 0) return;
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
    if (!engineClient || !engineReady) return;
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
    if (!engineClient || !engineReady) return;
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
    if (!engineClient || !engineReady) return;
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
    if (!engineClient || !engineReady) return;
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
    if (!engineClient || !engineReady) return;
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
    if (!engineClient || !engineReady) return;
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
          user_id: engineClient.getUserId(),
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
    if (!engineClient || !engineReady) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const plan = planByTask.get(taskId);
    const projectId = crypto.randomUUID();
    const areaId =
      task.parent && 'area' in task.parent
        ? task.parent.area
        : task.parent && 'project' in task.parent
          ? (projectById.get(task.parent.project.project_id)?.area_id ?? null)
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
    if (!engineClient || !engineReady) return;
    const task = allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const wasCanceled = task.lifecycle.status === 'canceled';
    try {
      if (wasCanceled) {
        await engineClient.dispatch({ type: 'reopen_task', task_id: taskId });
      } else {
        await engineClient.dispatch({ type: 'cancel_task', task_id: taskId });
      }
      undoStack.push({
        label: wasCanceled ? 'reopen task' : 'cancel task',
        inverseActions: [
          wasCanceled
            ? { type: 'cancel_task', task_id: taskId }
            : { type: 'reopen_task', task_id: taskId },
        ],
      });
      await refreshSnapshot();
      toast.show(wasCanceled ? `Reopened "${task.title}"` : `Canceled "${task.title}"`);
    } catch (err) {
      toast.show(`Update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorTrash(taskId: string): Promise<void> {
    if (!engineClient || !engineReady) return;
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
    selectedTaskId = nextId;
    target.focus();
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

  function openTagManager(): void {
    editingTaskId = null;
    drawerOpen = false;
    tagManagerOpen = true;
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
          const activeId = editingTaskId ?? selectedTaskId;
          if (activeId) {
            void handleEditorToggleTag(activeId, matched.id);
          } else {
            tagManagerOpen = false;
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
    onOpenManageTags={() => openTagManager()}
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

        {#snippet defaultTaskRow(ctx: TaskRowContext)}
          {#if editingTaskId === ctx.task.id && ctx.task.trashed_at === null}
            <TaskEditorCard
              task={ctx.task}
              plan={ctx.plan}
              {todayIso}
              allTags={allTags}
              projects={allProjects}
              areas={allAreas}
              headings={allHeadings}
              checklistItems={checklistByTask.get(ctx.task.id) ?? []}
              reminder={reminderByTask.get(ctx.task.id)}
              repeatTemplate={resolveTaskRepeatTemplate(ctx.task)}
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
                  editingTaskId = null;
                }
              }}
              {notesSlot}
              {checklistSlot}
            />
          {:else}
            <EditorTaskRow
              context={ctx}
              {todayIso}
              allTags={allTags}
              projects={allProjects}
              areas={allAreas}
              headings={allHeadings}
              checklistItems={checklistByTask.get(ctx.task.id) ?? []}
              reminder={reminderByTask.get(ctx.task.id)}
              repeatTemplate={resolveTaskRepeatTemplate(ctx.task)}
              isSelected={selectedTaskId === ctx.task.id}
              onSelect={(id) => (selectedTaskId = id)}
              onExpand={(id) => {
                selectedTaskId = id;
                editingTaskId = id;
              }}
              onToggleComplete={(id) => void handleToggleComplete(id)}
              onMoveToEvening={handleMoveToEvening}
              onMoveToDaytime={handleMoveToDaytime}
              onScheduleInboxTask={handleInboxSchedule}
              onRestoreTask={handleRestoreTask}
              onSelectTag={(tag) => viewRouter.openTag(tag)}
              onOpenProject={(id) => viewRouter.openProject(id)}
              onOpenArea={(id) => viewRouter.openArea(id)}
              onNavigateRow={handleNavigateRow}
              onQuickFind={() => toggleQuickFind()}
              {checklistPeek}
            />
          {/if}
        {/snippet}

        {#if tagManagerOpen}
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
        {:else if activeRoute.kind === 'inbox'}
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
            taskRow={taskRow ?? defaultTaskRow}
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
            taskRow={taskRow ?? defaultTaskRow}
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
            taskRow={taskRow ?? defaultTaskRow}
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
            taskRow={taskRow ?? defaultTaskRow}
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
            taskRow={taskRow ?? defaultTaskRow}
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
            taskRow={taskRow ?? defaultTaskRow}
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
            taskRow={taskRow ?? defaultTaskRow}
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
            taskRow={taskRow ?? defaultTaskRow}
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
