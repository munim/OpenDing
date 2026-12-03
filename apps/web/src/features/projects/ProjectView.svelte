<script lang="ts">
  import { registerVisibleTaskSections } from '../../lib/workspace/visibleTaskRows.svelte';
  import { onMount, tick, untrack, type Snippet } from 'svelte';
  import {
    clearFieldDraftByKey,
    getDraftScope,
    loadFieldDraftWithMeta,
    makeDraftKey,
    resolveFieldDraftKey,
    saveFieldDraft,
  } from '../../lib/drafts';
  import type {
    Area,
    EngineClient,
    OrderContext,
    OrderEntry,
    PlanningBucket,
    Project,
    Task,
    UserTaskPlan,
  } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';
  import ProgressPie from '../../lib/ui/ProgressPie.svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import {
    TaskRowWithPeek,
    type ChecklistItemEntity,
  } from '../checklists';
  import {
    buildOrderMapForContext,
    computeHeadingDropEdge,
    computeItemReorderPositions,
    finishHeadingDrag,
    hasHeadingDragPayload,
    isHeadingDragActive,
    isHeadingDragBlockedTarget,
    isTaskDragActive,
    onHeadingDragCleanup,
    onTaskDragCleanup,
    onTaskDragStateChange,
    orderContextKey,
    parseTransferHeadingDrag,
    prepareHeadingDragTransfer,
    sortHeadingsByOrderContext,
    sortTasksByOrderContext,
    type DropEdge,
  } from '../dnd';
  import { MarkdownNotes } from '../notes';
  import { EditingPresenceBanner } from '../presence';
  import type { UndoEntry } from '../task-editor/undo';
  import {
    buildArchivedHeadingIdSet,
    buildPlanMap,
    formatEffort,
    formatShortDate,
    getEffectiveTagIds,
    getTaskAreaId,
    getTaskHeadingId,
    getTaskProjectId,
    getTaskScheduledDate,
    isTaskInArchivedHeading,
    isTaskInToday,
    isTaskOpen,
    isTaskOverdue,
    parseNaturalDateHint,
    type HeadingEntity,
    type LogMode,
    type TagEntity,
    type TaskRowContext,
  } from '../views/model';
  import type { ShareRole } from '../sharing';
  import {
    computeProjectHealth,
    dispatchArchiveHeading,
    dispatchCompleteProject,
    dispatchCreateHeading,
    dispatchDuplicateProject,
    dispatchRenameHeading,
    dispatchReorderHeadings,
    dispatchRestoreHeading,
    dispatchSetItemTags,
    dispatchTrashHeading,
    dispatchTrashProject,
    dispatchUnarchiveHeading,
    dispatchUpdateProject,
    formatProjectPlanLabel,
    generateUuid,
  } from './actions';

  interface Props {
    project: Project | undefined;
    tasks: readonly Task[];
    plans: readonly UserTaskPlan[];
    projects: readonly Project[];
    areas: readonly Area[];
    tags: readonly TagEntity[];
    headings: readonly HeadingEntity[];
    checklistItems?: readonly ChecklistItemEntity[];
    orderEntries?: readonly OrderEntry[];
    todayIso: string;
    logMode?: LogMode;
    userId?: string;
    draftScope?: string;
    engineClient?: EngineClient | null;
    addHeadingSignal?: number;
    onAddHeadingHandled?: () => void;
    onMutated?: () => void | Promise<void>;
    canEditProject?: (projectId: string) => boolean;
    onSaveProjectTitle?: (
      projectId: string,
      title: string,
      originScope?: string,
    ) => boolean | void | Promise<boolean | void>;
    onSaveProjectNotes?: (
      projectId: string,
      notes: string,
      originScope?: string,
    ) => boolean | void | Promise<boolean | void>;
    onToggleComplete?: (taskId: string) => void;
    onSelectTag?: (tagName: string) => void;
    onOpenProject?: (projectId: string) => void;
    onOpenArea?: (areaId: string) => void;
    onNavigateAfterTrash?: () => void;
    isShared?: boolean;
    memberCount?: number;
    shareRole?: ShareRole | null;
    onOpenShare?: (anchor: HTMLElement | null) => void;
    editingNotice?: string | null;
    onBeginEditing?: (projectId: string, field?: string) => void;
    onEndEditing?: (projectId: string) => void;
    onPushUndo?: (entry: UndoEntry) => void;
    onUndoEntry?: (entry: UndoEntry) => void | Promise<void>;
    taskRow?: Snippet<[TaskRowContext]>;
  }

  let {
    project,
    tasks,
    plans,
    projects,
    areas,
    tags,
    headings,
    checklistItems = [],
    orderEntries = [],
    todayIso,
    logMode = 'immediate',
    userId,
    draftScope,
    engineClient = null,
    addHeadingSignal = 0,
    onAddHeadingHandled,
    onMutated,
    canEditProject,
    onSaveProjectTitle,
    onSaveProjectNotes,
    onToggleComplete,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    onNavigateAfterTrash,
    isShared = false,
    memberCount = 0,
    shareRole = null,
    onOpenShare,
    editingNotice = null,
    onBeginEditing,
    onEndEditing,
    onPushUndo,
    onUndoEntry,
    taskRow,
  }: Props = $props();

  // Inline UI states (zero modal <dialog>)
  let trackedProjectId = $state<string | null>(null);
  let trackedDraftScope = '';
  let trackedReadOnly = false;
  let trackedCanFlushTitle = false;
  let trackedCanFlushNotes = false;
  let editingTitle = $state(false);
  let titleFocused = $state(false);
  let titleInputEl = $state<HTMLInputElement | null>(null);
  let notesWrapEl = $state<HTMLDivElement | null>(null);
  let titleDraft = $state('');
  let titleBaseline = $state('');
  let notesDraft = $state('');
  let notesBaseline = $state('');
  let notesFocused = $state(false);
  let hasLiveTitleEdit = $state(false);
  let hasLiveNotesEdit = $state(false);
  let localSessionExemption = $state(false);
  let editAnywayOverride = $state(false);
  let activePresenceEntityId: string | null = null;
  let activePresenceField: 'title' | 'notes' | null = null;
  let titleDraftKey: string | null = null;
  let titleDraftToken: string | null = null;
  let notesDraftKey: string | null = null;
  let notesDraftToken: string | null = null;
  const pendingProjectSaves: Record<string, number> = {};

  function projectPendingKey(scope: string, projectId: string, field: 'title' | 'notes'): string {
    return `${scope}:${projectId}:${field}`;
  }

  function hasPendingProjectSave(
    scope: string,
    projectId: string,
    field: 'title' | 'notes',
  ): boolean {
    return (pendingProjectSaves[projectPendingKey(scope, projectId, field)] ?? 0) > 0;
  }

  function adjustPendingProjectSave(
    scope: string,
    projectId: string,
    field: 'title' | 'notes',
    delta: number,
  ): void {
    const key = projectPendingKey(scope, projectId, field);
    const next = (pendingProjectSaves[key] ?? 0) + delta;
    if (next <= 0) {
      delete pendingProjectSaves[key];
    } else {
      pendingProjectSaves[key] = next;
    }
  }

  let planMenuOpen = $state(false);
  let planAnchor = $state<HTMLElement | null>(null);
  let planNaturalInput = $state('');

  let deadlineMenuOpen = $state(false);
  let deadlineAnchor = $state<HTMLElement | null>(null);
  let deadlineNaturalInput = $state('');

  let tagsMenuOpen = $state(false);
  let tagsAnchor = $state<HTMLElement | null>(null);
  let newTagDraft = $state('');

  let moreMenuOpen = $state(false);
  let moreAnchor = $state<HTMLElement | null>(null);

  let addingHeading = $state(false);
  let newHeadingTitle = $state('');
  let headingInputEl = $state<HTMLInputElement | null>(null);
  let lastAddHeadingSignal = untrack(() => addHeadingSignal);

  let renamingHeadingId = $state<string | null>(null);
  let renameHeadingDraft = $state('');
  let renameHeadingBaseline = $state('');

  let showLater = $state(false);
  let showLogged = $state(false);
  let showArchivedHeadings = $state(false);
  let trashingHeadingId = $state<string | null>(null);
  let confirmCompleteOpen = $state(false);

  // Local fallback overrides for standalone unit tests without engineClient
  let localHeadings = $state<HeadingEntity[] | null>(null);
  let localOrderEntries = $state<OrderEntry[] | null>(null);
  let localProjectOverride = $state<Project | null>(null);
  let localCompletedTaskIds = $state<Set<string>>(new Set());
  let localTaskOverrides = $state<Record<string, Task>>({});

  // Heading drag-and-drop state (strictly isolated from task drag state)
  let draggedHeadingId = $state<string | null>(null);
  let headingDropTargetId = $state<string | null>(null);
  let headingDropEdge = $state<DropEdge | null>(null);
  let headingDragOriginBlocked = false;

  function clearHeadingDragVisuals(): void {
    draggedHeadingId = null;
    headingDropTargetId = null;
    headingDropEdge = null;
  }

  function handleHeadingPointerDownCapture(event: PointerEvent | MouseEvent): void {
    headingDragOriginBlocked = isHeadingDragBlockedTarget(event.target);
  }

  function clearHeadingPointerOriginGuard(): void {
    headingDragOriginBlocked = false;
  }

  $effect(() => {
    const nextId = project?.id ?? null;
    const incomingTitle = project?.title ?? '';
    const incomingNotes = project?.notes ?? '';
    const nextReadOnly = isReadOnly;
    const currentScope = draftScope ?? getDraftScope();

    const scopeChanged = trackedDraftScope !== '' && trackedDraftScope !== currentScope;
    if (trackedProjectId !== nextId || scopeChanged) {
      const prevId = untrack(() => trackedProjectId);
      const prevReadOnly = trackedReadOnly;
      const prevCanFlushTitle = trackedCanFlushTitle;
      const prevCanFlushNotes = trackedCanFlushNotes;
      const prevScope = trackedDraftScope || currentScope;
      const canEditPrev =
        !scopeChanged && prevId
          ? canEditProject
            ? canEditProject(prevId)
            : !prevReadOnly
          : false;
      if (prevId && canEditPrev) {
        const prevNotes = untrack(() => notesDraft);
        const prevNotesBase = untrack(() => notesBaseline);
        if (prevCanFlushNotes && prevNotes !== prevNotesBase) {
          void commitProjectNotes(
            prevId,
            null,
            prevNotes,
            prevNotesBase,
            notesDraftKey,
            notesDraftToken,
            prevScope,
          );
        }
        const wasEditingTitle = untrack(() => editingTitle);
        const prevTitle = untrack(() => titleDraft).trim();
        const prevTitleBase = untrack(() => titleBaseline);
        if (prevCanFlushTitle && wasEditingTitle && prevTitle && prevTitle !== prevTitleBase) {
          void commitProjectTitle(
            prevId,
            null,
            prevTitle,
            prevTitleBase,
            titleDraftKey,
            titleDraftToken,
            prevScope,
            false,
          );
        }
      }

      trackedProjectId = nextId;
      trackedDraftScope = currentScope;
      trackedReadOnly = nextReadOnly;
      editingTitle = false;
      titleFocused = false;
      notesFocused = false;
      editAnywayOverride = false;
      localSessionExemption = false;
      hasLiveTitleEdit = false;
      hasLiveNotesEdit = false;
      addingHeading = false;
      renamingHeadingId = null;
      renameHeadingDraft = '';
      renameHeadingBaseline = '';
      showArchivedHeadings = false;
      trashingHeadingId = null;
      confirmCompleteOpen = false;
      localHeadings = null;
      localOrderEntries = null;
      localProjectOverride = null;
      localCompletedTaskIds = new Set();
      localTaskOverrides = {};
      clearHeadingDragVisuals();

      titleBaseline = incomingTitle;
      titleDraft = incomingTitle;
      titleDraftKey = null;
      titleDraftToken = null;
      notesBaseline = incomingNotes;
      const recoveredNotes =
        nextId && !nextReadOnly
          ? loadFieldDraftWithMeta(
              makeDraftKey('project', nextId, 'notes', currentScope),
              incomingNotes,
            )
          : null;
      notesDraft = recoveredNotes?.value ?? incomingNotes;
      notesDraftKey = recoveredNotes?.storageKey ?? null;
      notesDraftToken = recoveredNotes?.token ?? null;
      return;
    }

    trackedReadOnly = nextReadOnly;
    if (nextReadOnly) {
      editingTitle = false;
      titleFocused = false;
      notesFocused = false;
      editAnywayOverride = false;
      localSessionExemption = false;
      hasLiveTitleEdit = false;
      hasLiveNotesEdit = false;
      emitEndEditing();
      addingHeading = false;
      renamingHeadingId = null;
      trashingHeadingId = null;
      renameHeadingDraft = '';
      renameHeadingBaseline = '';
      clearHeadingDragVisuals();
      if (isHeadingDragActive()) {
        finishHeadingDrag();
      }
      titleDraft = incomingTitle;
      titleBaseline = incomingTitle;
      notesDraft = incomingNotes;
      notesBaseline = incomingNotes;
      titleDraftKey = null;
      titleDraftToken = null;
      notesDraftKey = null;
      notesDraftToken = null;
      return;
    }

    // Same project: protect focused or dirty fields from remote snapshot overwrites.
    const isEditingTitle = untrack(() => editingTitle);
    const isTitleFocused = untrack(() => titleFocused);
    if (!isEditingTitle && !isTitleFocused) {
      titleDraft = incomingTitle;
      titleBaseline = incomingTitle;
    }

    const isNotesFocused = untrack(() => notesFocused);
    const curNotesDraft = untrack(() => notesDraft);
    const curNotesBaseline = untrack(() => notesBaseline);
    if (!isNotesFocused && curNotesDraft === curNotesBaseline && incomingNotes !== curNotesBaseline) {
      notesDraft = incomingNotes;
      notesBaseline = incomingNotes;
    }
  });

  $effect(() => {
    void headings;
    localHeadings = null;
  });

  $effect(() => {
    void tasks;
    localTaskOverrides = {};
  });

  $effect(() => {
    void orderEntries;
    localOrderEntries = null;
  });

  $effect(() => {
    if (!trashingHeadingId) return;
    if (!showArchivedHeadings || !archivedHeadings.some((h) => h.id === trashingHeadingId)) {
      trashingHeadingId = null;
    }
  });

  $effect(() => {
    if (!trashingHeadingId || typeof window === 'undefined') return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        trashingHeadingId = null;
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
    };
  });

  const activeProject = $derived(localProjectOverride ?? project);
  const planByTask = $derived(buildPlanMap(plans, userId));
  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));
  const tagById = $derived(new Map(tags.map((t) => [t.id, t])));

  const effectiveTasks = $derived.by(() => {
    const hasTaskOverrides = Object.keys(localTaskOverrides).length > 0;
    if (localCompletedTaskIds.size === 0 && !hasTaskOverrides) return tasks;
    const now = Date.now();
    return tasks.map((t) => {
      const base = hasTaskOverrides && localTaskOverrides[t.id] ? localTaskOverrides[t.id]! : t;
      return localCompletedTaskIds.has(base.id)
        ? { ...base, lifecycle: { status: 'completed' as const, at: now } }
        : base;
    });
  });

  const parentArea = $derived(
    activeProject?.area_id ? areaById.get(activeProject.area_id) : undefined,
  );

  const projectTags = $derived(
    (activeProject?.tag_ids ?? [])
      .map((id) => tagById.get(id))
      .filter((t): t is TagEntity => t !== undefined),
  );

  const effectiveOrderEntries = $derived(localOrderEntries ?? orderEntries);

  const effectiveHeadings = $derived(localHeadings ?? headings);

  const projectHeadings = $derived.by(() => {
    if (!activeProject) return [];
    const active = effectiveHeadings.filter(
      (h) => h.project_id === activeProject.id && h.archived_at === null && !h.trashed_at,
    );
    return sortHeadingsByOrderContext(active, effectiveOrderEntries, activeProject.id);
  });

  const archivedHeadings = $derived.by(() => {
    if (!activeProject) return [];
    const archived = effectiveHeadings.filter(
      (h) => h.project_id === activeProject.id && h.archived_at !== null && !h.trashed_at,
    );
    return sortHeadingsByOrderContext(archived, effectiveOrderEntries, activeProject.id);
  });

  const archivedHeadingIds = $derived(
    buildArchivedHeadingIdSet(
      activeProject
        ? effectiveHeadings.filter((h) => h.project_id === activeProject.id)
        : [],
    ),
  );

  const archivedHeadingTasksById = $derived.by(() => {
    const grouped: Record<string, Task[]> = {};
    if (!activeProject || archivedHeadings.length === 0) return grouped;
    for (const heading of archivedHeadings) {
      grouped[heading.id] = [];
    }
    for (const task of effectiveTasks) {
      if (task.trashed_at || task.logged_at) continue;
      if (getTaskProjectId(task) !== activeProject.id) continue;
      const hid = getTaskHeadingId(task);
      if (hid && Object.prototype.hasOwnProperty.call(grouped, hid)) {
        grouped[hid]!.push(task);
      }
    }
    for (const heading of archivedHeadings) {
      const bucket = grouped[heading.id]!;
      if (bucket.length > 1) {
        grouped[heading.id] = sortTasksByOrderContext(bucket, effectiveOrderEntries, {
          heading: heading.id,
        });
      }
    }
    return grouped;
  });

  const archivedHeadingOpenTasksById = $derived.by(() => {
    const grouped: Record<string, Task[]> = {};
    for (const heading of archivedHeadings) {
      grouped[heading.id] = (archivedHeadingTasksById[heading.id] ?? []).filter((task) =>
        isTaskOpen(task),
      );
    }
    return grouped;
  });

  const activeProjectTasks = $derived(
    archivedHeadingIds.size === 0
      ? effectiveTasks
      : effectiveTasks.filter((t) => !isTaskInArchivedHeading(t, archivedHeadingIds)),
  );

  const projectAllNonLogged = $derived.by(() => {
    if (!activeProject) return [];
    return activeProjectTasks.filter(
      (t) => !t.trashed_at && !t.logged_at && getTaskProjectId(t) === activeProject.id,
    );
  });

  const projectActiveNow = $derived(
    projectAllNonLogged.filter((t) => {
      const plan = planByTask.get(t.id);
      if (plan?.planning === 'someday') return false;
      const sched = getTaskScheduledDate(plan);
      return !sched || sched <= todayIso;
    }),
  );

  const projectLaterTasks = $derived(
    projectAllNonLogged.filter((t) => !projectActiveNow.includes(t)),
  );

  const projectLoggedTasks = $derived.by(() => {
    if (!activeProject) return [];
    return effectiveTasks.filter(
      (t) => !t.trashed_at && t.logged_at !== null && getTaskProjectId(t) === activeProject.id,
    );
  });

  const unheadedTasks = $derived(
    projectActiveNow.filter((t) => {
      const hid = getTaskHeadingId(t);
      if (!hid) return true;
      if (archivedHeadingIds.has(hid)) return false;
      return !projectHeadings.some((h) => h.id === hid);
    }),
  );
  const activeHeadingSections = $derived(projectHeadings.map((heading) => ({
    heading,
    tasks: projectActiveNow.filter((task) => getTaskHeadingId(task) === heading.id),
  })));
  registerVisibleTaskSections(() => [
    unheadedTasks,
    ...activeHeadingSections.map((section) => section.tasks),
    showLater ? projectLaterTasks : [],
    showLogged ? projectLoggedTasks : [],
  ]);

  const health = $derived(
    activeProject
      ? computeProjectHealth(activeProject.id, activeProjectTasks)
      : { completed: 0, open: 0, total: 0, ratio: 0, percent: 0, nextTaskTitle: null, effortMinutes: 0 },
  );

  const openChildTasks = $derived(
    activeProject
      ? activeProjectTasks.filter((t) => isTaskOpen(t) && getTaskProjectId(t) === activeProject.id)
      : [],
  );

  const effortLabel = $derived(formatEffort(health.effortMinutes) || '0m');
  const planLabel = $derived(
    activeProject ? formatProjectPlanLabel(activeProject.planning, todayIso) : 'Plan',
  );
  const isCompletedProject = $derived(activeProject?.lifecycle.status === 'completed');
  const isSomedayProject = $derived(activeProject?.planning === 'someday');
  const isDeadlineOverdue = $derived(
    Boolean(activeProject?.deadline && activeProject.deadline < todayIso),
  );
  const isReadOnly = $derived(shareRole === 'viewer');

  $effect(() => {
    const sig = addHeadingSignal;
    if (sig <= 0) {
      lastAddHeadingSignal = 0;
      return;
    }
    if (sig !== lastAddHeadingSignal) {
      lastAddHeadingSignal = sig;
      void openInlineHeadingCreator();
      onAddHeadingHandled?.();
    }
  });
  let taskDragActive = $state(isTaskDragActive());
  const showHeadingDropPrompt = $derived(!isReadOnly && taskDragActive);
  const hasUncommittedLocalEdit = $derived.by(() => {
    if (isReadOnly || !activeProject) return false;
    const titleDirty = hasLiveTitleEdit && editingTitle && titleDraft.trim() !== titleBaseline;
    const notesDirty = hasLiveNotesEdit && notesDraft !== notesBaseline;
    return titleDirty || notesDirty;
  });
  const hasAnyTextFocus = $derived(titleFocused || notesFocused);
  const isLocallyEditing = $derived(
    hasAnyTextFocus || hasUncommittedLocalEdit || localSessionExemption,
  );
  const effectiveTextReadOnly = $derived(
    isReadOnly || (Boolean(editingNotice) && !editAnywayOverride && !isLocallyEditing),
  );
  const isSoftReadOnly = $derived(!isReadOnly && Boolean(editingNotice) && !isLocallyEditing);
  const isOverrideActive = $derived(
    !isReadOnly && Boolean(editingNotice) && (editAnywayOverride || isLocallyEditing),
  );

  function canFlushProjectField(field: 'title' | 'notes'): boolean {
    if (isReadOnly) return false;
    if (!editingNotice || editAnywayOverride) return true;
    return field === 'title' ? hasLiveTitleEdit : hasLiveNotesEdit;
  }

  function emitBeginEditing(field: 'title' | 'notes'): void {
    if (isReadOnly || effectiveTextReadOnly) return;
    const id = activeProject?.id ?? trackedProjectId;
    if (!id) return;
    if (activePresenceEntityId === id && activePresenceField === field) return;
    activePresenceEntityId = id;
    activePresenceField = field;
    onBeginEditing?.(id, field);
  }

  function emitEndEditing(): void {
    if (activePresenceEntityId === null) return;
    const id = activePresenceEntityId;
    activePresenceEntityId = null;
    activePresenceField = null;
    onEndEditing?.(id);
  }

  function isEditableTextControl(el: Element): boolean {
    if (el instanceof HTMLTextAreaElement) {
      return !el.disabled && !el.readOnly;
    }
    if (el instanceof HTMLInputElement) {
      const type = (el.type || 'text').toLowerCase();
      return type === 'text' && !el.disabled && !el.readOnly;
    }
    return false;
  }

  function isTextFieldTarget(target: EventTarget | null | undefined): boolean {
    if (!(target instanceof Element) || !isEditableTextControl(target)) return false;
    if (titleInputEl && target === titleInputEl) return true;
    if (notesWrapEl && notesWrapEl.contains(target)) return true;
    return false;
  }

  $effect(() => {
    trackedCanFlushTitle = canFlushProjectField('title');
    trackedCanFlushNotes = canFlushProjectField('notes');
  });

  $effect(() => {
    if (!editingNotice && !hasAnyTextFocus) {
      editAnywayOverride = false;
      localSessionExemption = false;
    }
  });

  const presenceTrackKey = $derived(`${draftScope ?? getDraftScope()}:${project?.id ?? ''}`);

  $effect(() => {
    const trackKey = presenceTrackKey;
    void trackKey;
    return () => {
      emitEndEditing();
    };
  });

  function buildContext(
    task: Task,
    opts: { showStartPrefix?: boolean; showStopDate?: boolean } = {},
  ): TaskRowContext {
    const plan = planByTask.get(task.id);
    const projectId = getTaskProjectId(task);
    const areaId = getTaskAreaId(task);
    const taskTags = getEffectiveTagIds(task, projectById, areaById)
      .map((id) => tagById.get(id))
      .filter((t): t is TagEntity => t !== undefined);
    return {
      task,
      plan,
      project: projectId ? projectById.get(projectId) : undefined,
      area: areaId ? areaById.get(areaId) : undefined,
      tags: taskTags,
      isEvening: false,
      isOverdue: isTaskOverdue(task, plan, todayIso),
      isToday: isTaskInToday(task, plan, todayIso, archivedHeadingIds),
      todayIso,
      showProjectBadge: false,
      showStartPrefix: opts.showStartPrefix ?? false,
      showStopDate: opts.showStopDate ?? false,
    };
  }

  function startTitleEdit(): void {
    if (!activeProject || effectiveTextReadOnly) return;
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    titleBaseline = activeProject.title;
    const recovered = loadFieldDraftWithMeta(
      makeDraftKey('project', activeProject.id, 'title', activeScope),
      activeProject.title,
    );
    titleDraft = recovered?.value ?? activeProject.title;
    titleDraftKey = recovered?.storageKey ?? null;
    titleDraftToken = recovered?.token ?? null;
    editingTitle = true;
    titleFocused = true;
    void tick().then(() => {
      if (editingTitle && !effectiveTextReadOnly) {
        titleInputEl?.focus();
      }
    });
  }

  function handleTitleFocus(): void {
    if (effectiveTextReadOnly) return;
    localSessionExemption = false;
    titleFocused = true;
    emitBeginEditing('title');
  }

  async function commitProjectTitle(
    capturedProjectId: string,
    targetProject: Project | null,
    cleanTitle: string,
    prevBaseline: string,
    capturedKey: string | null,
    capturedToken: string | null,
    capturedScope: string,
    showToast = true,
  ): Promise<void> {
    if (canEditProject && !canEditProject(capturedProjectId)) {
      return;
    }
    adjustPendingProjectSave(capturedScope, capturedProjectId, 'title', 1);
    if (trackedProjectId === capturedProjectId) {
      titleBaseline = cleanTitle;
    }
    try {
      let persisted = false;
      if (onSaveProjectTitle) {
        const res =
          draftScope !== undefined
            ? await onSaveProjectTitle(capturedProjectId, cleanTitle, capturedScope)
            : await onSaveProjectTitle(capturedProjectId, cleanTitle);
        persisted = res !== false;
      } else {
        const dispatched = await dispatchUpdateProject(engineClient, {
          projectId: capturedProjectId,
          title: cleanTitle,
        });
        persisted = dispatched;
        if (dispatched) {
          await onMutated?.();
        } else if (targetProject && trackedProjectId === capturedProjectId) {
          localProjectOverride = { ...targetProject, title: cleanTitle };
        }
      }
      if (persisted) {
        if (capturedKey && capturedToken) {
          clearFieldDraftByKey(capturedKey, capturedToken);
          if (trackedProjectId === capturedProjectId && titleDraftToken === capturedToken) {
            titleDraftKey = null;
            titleDraftToken = null;
          }
        }
        if (trackedProjectId === capturedProjectId && titleDraft.trim() === cleanTitle) {
          hasLiveTitleEdit = false;
        }
        if (showToast) {
          toast.show(`Renamed project to "${cleanTitle}"`);
        }
      } else if (trackedProjectId === capturedProjectId && titleBaseline === cleanTitle) {
        titleBaseline = prevBaseline;
      }
    } catch (err) {
      if (trackedProjectId === capturedProjectId && titleBaseline === cleanTitle) {
        titleBaseline = prevBaseline;
      }
      if (!onSaveProjectTitle) {
        toast.show(`Rename failed: ${err instanceof Error ? err.message : String(err)}`);
      }
    } finally {
      adjustPendingProjectSave(capturedScope, capturedProjectId, 'title', -1);
    }
  }

  async function saveTitleEdit(event?: SubmitEvent, blurEvent?: FocusEvent): Promise<void> {
    event?.preventDefault();
    if (!editingTitle) return;
    const wasAllowedToEdit = !effectiveTextReadOnly;
    const targetProject = activeProject;
    const capturedProjectId = targetProject?.id ?? null;
    const baseline = titleBaseline;
    const capturedKey = titleDraftKey;
    const capturedToken = titleDraftToken;
    const capturedScope = trackedDraftScope || draftScope || getDraftScope();
    const clean = titleDraft.trim();
    const movingToSiblingField = isTextFieldTarget(blurEvent?.relatedTarget);
    if (movingToSiblingField && editingNotice && !isReadOnly) {
      localSessionExemption = true;
    } else if (!notesFocused) {
      localSessionExemption = false;
    }
    editingTitle = false;
    titleFocused = false;
    if (!notesFocused && !movingToSiblingField) {
      emitEndEditing();
    }
    if (!targetProject || !capturedProjectId || !wasAllowedToEdit) return;
    if (!clean || clean === baseline) {
      if (hasPendingProjectSave(capturedScope, capturedProjectId, 'title')) return;
      // Clean blur: adopt latest remote project.title and clear owned draft.
      hasLiveTitleEdit = false;
      titleDraft = targetProject.title;
      titleBaseline = targetProject.title;
      if (capturedKey && capturedToken) {
        clearFieldDraftByKey(capturedKey, capturedToken);
      }
      titleDraftKey = null;
      titleDraftToken = null;
      return;
    }
    await commitProjectTitle(
      capturedProjectId,
      targetProject,
      clean,
      baseline,
      capturedKey,
      capturedToken,
      capturedScope,
      true,
    );
  }

  function handleNotesFocus(): void {
    if (effectiveTextReadOnly) return;
    localSessionExemption = false;
    notesFocused = true;
    emitBeginEditing('notes');
  }

  function handleNotesChange(nextNotes: string): void {
    if (effectiveTextReadOnly) return;
    hasLiveNotesEdit = true;
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const pending = activeProject
      ? hasPendingProjectSave(activeScope, activeProject.id, 'notes')
      : false;
    if (nextNotes === notesDraft && pending) return;
    notesDraft = nextNotes;
    if (activeProject && !isReadOnly) {
      const storageKey = resolveFieldDraftKey(
        makeDraftKey('project', activeProject.id, 'notes', activeScope),
      );
      const base = pending ? activeProject.notes : notesBaseline;
      notesDraftToken = saveFieldDraft(storageKey, nextNotes, base, notesDraftToken);
      notesDraftKey = notesDraftToken ? storageKey : null;
    }
  }

  async function commitProjectNotes(
    capturedProjectId: string,
    targetProject: Project | null,
    nextNotes: string,
    prevBaseline: string,
    capturedKey: string | null,
    capturedToken: string | null,
    capturedScope: string,
  ): Promise<void> {
    if (canEditProject && !canEditProject(capturedProjectId)) {
      return;
    }
    adjustPendingProjectSave(capturedScope, capturedProjectId, 'notes', 1);
    if (trackedProjectId === capturedProjectId) {
      notesBaseline = nextNotes;
      notesDraft = nextNotes;
    }
    try {
      let persisted = false;
      if (onSaveProjectNotes) {
        const res =
          draftScope !== undefined
            ? await onSaveProjectNotes(capturedProjectId, nextNotes, capturedScope)
            : await onSaveProjectNotes(capturedProjectId, nextNotes);
        persisted = res !== false;
      } else {
        const dispatched = await dispatchUpdateProject(engineClient, {
          projectId: capturedProjectId,
          notes: nextNotes,
        });
        persisted = dispatched;
        if (dispatched) {
          await onMutated?.();
        } else if (targetProject && trackedProjectId === capturedProjectId) {
          localProjectOverride = { ...targetProject, notes: nextNotes };
        }
      }
      if (persisted) {
        if (capturedKey && capturedToken) {
          clearFieldDraftByKey(capturedKey, capturedToken);
          if (trackedProjectId === capturedProjectId && notesDraftToken === capturedToken) {
            notesDraftKey = null;
            notesDraftToken = null;
          }
        }
        if (trackedProjectId === capturedProjectId && notesDraft === nextNotes) {
          hasLiveNotesEdit = false;
        }
      } else if (trackedProjectId === capturedProjectId && notesBaseline === nextNotes) {
        notesBaseline = prevBaseline;
      }
    } catch (err) {
      if (trackedProjectId === capturedProjectId && notesBaseline === nextNotes) {
        notesBaseline = prevBaseline;
      }
      if (!onSaveProjectNotes) {
        toast.show(`Save notes failed: ${err instanceof Error ? err.message : String(err)}`);
      }
    } finally {
      adjustPendingProjectSave(capturedScope, capturedProjectId, 'notes', -1);
    }
  }

  async function handleCommitNotes(nextNotes: string, event?: FocusEvent): Promise<void> {
    const wasAllowedToEdit = !effectiveTextReadOnly;
    const movingToSiblingField = isTextFieldTarget(event?.relatedTarget);
    if (movingToSiblingField && editingNotice && !isReadOnly) {
      localSessionExemption = true;
    } else if (!titleFocused) {
      localSessionExemption = false;
    }
    notesFocused = false;
    if (!titleFocused && !movingToSiblingField) {
      emitEndEditing();
    }
    const targetProject = activeProject;
    const capturedProjectId = targetProject?.id ?? null;
    if (!targetProject || !capturedProjectId || !wasAllowedToEdit) return;
    const baseline = notesBaseline;
    const capturedKey = notesDraftKey;
    const capturedToken = notesDraftToken;
    const capturedScope = trackedDraftScope || draftScope || getDraftScope();
    if (nextNotes === baseline) {
      if (hasPendingProjectSave(capturedScope, capturedProjectId, 'notes')) return;
      // Clean blur: adopt latest remote project.notes and clear owned draft.
      hasLiveNotesEdit = false;
      notesDraft = targetProject.notes;
      notesBaseline = targetProject.notes;
      if (capturedKey && capturedToken) {
        clearFieldDraftByKey(capturedKey, capturedToken);
      }
      notesDraftKey = null;
      notesDraftToken = null;
      return;
    }
    await commitProjectNotes(
      capturedProjectId,
      targetProject,
      nextNotes,
      baseline,
      capturedKey,
      capturedToken,
      capturedScope,
    );
  }

  function flushProjectDraftsOnHide(): void {
    if (isReadOnly || !activeProject) return;
    const capturedProjectId = activeProject.id;
    const targetProject = activeProject;
    const capturedScope = trackedDraftScope || draftScope || getDraftScope();
    if (canFlushProjectField('notes') && notesDraft !== notesBaseline) {
      void commitProjectNotes(
        capturedProjectId,
        targetProject,
        notesDraft,
        notesBaseline,
        notesDraftKey,
        notesDraftToken,
        capturedScope,
      );
    }
    if (editingTitle && canFlushProjectField('title')) {
      const clean = titleDraft.trim();
      if (clean && clean !== titleBaseline) {
        void commitProjectTitle(
          capturedProjectId,
          targetProject,
          clean,
          titleBaseline,
          titleDraftKey,
          titleDraftToken,
          capturedScope,
          false,
        );
      }
    }
  }

  onMount(() => {
    const syncTaskDragActive = (): void => {
      taskDragActive = isTaskDragActive();
    };
    syncTaskDragActive();
    const unregisterDragState = onTaskDragStateChange(() => {
      syncTaskDragActive();
    });
    const unregisterDragCleanup = onTaskDragCleanup(() => {
      taskDragActive = false;
    });
    const unregisterHeadingDragCleanup = onHeadingDragCleanup(() => {
      clearHeadingDragVisuals();
    });
    const onWindowHeadingDragEnd = (): void => {
      headingDragOriginBlocked = false;
      if (isHeadingDragActive() || draggedHeadingId !== null || headingDropTargetId !== null) {
        finishHeadingDrag();
        clearHeadingDragVisuals();
      }
    };
    window.addEventListener('dragend', onWindowHeadingDragEnd);
    window.addEventListener('drop', onWindowHeadingDragEnd);
    window.addEventListener('pointerup', clearHeadingPointerOriginGuard);
    window.addEventListener('mouseup', clearHeadingPointerOriginGuard);
    window.addEventListener('pointercancel', clearHeadingPointerOriginGuard);
    let bodyClassObserver: MutationObserver | null = null;
    if (
      typeof MutationObserver !== 'undefined' &&
      typeof document !== 'undefined' &&
      document.body
    ) {
      bodyClassObserver = new MutationObserver(syncTaskDragActive);
      bodyClassObserver.observe(document.body, {
        attributes: true,
        attributeFilter: ['class'],
      });
    }

    const reacquirePresenceIfFocused = (): void => {
      if (isReadOnly || effectiveTextReadOnly) return;
      if (titleFocused) {
        emitBeginEditing('title');
      } else if (notesFocused) {
        emitBeginEditing('notes');
      }
    };
    const onVisibilityChange = (): void => {
      if (document.visibilityState === 'hidden') {
        flushProjectDraftsOnHide();
        emitEndEditing();
      } else if (document.visibilityState === 'visible') {
        reacquirePresenceIfFocused();
      }
    };
    const onPageHide = (): void => {
      flushProjectDraftsOnHide();
      emitEndEditing();
    };
    const onPageShow = (): void => {
      reacquirePresenceIfFocused();
    };
    document.addEventListener('visibilitychange', onVisibilityChange);
    window.addEventListener('pagehide', onPageHide);
    window.addEventListener('pageshow', onPageShow);
    return () => {
      unregisterDragState();
      unregisterDragCleanup();
      unregisterHeadingDragCleanup();
      bodyClassObserver?.disconnect();
      taskDragActive = false;
      headingDragOriginBlocked = false;
      clearHeadingDragVisuals();
      if (isHeadingDragActive()) {
        finishHeadingDrag();
      }
      window.removeEventListener('dragend', onWindowHeadingDragEnd);
      window.removeEventListener('drop', onWindowHeadingDragEnd);
      window.removeEventListener('pointerup', clearHeadingPointerOriginGuard);
      window.removeEventListener('mouseup', clearHeadingPointerOriginGuard);
      window.removeEventListener('pointercancel', clearHeadingPointerOriginGuard);
      document.removeEventListener('visibilitychange', onVisibilityChange);
      window.removeEventListener('pagehide', onPageHide);
      window.removeEventListener('pageshow', onPageShow);
    };
  });

  async function applyPlanning(planning: PlanningBucket, label?: string): Promise<void> {
    if (!activeProject) return;
    planMenuOpen = false;
    moreMenuOpen = false;
    try {
      const dispatched = await dispatchUpdateProject(engineClient, {
        projectId: activeProject.id,
        planning,
      });
      if (dispatched) {
        await onMutated?.();
      } else {
        localProjectOverride = { ...activeProject, planning };
      }
      if (label) toast.show(label);
    } catch (err) {
      toast.show(`Update plan failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async function submitNaturalPlan(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const parsed = parseNaturalDateHint(planNaturalInput, todayIso);
    if (!parsed) return;
    planNaturalInput = '';
    await applyPlanning(parsed.planning, `Project planned for ${parsed.label}`);
  }

  async function applyDeadline(isoDate: string | null): Promise<void> {
    if (!activeProject) return;
    deadlineMenuOpen = false;
    try {
      const dispatched = await dispatchUpdateProject(engineClient, {
        projectId: activeProject.id,
        deadline: isoDate ? { set: isoDate } : 'clear',
      });
      if (dispatched) {
        await onMutated?.();
      } else {
        localProjectOverride = { ...activeProject, deadline: isoDate };
      }
      toast.show(isoDate ? `Deadline set to ${formatShortDate(isoDate)}` : 'Deadline cleared');
    } catch (err) {
      toast.show(`Update deadline failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async function submitNaturalDeadline(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const raw = deadlineNaturalInput.trim().toLowerCase();
    if (!raw) return;
    if (raw === 'clear' || raw === 'none') {
      deadlineNaturalInput = '';
      await applyDeadline(null);
      return;
    }
    const parsed = parseNaturalDateHint(raw, todayIso);
    if (parsed && typeof parsed.planning === 'object' && 'scheduled' in parsed.planning) {
      deadlineNaturalInput = '';
      await applyDeadline(parsed.planning.scheduled);
    }
  }

  async function toggleProjectTag(tagId: string): Promise<void> {
    if (!activeProject) return;
    const has = activeProject.tag_ids.includes(tagId);
    const nextIds = has
      ? activeProject.tag_ids.filter((id) => id !== tagId)
      : [...activeProject.tag_ids, tagId];
    try {
      const dispatched = await dispatchSetItemTags(
        engineClient,
        { project: activeProject.id },
        nextIds,
      );
      if (dispatched) {
        await onMutated?.();
      } else {
        localProjectOverride = { ...activeProject, tag_ids: nextIds };
      }
    } catch (err) {
      toast.show(`Tag update failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async function createAndAttachTag(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!activeProject || !engineClient) return;
    const clean = newTagDraft.trim().replace(/^#/, '');
    if (!clean) return;
    try {
      const existing = tags.find((t) => t.name.toLowerCase() === clean.toLowerCase());
      let tagId = existing?.id;
      if (!tagId) {
        tagId = generateUuid();
        await engineClient.dispatch({
          type: 'upsert_tag',
          tag_id: tagId,
          name: clean,
          parent_id: null,
          shortcut_slot: null,
        });
      }
      const nextIds = activeProject.tag_ids.includes(tagId)
        ? activeProject.tag_ids
        : [...activeProject.tag_ids, tagId];
      await dispatchSetItemTags(engineClient, { project: activeProject.id }, nextIds);
      newTagDraft = '';
      await onMutated?.();
      toast.show(`Attached #${clean}`);
    } catch (err) {
      toast.show(`Tag creation failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async function openInlineHeadingCreator(): Promise<void> {
    if (isReadOnly) return;
    moreMenuOpen = false;
    addingHeading = true;
    newHeadingTitle = '';
    await tick();
    headingInputEl?.scrollIntoView?.({ block: 'nearest' });
    headingInputEl?.focus();
  }

  async function submitNewHeading(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!activeProject) return;
    const clean = newHeadingTitle.trim();
    if (!clean) return;

    const headingId = generateUuid();
    try {
      const dispatched = await dispatchCreateHeading(engineClient, {
        headingId,
        projectId: activeProject.id,
        title: clean,
      });
      addingHeading = false;
      newHeadingTitle = '';
      if (dispatched) {
        await onMutated?.();
      } else {
        const base = localHeadings ?? [...headings];
        localHeadings = [
          ...base,
          { id: headingId, project_id: activeProject.id, title: clean, archived_at: null },
        ];
      }
      toast.show(`Added heading "${clean}"`);
    } catch (err) {
      toast.show(`Add heading failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  function startRenameHeading(heading: HeadingEntity): void {
    if (isReadOnly) return;
    renamingHeadingId = heading.id;
    renameHeadingBaseline = heading.title;
    renameHeadingDraft = heading.title;
  }

  async function submitRenameHeading(heading: HeadingEntity, event?: SubmitEvent): Promise<void> {
    event?.preventDefault();
    if (renamingHeadingId !== heading.id) return;
    const capturedHeadingId = heading.id;
    const baseline = renameHeadingBaseline;
    const clean = renameHeadingDraft.trim();
    renamingHeadingId = null;
    if (isReadOnly || !clean || clean === baseline) return;
    try {
      const dispatched = await dispatchRenameHeading(engineClient, {
        headingId: capturedHeadingId,
        title: clean,
      });
      if (dispatched) {
        await onMutated?.();
      } else {
        const base = localHeadings ?? [...headings];
        localHeadings = base.map((h) => (h.id === capturedHeadingId ? { ...h, title: clean } : h));
      }
      toast.show(`Renamed heading to "${clean}"`);
    } catch (err) {
      toast.show(`Rename heading failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async function handleArchiveHeading(
    heading: HeadingEntity,
    opts?: { fromUndo?: boolean },
  ): Promise<void> {
    if (isReadOnly) return;
    if (renamingHeadingId === heading.id) {
      renamingHeadingId = null;
    }
    try {
      const dispatched = await dispatchArchiveHeading(engineClient, heading.id);
      if (dispatched) {
        await onMutated?.();
      } else {
        const base = localHeadings ?? [...headings];
        localHeadings = base.map((h) =>
          h.id === heading.id ? { ...h, archived_at: Date.now() } : h,
        );
      }
      if (!opts?.fromUndo) {
        const undoEntry: UndoEntry = {
          label: `archive heading "${heading.title}"`,
          inverseActions: [
            {
              type: 'unarchive_heading',
              heading_id: heading.id,
            },
          ],
        };
        onPushUndo?.(undoEntry);
        let fallbackUndone = false;
        toast.show(`Archived heading "${heading.title}"`, {
          duration: 5000,
          action: {
            label: 'Undo',
            onClick: () => {
              if (onUndoEntry) {
                void onUndoEntry(undoEntry);
              } else if (!fallbackUndone) {
                fallbackUndone = true;
                void handleUnarchiveHeading(heading, { fromUndo: true });
              }
            },
          },
        });
      }
    } catch (err) {
      toast.show(`Archive heading failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async function handleUnarchiveHeading(
    heading: HeadingEntity,
    opts?: { fromUndo?: boolean },
  ): Promise<void> {
    if (isReadOnly) return;
    if (trashingHeadingId === heading.id) {
      trashingHeadingId = null;
    }
    try {
      const dispatched = await dispatchUnarchiveHeading(engineClient, heading.id);
      if (dispatched) {
        await onMutated?.();
      } else {
        const base = localHeadings ?? [...headings];
        localHeadings = base.map((h) =>
          h.id === heading.id ? { ...h, archived_at: null } : h,
        );
      }
      if (!opts?.fromUndo) {
        const undoEntry: UndoEntry = {
          label: `unarchive heading "${heading.title}"`,
          inverseActions: [
            {
              type: 'archive_heading',
              heading_id: heading.id,
            },
          ],
        };
        onPushUndo?.(undoEntry);
        let fallbackUndone = false;
        toast.show(`Unarchived heading "${heading.title}"`, {
          duration: 5000,
          action: {
            label: 'Undo',
            onClick: () => {
              if (onUndoEntry) {
                void onUndoEntry(undoEntry);
              } else if (!fallbackUndone) {
                fallbackUndone = true;
                void handleArchiveHeading(heading, { fromUndo: true });
              }
            },
          },
        });
      }
    } catch (err) {
      toast.show(`Unarchive heading failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  function handleTrashHeadingClick(heading: HeadingEntity): void {
    if (isReadOnly) return;
    const openTasks = archivedHeadingOpenTasksById[heading.id] ?? [];
    if (openTasks.length === 0) {
      trashingHeadingId = null;
      void handleTrashHeading(heading, false, []);
      return;
    }
    trashingHeadingId = trashingHeadingId === heading.id ? null : heading.id;
  }

  async function handleRestoreHeadingFallback(
    heading: HeadingEntity,
    reattachTasks: readonly Task[],
  ): Promise<void> {
    try {
      const dispatched = await dispatchRestoreHeading(engineClient, { headingId: heading.id });
      if (dispatched) {
        for (const task of reattachTasks) {
          await engineClient!.dispatch({
            type: 'move_task',
            task_id: task.id,
            parent: {
              project: {
                project_id: heading.project_id,
                heading_id: heading.id,
              },
            },
            processing: task.processing,
          });
        }
        await onMutated?.();
      } else {
        const base = localHeadings ?? [...headings];
        localHeadings = base.map((h) =>
          h.id === heading.id ? { ...h, trashed_at: null } : h,
        );
        if (Object.keys(localTaskOverrides).length > 0) {
          const next = { ...localTaskOverrides };
          for (const task of reattachTasks) {
            delete next[task.id];
          }
          for (const [id, t] of Object.entries(next)) {
            if (getTaskHeadingId(t) === heading.id && t.trashed_at) {
              delete next[id];
            }
          }
          localTaskOverrides = next;
        }
      }
    } catch (err) {
      toast.show(`Restore heading failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async function handleTrashHeading(
    heading: HeadingEntity,
    trashOpenTasks: boolean,
    openTasks: readonly Task[],
  ): Promise<void> {
    if (isReadOnly) return;
    if (trashingHeadingId === heading.id) {
      trashingHeadingId = null;
    }
    const snapshotOpenTasks = [...openTasks];
    try {
      const dispatched = await dispatchTrashHeading(engineClient, {
        headingId: heading.id,
        trashOpenTasks,
      });
      if (dispatched) {
        await onMutated?.();
      } else {
        const now = Date.now();
        const base = localHeadings ?? [...headings];
        localHeadings = base.map((h) =>
          h.id === heading.id ? { ...h, trashed_at: now } : h,
        );
        if (snapshotOpenTasks.length > 0) {
          const next = { ...localTaskOverrides };
          for (const task of snapshotOpenTasks) {
            next[task.id] = trashOpenTasks
              ? { ...task, trashed_at: now }
              : {
                  ...task,
                  parent: {
                    project: {
                      project_id: heading.project_id,
                      heading_id: null,
                    },
                  },
                };
          }
          localTaskOverrides = next;
        }
      }
      const reattachTasks = !trashOpenTasks ? snapshotOpenTasks : [];
      const inverseActions: UndoEntry['inverseActions'] = [
        {
          type: 'restore_heading',
          heading_id: heading.id,
        },
        ...reattachTasks.map((task) => ({
          type: 'move_task' as const,
          task_id: task.id,
          parent: {
            project: {
              project_id: heading.project_id,
              heading_id: heading.id,
            },
          },
          processing: task.processing,
        })),
      ];
      const undoEntry: UndoEntry = {
        label: `trash heading "${heading.title}"`,
        inverseActions,
      };
      onPushUndo?.(undoEntry);
      let fallbackUndone = false;
      const message =
        snapshotOpenTasks.length === 0
          ? `Moved heading "${heading.title}" to Trash`
          : trashOpenTasks
            ? `Moved heading "${heading.title}" and ${snapshotOpenTasks.length} ${snapshotOpenTasks.length === 1 ? 'task' : 'tasks'} to Trash`
            : `Moved heading "${heading.title}" to Trash (${snapshotOpenTasks.length} ${snapshotOpenTasks.length === 1 ? 'task' : 'tasks'} kept)`;
      toast.show(message, {
        duration: 5000,
        action: {
          label: 'Undo',
          onClick: () => {
            if (onUndoEntry) {
              void onUndoEntry(undoEntry);
            } else if (!fallbackUndone) {
              fallbackUndone = true;
              void handleRestoreHeadingFallback(heading, reattachTasks);
            }
          },
        },
      });
    } catch (err) {
      toast.show(`Trash heading failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  function handleHeadingDragStart(heading: HeadingEntity, event: DragEvent): void {
    if (isReadOnly || !activeProject || renamingHeadingId === heading.id) {
      headingDragOriginBlocked = false;
      event.preventDefault();
      return;
    }
    if (headingDragOriginBlocked || isHeadingDragBlockedTarget(event.target)) {
      headingDragOriginBlocked = false;
      event.preventDefault();
      return;
    }
    headingDragOriginBlocked = false;
    event.stopPropagation();
    prepareHeadingDragTransfer(heading.id, activeProject.id, event);
    draggedHeadingId = heading.id;
    headingDropTargetId = null;
    headingDropEdge = null;
    if (typeof document !== 'undefined') {
      document.body.classList.add('is-dragging-heading');
    }
  }

  function handleHeadingDragOver(targetHeading: HeadingEntity, event: DragEvent): void {
    if (isReadOnly || !activeProject) return;
    if (!hasHeadingDragPayload(event.dataTransfer)) return;
    const drag = parseTransferHeadingDrag(event.dataTransfer);
    if (!drag || drag.projectId !== activeProject.id) return;
    if (drag.headingId === targetHeading.id) {
      if (headingDropTargetId === targetHeading.id) {
        headingDropTargetId = null;
        headingDropEdge = null;
      }
      return;
    }

    event.preventDefault();
    event.stopPropagation();
    if (event.dataTransfer) {
      event.dataTransfer.dropEffect = 'move';
    }
    const targetEl = event.currentTarget as HTMLElement | null;
    const edge = targetEl ? computeHeadingDropEdge(event.clientY, targetEl) : 'below';
    headingDropTargetId = targetHeading.id;
    headingDropEdge = edge;
  }

  function handleHeadingDragLeave(targetHeading: HeadingEntity, event: DragEvent): void {
    if (headingDropTargetId !== targetHeading.id) return;
    const currentTarget = event.currentTarget as HTMLElement | null;
    const related = event.relatedTarget as Node | null;
    if (currentTarget && related && currentTarget.contains(related)) {
      return;
    }
    headingDropTargetId = null;
    headingDropEdge = null;
  }

  async function handleHeadingDrop(targetHeading: HeadingEntity, event: DragEvent): Promise<void> {
    if (isReadOnly || !activeProject) {
      clearHeadingDragVisuals();
      return;
    }
    if (!hasHeadingDragPayload(event.dataTransfer)) {
      return;
    }
    const drag = parseTransferHeadingDrag(event.dataTransfer);
    const targetEl = event.currentTarget as HTMLElement | null;
    const edge =
      headingDropTargetId === targetHeading.id && headingDropEdge
        ? headingDropEdge
        : targetEl
          ? computeHeadingDropEdge(event.clientY, targetEl)
          : 'below';

    event.preventDefault();
    event.stopPropagation();
    finishHeadingDrag();
    clearHeadingDragVisuals();

    if (!drag || drag.projectId !== activeProject.id || drag.headingId === targetHeading.id) {
      return;
    }

    const orderedHeadingIds = projectHeadings.map((h) => h.id);
    const context: OrderContext = { project: activeProject.id };
    const existingPositions = buildOrderMapForContext(effectiveOrderEntries, context);
    const updates = computeItemReorderPositions({
      orderedIds: orderedHeadingIds,
      draggedIds: [drag.headingId],
      targetItemId: targetHeading.id,
      edge,
      existingPositions,
    });
    if (updates.length === 0) return;

    const targetCtxKey = orderContextKey(context);
    const updatedIds = new Set(updates.map((u) => u.itemId));
    const now = Date.now();
    const nextEntries: OrderEntry[] = [
      ...effectiveOrderEntries.filter(
        (entry) =>
          !(orderContextKey(entry.context) === targetCtxKey && updatedIds.has(entry.item_id)),
      ),
      ...updates.map((u) => ({
        context,
        item_id: u.itemId,
        position: u.position,
        updated_at: now,
      })),
    ];

    const afterIds = sortHeadingsByOrderContext(
      projectHeadings,
      nextEntries,
      activeProject.id,
    ).map((h) => h.id);
    if (
      afterIds.length === orderedHeadingIds.length &&
      afterIds.every((id, idx) => id === orderedHeadingIds[idx])
    ) {
      return;
    }

    try {
      const dispatched = await dispatchReorderHeadings(engineClient, {
        projectId: activeProject.id,
        updates,
      });
      if (dispatched) {
        await onMutated?.();
      } else {
        localOrderEntries = nextEntries;
      }
    } catch (err) {
      toast.show(
        `Reorder heading failed: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  function handleHeadingDragEnd(): void {
    headingDragOriginBlocked = false;
    finishHeadingDrag();
    clearHeadingDragVisuals();
  }

  async function handleDuplicateProject(): Promise<void> {
    if (!activeProject) return;
    moreMenuOpen = false;
    try {
      const copyId = await dispatchDuplicateProject(engineClient, {
        project: activeProject,
        headings: projectHeadings,
        tasks: effectiveTasks,
        checklistItems,
      });
      await onMutated?.();
      toast.show(`Duplicated "${activeProject.title}"`);
      if (copyId) {
        onOpenProject?.(copyId);
      }
    } catch (err) {
      toast.show(`Duplicate failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  function requestCompleteProject(): void {
    moreMenuOpen = false;
    if (!activeProject) return;
    if (openChildTasks.length > 0) {
      confirmCompleteOpen = true;
    } else {
      void executeCompleteProject();
    }
  }

  async function executeCompleteProject(): Promise<void> {
    if (!activeProject) return;
    confirmCompleteOpen = false;
    const projectTitle = activeProject.title;
    const openCount = openChildTasks.length;
    try {
      const { dispatched, previousSnapshotJson } = await dispatchCompleteProject(
        engineClient,
        activeProject.id,
        logMode,
      );
      if (dispatched) {
        await onMutated?.();
        toast.show(
          openCount > 0
            ? `Completed "${projectTitle}" and ${openCount} open ${openCount === 1 ? 'task' : 'tasks'}`
            : `Completed "${projectTitle}"`,
          previousSnapshotJson
            ? {
                duration: 6000,
                action: {
                  label: 'Undo',
                  onClick: () => {
                    if (!engineClient) return;
                    void engineClient.importJson(previousSnapshotJson).then(() => onMutated?.());
                  },
                },
              }
            : undefined,
        );
      } else {
        const now = Date.now();
        localProjectOverride = {
          ...activeProject,
          lifecycle: { status: 'completed', at: now },
        };
        localCompletedTaskIds = new Set([
          ...localCompletedTaskIds,
          ...openChildTasks.map((t) => t.id),
        ]);
        toast.show(`Completed "${projectTitle}"`, {
          duration: 6000,
          action: {
            label: 'Undo',
            onClick: () => {
              localProjectOverride = null;
              localCompletedTaskIds = new Set();
            },
          },
        });
      }
    } catch (err) {
      toast.show(`Complete project failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async function handleTrashProject(): Promise<void> {
    if (!activeProject) return;
    moreMenuOpen = false;
    const title = activeProject.title;
    try {
      const { dispatched, previousSnapshotJson } = await dispatchTrashProject(
        engineClient,
        activeProject.id,
      );
      if (dispatched) {
        await onMutated?.();
        onNavigateAfterTrash?.();
        toast.show(
          `Moved "${title}" to Trash`,
          previousSnapshotJson
            ? {
                duration: 6000,
                action: {
                  label: 'Undo',
                  onClick: () => {
                    if (!engineClient) return;
                    void engineClient.importJson(previousSnapshotJson).then(() => onMutated?.());
                  },
                },
              }
            : undefined,
        );
      } else {
        localProjectOverride = { ...activeProject, trashed_at: Date.now() };
        onNavigateAfterTrash?.();
        toast.show(`Moved "${title}" to Trash`);
      }
    } catch (err) {
      toast.show(`Trash project failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
</script>

<section
  class="view-root project-view"
  data-testid="special-view-project"
  data-project-id={activeProject?.id ?? ''}
>
  <header class="page-head proj-page-head">
    {#if parentArea}
      <button
        type="button"
        class="proj-area-crumb"
        data-testid="proj-area-crumb"
        onclick={() => onOpenArea?.(parentArea.id)}
      >
        <Icon name="folder" size={12.5} />
        <span>{parentArea.name}</span>
      </button>
    {/if}

    <div class="title-row proj-title-row">
      {#if editingTitle}
        <form class="proj-title-form" onsubmit={(e) => void saveTitleEdit(e)}>
          <ProgressPie value={isCompletedProject ? 1 : health.ratio} size={22} />
          <input
            bind:this={titleInputEl}
            type="text"
            class="proj-title-input"
            data-testid="proj-title-input"
            bind:value={titleDraft}
            aria-label="Project title"
            onfocus={handleTitleFocus}
            oninput={() => {
              if (activeProject && !effectiveTextReadOnly) {
                hasLiveTitleEdit = true;
                const activeScope = trackedDraftScope || draftScope || getDraftScope();
                const storageKey = resolveFieldDraftKey(
                  makeDraftKey('project', activeProject.id, 'title', activeScope),
                );
                const pending = hasPendingProjectSave(activeScope, activeProject.id, 'title');
                const base = pending ? activeProject.title : titleBaseline;
                titleDraftToken = saveFieldDraft(storageKey, titleDraft, base, titleDraftToken);
                titleDraftKey = titleDraftToken ? storageKey : null;
              }
            }}
            onblur={(e) => void saveTitleEdit(undefined, e)}
            onkeydown={(e) => {
              if (e.key === 'Escape') {
                e.stopPropagation();
                const activeScope = trackedDraftScope || draftScope || getDraftScope();
                const pending = activeProject
                  ? hasPendingProjectSave(activeScope, activeProject.id, 'title')
                  : false;
                if (titleDraftKey && titleDraftToken && !pending) {
                  clearFieldDraftByKey(titleDraftKey, titleDraftToken);
                }
                titleDraftKey = null;
                titleDraftToken = null;
                editingTitle = false;
                titleFocused = false;
                hasLiveTitleEdit = false;
                if (!notesFocused) {
                  localSessionExemption = false;
                  emitEndEditing();
                }
                titleDraft = activeProject?.title ?? '';
                titleBaseline = titleDraft;
              }
            }}
          />
        </form>
      {:else}
        <h1 data-testid="proj-title">
          <ProgressPie
            value={isCompletedProject ? 1 : health.ratio}
            size={22}
            label={`${activeProject?.title ?? 'Project'} ${health.percent}% complete`}
          />
          <button
            type="button"
            class="proj-title-btn"
            class:is-done={isCompletedProject}
            disabled={effectiveTextReadOnly}
            title={isReadOnly
              ? 'Read-only (Viewer)'
              : effectiveTextReadOnly
                ? (editingNotice ?? 'Editing in progress')
                : 'Click to rename project'}
            onclick={startTitleEdit}
          >
            {activeProject?.title ?? 'Project'}
          </button>
        </h1>
      {/if}

      {#if onOpenShare && activeProject}
        <button
          type="button"
          class="share-hdr-btn"
          class:is-shared={isShared}
          data-testid="project-share-btn"
          title={isShared ? `Shared (${memberCount})` : 'Share project'}
          aria-label={isShared ? `Share project (${memberCount} members)` : 'Share project'}
          onclick={(e) => onOpenShare?.(e.currentTarget)}
        >
          <Icon name="share" size={14} />
          {#if isShared && memberCount > 0}
            <span class="share-count-badge" data-testid="share-member-count">{memberCount}</span>
          {/if}
        </button>
      {/if}
    </div>

    <!-- Single-row v57 27px metadata bar -->
    <div class="proj-meta-bar" data-testid="proj-meta-bar" role="toolbar" aria-label="Project metadata">
      <button
        type="button"
        class="proj-pill"
        class:active={activeProject?.planning !== 'active'}
        data-testid="proj-plan-pill"
        disabled={isReadOnly}
        onclick={(e) => {
          if (isReadOnly) return;
          planAnchor = e.currentTarget;
          planMenuOpen = !planMenuOpen;
        }}
      >
        <Icon name={isSomedayProject ? 'archive-box' : 'star'} size={13} />
        <span>{planLabel}</span>
      </button>

      <button
        type="button"
        class="proj-pill"
        class:active={Boolean(activeProject?.deadline)}
        class:overdue={isDeadlineOverdue}
        data-testid="proj-deadline-pill"
        disabled={isReadOnly}
        onclick={(e) => {
          if (isReadOnly) return;
          deadlineAnchor = e.currentTarget;
          deadlineMenuOpen = !deadlineMenuOpen;
        }}
      >
        <Icon name="flag" size={13} />
        <span>{activeProject?.deadline ? `Due ${formatShortDate(activeProject.deadline)}` : 'Deadline'}</span>
      </button>

      <button
        type="button"
        class="proj-pill"
        class:active={projectTags.length > 0}
        data-testid="proj-tags-pill"
        disabled={isReadOnly}
        onclick={(e) => {
          if (isReadOnly) return;
          tagsAnchor = e.currentTarget;
          tagsMenuOpen = !tagsMenuOpen;
        }}
      >
        <Icon name="tag" size={13} />
        <span>
          {#if projectTags.length === 0}
            Tags
          {:else if projectTags.length === 1}
            #{projectTags[0]!.name}
          {:else}
            #{projectTags[0]!.name} +{projectTags.length - 1}
          {/if}
        </span>
      </button>

      <span
        class="proj-effort-pill"
        data-testid="proj-effort-sum"
        title="Total effort of open project tasks"
      >
        <Icon name="clock" size={12.5} />
        <span>{effortLabel}</span>
      </span>

      {#if !isReadOnly}
        <div class="proj-more-wrap">
          <button
            type="button"
            class="proj-more-btn"
            class:is-open={moreMenuOpen}
            data-testid="proj-more-btn"
            aria-label="Project options"
            aria-expanded={moreMenuOpen}
            onclick={(e) => {
              moreAnchor = e.currentTarget;
              moreMenuOpen = !moreMenuOpen;
            }}
          >
            <Icon name="more-dots" size={15} />
          </button>
        </div>
      {/if}
    </div>

    {#if confirmCompleteOpen && activeProject}
      <div
        class="inline-confirm-bar"
        data-testid="proj-complete-confirm"
        role="region"
        aria-label="Confirm project completion"
      >
        <span class="confirm-copy">
          Complete <strong>{activeProject.title}</strong> and cascade to
          <strong>{openChildTasks.length}</strong> open {openChildTasks.length === 1 ? 'task' : 'tasks'}?
        </span>
        <div class="confirm-actions">
          <button
            type="button"
            class="btn-primary confirm-ok-btn"
            data-testid="proj-complete-confirm-btn"
            onclick={() => void executeCompleteProject()}
          >
            Complete Project
          </button>
          <button
            type="button"
            class="confirm-cancel-btn"
            data-testid="proj-complete-cancel-btn"
            onclick={() => (confirmCompleteOpen = false)}
          >
            Cancel
          </button>
        </div>
      </div>
    {/if}

    {#if isCompletedProject}
      <div class="proj-completed-banner" data-testid="proj-completed-banner">
        <Icon name="check-circle" size={15} />
        <span>Project completed</span>
      </div>
    {/if}

    {#if editingNotice}
      <div class="proj-presence-wrap">
        <EditingPresenceBanner
          notice={editingNotice}
          softReadOnly={isSoftReadOnly}
          overrideActive={isOverrideActive}
          onEditAnyway={isReadOnly
            ? undefined
            : () => {
                editAnywayOverride = true;
              }}
          testId="project-presence-banner"
        />
      </div>
    {/if}

    <!-- Spine-aligned auto-growing Clean Live Markdown Notes (zero toolbar, zero WikiLinks) -->
    <div bind:this={notesWrapEl}>
      {#key `${draftScope ?? ''}:${activeProject?.id ?? ''}`}
        <MarkdownNotes
          value={notesDraft}
          spineAligned={true}
          readonly={effectiveTextReadOnly}
          testId="proj-notes"
          ariaLabel="Project notes"
          placeholder="Write project notes — supports **bold**, *italic*, `code`, lists, and https:// links…"
          onFocus={handleNotesFocus}
          onChange={handleNotesChange}
          onCommit={(next, event) => void handleCommitNotes(next, event)}
        />
      {/key}
    </div>
  </header>

  {#if isReadOnly}
    <div class="viewer-lock-banner" data-testid="viewer-readonly-banner" role="status">
      <strong>Read-only (Viewer)</strong> — Shared project details are locked. You can still
      schedule tasks into your own private Today &amp; This Evening plan.
    </div>
  {/if}

  {#if addingHeading}
    <form
      class="inline-heading-card"
      data-testid="inline-heading-form"
      onsubmit={(e) => void submitNewHeading(e)}
    >
      <span class="heading-glyph" aria-hidden="true">§</span>
      <input
        bind:this={headingInputEl}
        type="text"
        class="inline-heading-input"
        data-testid="inline-heading-input"
        placeholder="Section heading title… (Enter to save, Esc to cancel)"
        autocomplete="off"
        bind:value={newHeadingTitle}
        aria-label="New heading title"
        onkeydown={(e) => {
          if (e.key === 'Escape') {
            e.stopPropagation();
            addingHeading = false;
          }
        }}
      />
      <button
        type="submit"
        class="btn-primary heading-submit-btn"
        data-testid="inline-heading-submit"
        disabled={!newHeadingTitle.trim()}
      >
        Add Heading
      </button>
      <button
        type="button"
        class="heading-cancel-btn"
        data-testid="inline-heading-cancel"
        onclick={() => (addingHeading = false)}
      >
        Cancel
      </button>
    </form>
  {/if}

  {#if unheadedTasks.length > 0}
    <ul class="spine-list" data-testid="project-unheaded-list">
      {#each unheadedTasks as task (task.id)}
        {@const ctx = buildContext(task)}
        {#if taskRow}
          {@render taskRow(ctx)}
        {:else}
          <TaskRowWithPeek
            context={ctx}
            {checklistItems}
            {orderEntries}
            {engineClient}
            {onMutated}
            {onToggleComplete}
            {onSelectTag}
            {onOpenProject}
            {onOpenArea}
          />
        {/if}
      {/each}
    </ul>
  {:else if projectHeadings.length === 0 && !addingHeading}
    <div class="empty-state" data-testid="project-empty-state">
      No active tasks in this project yet.
    </div>
  {/if}

  {#each activeHeadingSections as { heading, tasks: hTasks } (heading.id)}
    {@const headingCanDrag = !isReadOnly && renamingHeadingId !== heading.id}
    <div
      class="proj-heading-group"
      class:heading-dragging={draggedHeadingId === heading.id}
      class:heading-drop-above={headingDropTargetId === heading.id && headingDropEdge === 'above'}
      class:heading-drop-below={headingDropTargetId === heading.id && headingDropEdge === 'below'}
      role="region"
      aria-label={heading.title}
      data-heading-id={heading.id}
      data-heading-readonly={isReadOnly ? '' : undefined}
      data-heading-drop-edge={headingDropTargetId === heading.id
        ? (headingDropEdge ?? undefined)
        : undefined}
      data-testid={`project-heading-section-${heading.id}`}
      ondragenter={(e) => handleHeadingDragOver(heading, e)}
      ondragover={(e) => handleHeadingDragOver(heading, e)}
      ondragleave={(e) => handleHeadingDragLeave(heading, e)}
      ondrop={(e) => void handleHeadingDrop(heading, e)}
    >
      <div
        class="sec-head proj-sec-head"
        class:heading-draggable={headingCanDrag}
        role="group"
        aria-label={`Heading: ${heading.title}`}
        draggable={headingCanDrag}
        data-testid={`project-heading-header-${heading.id}`}
        onpointerdowncapture={handleHeadingPointerDownCapture}
        onmousedowncapture={handleHeadingPointerDownCapture}
        ondragstart={(e) => handleHeadingDragStart(heading, e)}
        ondragend={handleHeadingDragEnd}
      >
        {#if headingCanDrag}
          <span
            class="heading-drag-grip"
            data-testid={`heading-drag-grip-${heading.id}`}
            aria-hidden="true"
            title="Drag to reorder heading"
          >
            <svg width="10" height="14" viewBox="0 0 10 14" fill="currentColor" aria-hidden="true">
              <circle cx="2.5" cy="2.5" r="1.15" />
              <circle cx="7.5" cy="2.5" r="1.15" />
              <circle cx="2.5" cy="7" r="1.15" />
              <circle cx="7.5" cy="7" r="1.15" />
              <circle cx="2.5" cy="11.5" r="1.15" />
              <circle cx="7.5" cy="11.5" r="1.15" />
            </svg>
          </span>
        {/if}
        {#if renamingHeadingId === heading.id}
          <form
            class="rename-heading-form"
            data-testid={`heading-rename-form-${heading.id}`}
            onsubmit={(e) => void submitRenameHeading(heading, e)}
          >
            <input
              type="text"
              class="rename-heading-input"
              data-testid={`heading-rename-input-${heading.id}`}
              bind:value={renameHeadingDraft}
              aria-label="Rename heading"
              onblur={() => void submitRenameHeading(heading)}
              onkeydown={(e) => {
                if (e.key === 'Escape') {
                  e.stopPropagation();
                  renamingHeadingId = null;
                }
              }}
            />
            <button type="submit" class="btn-primary rename-save-btn">Save</button>
          </form>
        {:else}
          <h2 class="project-heading">
            <button
              type="button"
              class="heading-title-btn"
              data-testid={`heading-title-${heading.id}`}
              title="Click to rename heading"
              onclick={() => startRenameHeading(heading)}
            >
              {heading.title}
            </button>
          </h2>
        {/if}

        {#if !isReadOnly}
          <div class="proj-sec-actions">
            <button
              type="button"
              class="archive-heading-btn"
              data-archive-heading={heading.id}
              data-no-drag="true"
              data-testid={`archive-heading-${heading.id}`}
              title="Archive heading"
              aria-label={`Archive heading ${heading.title}`}
              onclick={() => void handleArchiveHeading(heading)}
            >
              <Icon name="archive-box" size={14} />
            </button>
          </div>
        {/if}
      </div>

      {#if hTasks.length === 0}
        <p
          class="quiet-hint"
          class:heading-drop-ready={showHeadingDropPrompt}
          data-heading-dropzone
        >
          {showHeadingDropPrompt ? 'Drop here' : 'No active tasks under this heading.'}
        </p>
      {:else}
        <ul class="spine-list">
          {#each hTasks as task (task.id)}
            {@const ctx = buildContext(task)}
            {#if taskRow}
              {@render taskRow(ctx)}
            {:else}
              <TaskRowWithPeek
                context={ctx}
                {checklistItems}
                {orderEntries}
                {engineClient}
                {onMutated}
                {onToggleComplete}
                {onSelectTag}
                {onOpenProject}
                {onOpenArea}
              />
            {/if}
          {/each}
        </ul>
      {/if}
    </div>
  {/each}

  {#if projectLaterTasks.length > 0}
    <div class="disclosure-wrap" data-testid="project-later-section">
      <button
        type="button"
        class="disclosure-btn"
        data-testid="toggle-later"
        aria-expanded={showLater}
        onclick={() => (showLater = !showLater)}
      >
        {showLater
          ? `▾ Hide Later (${projectLaterTasks.length})`
          : `▸ Later (${projectLaterTasks.length})`}
      </button>
      {#if showLater}
        <ul class="spine-list" data-testid="project-later-list">
          {#each projectLaterTasks as task (task.id)}
            {@const ctx = buildContext(task, { showStartPrefix: true })}
            {#if taskRow}
              {@render taskRow(ctx)}
            {:else}
              <TaskRowWithPeek
                context={ctx}
                {checklistItems}
                {orderEntries}
                {engineClient}
                {onMutated}
                {onToggleComplete}
                {onSelectTag}
                {onOpenProject}
                {onOpenArea}
              />
            {/if}
          {/each}
        </ul>
      {/if}
    </div>
  {/if}

  {#if projectLoggedTasks.length > 0}
    <div class="disclosure-wrap" data-testid="project-logged-section">
      <button
        type="button"
        class="disclosure-btn icon-disclosure-btn"
        data-testid="toggle-logged"
        aria-expanded={showLogged}
        onclick={() => (showLogged = !showLogged)}
      >
        <svg
          class="disclosure-chevron"
          class:is-open={showLogged}
          width="12"
          height="12"
          viewBox="0 0 12 12"
          fill="none"
          stroke="currentColor"
          stroke-width="1.6"
          stroke-linecap="round"
          stroke-linejoin="round"
          aria-hidden="true"
        >
          <path d="m4.5 2.5 3.5 3.5-3.5 3.5" />
        </svg>
        <Icon name="check-circle" size={14} />
        <span>Logged items ({projectLoggedTasks.length})</span>
      </button>
      {#if showLogged}
        <ul class="spine-list" data-testid="project-logged-list">
          {#each projectLoggedTasks as task (task.id)}
            {@const ctx = buildContext(task, { showStopDate: true })}
            {#if taskRow}
              {@render taskRow(ctx)}
            {:else}
              <TaskRowWithPeek
                context={ctx}
                {checklistItems}
                {orderEntries}
                {engineClient}
                {onMutated}
                {onToggleComplete}
                {onSelectTag}
                {onOpenProject}
                {onOpenArea}
              />
            {/if}
          {/each}
        </ul>
      {/if}
    </div>
  {/if}

  {#if archivedHeadings.length > 0}
    <div class="disclosure-wrap archived-headings-wrap" data-testid="project-archived-headings-section">
      <button
        type="button"
        class="disclosure-btn icon-disclosure-btn"
        data-testid="toggle-archived-headings"
        aria-expanded={showArchivedHeadings}
        onclick={() => (showArchivedHeadings = !showArchivedHeadings)}
      >
        <svg
          class="disclosure-chevron"
          class:is-open={showArchivedHeadings}
          width="12"
          height="12"
          viewBox="0 0 12 12"
          fill="none"
          stroke="currentColor"
          stroke-width="1.6"
          stroke-linecap="round"
          stroke-linejoin="round"
          aria-hidden="true"
        >
          <path d="m4.5 2.5 3.5 3.5-3.5 3.5" />
        </svg>
        <Icon name="archive-box" size={14} />
        <span>Archived headings ({archivedHeadings.length})</span>
      </button>

      {#if showArchivedHeadings}
        <div class="archived-headings-list" data-testid="project-archived-headings-list">
          {#each archivedHeadings as heading (heading.id)}
            {@const hTasks = archivedHeadingTasksById[heading.id] ?? []}
            {@const openTasks = archivedHeadingOpenTasksById[heading.id] ?? []}
            {@const isTrashing = trashingHeadingId === heading.id}
            <div
              class="archived-heading-card"
              role="region"
              aria-label={`Archived heading: ${heading.title}`}
              data-archived-heading-id={heading.id}
              data-testid={`archived-heading-section-${heading.id}`}
            >
              <div class="archived-heading-head" class:is-trashing={isTrashing}>
                <div class="archived-heading-meta">
                  <span class="archived-heading-ico" aria-hidden="true">
                    <Icon name="archive-box" size={14} />
                  </span>
                  <h3
                    class="archived-heading-title"
                    data-testid={`archived-heading-title-${heading.id}`}
                  >
                    {heading.title}
                  </h3>
                  <span
                    class="archived-heading-count"
                    data-testid={`archived-heading-count-${heading.id}`}
                  >
                    {hTasks.length} {hTasks.length === 1 ? 'task' : 'tasks'}
                  </span>
                </div>

                {#if !isReadOnly}
                  {#if !isTrashing}
                    <div
                      class="archived-heading-actions"
                      data-testid={`archived-heading-actions-${heading.id}`}
                    >
                      <button
                        type="button"
                        class="archived-heading-icon-btn"
                        data-unarchive-heading={heading.id}
                        data-testid={`unarchive-heading-${heading.id}`}
                        title="Unarchive heading"
                        aria-label={`Unarchive heading ${heading.title}`}
                        onclick={() => void handleUnarchiveHeading(heading)}
                      >
                        <Icon name="undo" size={14} />
                      </button>
                      <button
                        type="button"
                        class="archived-heading-icon-btn is-danger"
                        data-trash-heading={heading.id}
                        data-testid={`trash-heading-${heading.id}`}
                        title="Move heading to Trash"
                        aria-label={`Move heading ${heading.title} to Trash`}
                        onclick={() => handleTrashHeadingClick(heading)}
                      >
                        <Icon name="trash" size={14} />
                      </button>
                    </div>
                  {:else}
                    <div
                      class="archived-trash-choices"
                      role="group"
                      aria-label={`Trash options for heading ${heading.title}`}
                      data-testid={`trash-heading-choices-${heading.id}`}
                    >
                      <button
                        type="button"
                        class="trash-choice-pill"
                        data-testid={`trash-heading-keep-${heading.id}`}
                        title={`Keep ${openTasks.length} ${openTasks.length === 1 ? 'task' : 'tasks'} in project`}
                        aria-label="Keep tasks"
                        onclick={() => void handleTrashHeading(heading, false, openTasks)}
                      >
                        <span class="trash-choice-ico" aria-hidden="true">
                          <Icon name="folder" size={14} />
                        </span>
                        <span class="trash-choice-label">Keep tasks</span>
                      </button>
                      <button
                        type="button"
                        class="trash-choice-pill is-danger"
                        data-testid={`trash-heading-all-${heading.id}`}
                        title={`Trash heading and ${openTasks.length} ${openTasks.length === 1 ? 'task' : 'tasks'}`}
                        aria-label="Trash all"
                        onclick={() => void handleTrashHeading(heading, true, openTasks)}
                      >
                        <span class="trash-choice-ico" aria-hidden="true">
                          <Icon name="trash" size={14} />
                        </span>
                        <span class="trash-choice-label">Trash all</span>
                      </button>
                      <button
                        type="button"
                        class="trash-choice-pill is-cancel"
                        data-testid={`trash-heading-cancel-${heading.id}`}
                        title="Cancel"
                        aria-label="Cancel"
                        onclick={() => (trashingHeadingId = null)}
                      >
                        <span class="trash-choice-ico" aria-hidden="true">
                          <Icon name="x" size={14} />
                        </span>
                        <span class="trash-choice-label">Cancel</span>
                      </button>
                    </div>
                  {/if}
                {/if}
              </div>

              {#if hTasks.length === 0}
                <p
                  class="archived-empty-hint"
                  data-testid={`archived-heading-tasks-${heading.id}`}
                >
                  No tasks under this archived heading.
                </p>
              {:else}
                <ul
                  class="archived-task-list"
                  data-testid={`archived-heading-tasks-${heading.id}`}
                >
                  {#each hTasks as task (task.id)}
                    {@const status = task.lifecycle.status}
                    <li
                      class="archived-task-row"
                      class:is-closed={status !== 'open'}
                      data-testid={`archived-heading-task-${task.id}`}
                      data-task-status={status}
                    >
                      <span
                        class="archived-task-status"
                        class:is-completed={status === 'completed'}
                        class:is-canceled={status === 'canceled'}
                        aria-hidden="true"
                      >
                        {#if status === 'completed'}
                          <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                            <circle cx="8" cy="8" r="6" />
                            <path d="m5.4 8.2 1.8 1.8 3.4-3.6" />
                          </svg>
                        {:else if status === 'canceled'}
                          <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                            <circle cx="8" cy="8" r="6" />
                            <path d="m5.8 5.8 4.4 4.4M10.2 5.8l-4.4 4.4" />
                          </svg>
                        {:else}
                          <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5">
                            <circle cx="8" cy="8" r="6" />
                          </svg>
                        {/if}
                      </span>
                      <span class="archived-task-title">{task.title}</span>
                      {#if status === 'completed'}
                        <span class="archived-task-badge">Completed</span>
                      {:else if status === 'canceled'}
                        <span class="archived-task-badge">Canceled</span>
                      {/if}
                    </li>
                  {/each}
                </ul>
              {/if}
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}
</section>

<!-- Plan / When FloatingSurface -->
<FloatingSurface
  bind:open={planMenuOpen}
  anchor={planAnchor}
  label="Plan project"
  mobileTitle="When"
  testId="proj-plan-surface"
>
  <div class="surface-stack">
    <form class="surface-nl-form" onsubmit={(e) => void submitNaturalPlan(e)}>
      <input
        type="text"
        placeholder="today, fri, next week, someday…"
        bind:value={planNaturalInput}
        aria-label="Project schedule expression"
      />
    </form>
    <button
      type="button"
      class="surface-action-row"
      onclick={() => void applyPlanning({ scheduled: todayIso }, 'Project planned for Today')}
    >
      <span class="surface-action-lead">
        <Icon name="star" size={15} />
        <span>Today</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row"
      onclick={() => void applyPlanning('active', 'Project set to Anytime')}
    >
      <span class="surface-action-lead">
        <Icon name="layers" size={15} />
        <span>Anytime</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row"
      onclick={() => void applyPlanning('someday', 'Parked project in Someday')}
    >
      <span class="surface-action-lead">
        <Icon name="archive-box" size={15} />
        <span>Someday</span>
      </span>
    </button>
  </div>
</FloatingSurface>

<!-- Deadline FloatingSurface -->
<FloatingSurface
  bind:open={deadlineMenuOpen}
  anchor={deadlineAnchor}
  label="Project deadline"
  mobileTitle="Deadline"
  testId="proj-deadline-surface"
>
  <div class="surface-stack">
    <form class="surface-nl-form" onsubmit={(e) => void submitNaturalDeadline(e)}>
      <input
        type="text"
        placeholder="fri, in 7d, 2026-12-20, or clear…"
        bind:value={deadlineNaturalInput}
        aria-label="Project deadline expression"
      />
    </form>
    <input
      type="date"
      value={activeProject?.deadline ?? ''}
      aria-label="Pick project deadline date"
      onchange={(e) => {
        const val = (e.currentTarget as HTMLInputElement).value;
        void applyDeadline(val || null);
      }}
    />
    {#if activeProject?.deadline}
      <button
        type="button"
        class="surface-action-row danger-row"
        onclick={() => void applyDeadline(null)}
      >
        <span>Clear deadline</span>
      </button>
    {/if}
  </div>
</FloatingSurface>

<!-- Tags FloatingSurface -->
<FloatingSurface
  bind:open={tagsMenuOpen}
  anchor={tagsAnchor}
  label="Project tags"
  mobileTitle="Tags"
  testId="proj-tags-surface"
>
  <div class="surface-stack">
    {#if engineClient}
      <form class="surface-tag-form" onsubmit={(e) => void createAndAttachTag(e)}>
        <input
          type="text"
          placeholder="Add #tag…"
          bind:value={newTagDraft}
          aria-label="New project tag"
        />
        <button type="submit" class="btn-primary tag-go-btn" disabled={!newTagDraft.trim()}>
          Add
        </button>
      </form>
    {/if}
    {#if tags.length === 0}
      <p class="surface-empty">No tags yet.</p>
    {:else}
      {#each tags as tag (tag.id)}
        {@const attached = activeProject?.tag_ids.includes(tag.id) ?? false}
        <button
          type="button"
          class="surface-action-row"
          onclick={() => void toggleProjectTag(tag.id)}
        >
          <span class="surface-action-lead">
            <Icon name="tag" size={14} />
            <span>#{tag.name}</span>
          </span>
          <span class="tag-check-mark">{attached ? '✓' : ''}</span>
        </button>
      {/each}
    {/if}
  </div>
</FloatingSurface>

<!-- Overflow (•••) FloatingSurface -->
<FloatingSurface
  bind:open={moreMenuOpen}
  anchor={moreAnchor}
  align="end"
  label="Project actions"
  mobileTitle="Project Actions"
  testId="proj-more-menu"
>
  <div class="surface-stack">
    <button
      type="button"
      class="surface-action-row"
      data-testid="proj-menu-add-heading"
      onclick={() => void openInlineHeadingCreator()}
    >
      <span class="surface-action-lead">
        <Icon name="plus" size={15} />
        <span>Add Heading</span>
      </span>
    </button>

    <button
      type="button"
      class="surface-action-row"
      data-testid="proj-menu-someday"
      onclick={() =>
        void applyPlanning(
          isSomedayProject ? 'active' : 'someday',
          isSomedayProject ? 'Activated project from Someday' : 'Parked project in Someday',
        )}
    >
      <span class="surface-action-lead">
        <Icon name="archive-box" size={15} />
        <span>{isSomedayProject ? 'Activate from Someday' : 'Park Someday'}</span>
      </span>
    </button>

    <button
      type="button"
      class="surface-action-row"
      data-testid="proj-menu-duplicate"
      onclick={() => void handleDuplicateProject()}
    >
      <span class="surface-action-lead">
        <Icon name="layers" size={15} />
        <span>Duplicate Project</span>
      </span>
    </button>

    <div class="menu-sep" role="separator"></div>

    <button
      type="button"
      class="surface-action-row accent-row"
      data-testid="proj-menu-complete"
      disabled={isCompletedProject}
      onclick={requestCompleteProject}
    >
      <span class="surface-action-lead">
        <Icon name="check-circle" size={15} />
        <span>
          {isCompletedProject
            ? 'Project Completed'
            : `Complete Project${openChildTasks.length > 0 ? ` (${openChildTasks.length} open)` : ''}`}
        </span>
      </span>
    </button>

    <button
      type="button"
      class="surface-action-row danger-row"
      data-testid="proj-menu-trash"
      onclick={() => void handleTrashProject()}
    >
      <span class="surface-action-lead">
        <Icon name="trash" size={15} />
        <span>Move to Trash</span>
      </span>
    </button>
  </div>
</FloatingSurface>

<style>
  .share-hdr-btn {
    margin-left: auto;
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 28px;
    padding: 0 9px;
    border-radius: 7px;
    color: var(--muted);
    background: transparent;
    border: 1px solid transparent;
    font-size: 12px;
    font-weight: 560;
    flex: none;
  }

  .share-hdr-btn:hover,
  .share-hdr-btn.is-shared {
    color: var(--ink-soft);
    background: var(--row-hover);
    border-color: var(--line);
  }

  .share-count-badge {
    font-size: 11px;
    font-weight: 620;
    font-variant-numeric: tabular-nums;
    color: var(--muted);
  }

  .viewer-lock-banner {
    padding: 8px 11px;
    border-radius: 9px;
    background: var(--input);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    font-size: 12.4px;
    line-height: 1.4;
  }

  .proj-presence-wrap {
    margin: 6px 0 6px;
  }
  .proj-page-head {
    margin-bottom: 10px;
  }

  .proj-area-crumb {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 0 0 4px;
    font-size: 12px;
    font-weight: 560;
    color: var(--muted);
  }

  .proj-area-crumb:hover {
    color: var(--accent);
    background: transparent;
  }

  .proj-title-row {
    align-items: center;
  }

  .proj-title-btn {
    padding: 0;
    font: inherit;
    font-size: inherit;
    font-weight: inherit;
    letter-spacing: inherit;
    color: var(--ink);
    border-radius: 6px;
  }

  .proj-title-btn:hover {
    background: var(--row-hover);
  }

  .proj-title-btn.is-done {
    color: var(--muted);
    text-decoration: line-through;
  }

  .proj-title-form {
    display: flex;
    align-items: center;
    gap: 10px;
    flex: 1;
    min-width: 0;
  }

  .proj-title-input {
    flex: 1;
    min-width: 0;
    font-size: 24px;
    font-weight: 700;
    letter-spacing: -0.02em;
    padding: 2px 6px;
  }

  /* v57 Single-row 27px metadata bar */
  .proj-meta-bar {
    display: flex;
    flex-wrap: nowrap;
    align-items: center;
    gap: 6px;
    height: 27px;
    min-height: 27px;
    margin: 9px 0 8px;
    padding: 0;
    overflow-x: auto;
    scrollbar-width: none;
  }

  .proj-meta-bar::-webkit-scrollbar {
    display: none;
  }

  .proj-pill {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 27px;
    padding: 0 9px;
    border-radius: 7px;
    border: 1px solid var(--line);
    background: var(--card);
    color: var(--ink-soft);
    font-size: 12px;
    font-weight: 540;
    line-height: 1;
    white-space: nowrap;
    flex: none;
  }

  .proj-pill:hover {
    border-color: var(--card-border);
    background: var(--row-hover);
    color: var(--ink);
  }

  .proj-pill.active {
    background: var(--accent-soft);
    border-color: var(--select-border);
    color: var(--accent);
  }

  .proj-pill.overdue {
    background: var(--danger-soft);
    border-color: var(--danger);
    color: var(--danger);
  }

  .proj-effort-pill {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 27px;
    padding: 0 8px;
    border-radius: 7px;
    background: var(--line-soft);
    color: var(--muted);
    font-size: 12px;
    font-weight: 540;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
    flex: none;
  }

  .proj-more-wrap {
    margin-left: auto;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 27px;
    flex: none;
  }

  .proj-more-btn {
    width: 27px;
    height: 27px;
    padding: 0;
    display: inline-grid;
    place-items: center;
    border-radius: 7px;
    border: 1px solid var(--line);
    background: var(--card);
    color: var(--muted);
    flex: none;
  }

  .proj-more-btn:hover,
  .proj-more-btn.is-open {
    border-color: var(--card-border);
    color: var(--ink);
    background: var(--row-hover);
  }

  .inline-confirm-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 9px 12px;
    margin: 6px 0 8px;
    border-radius: 10px;
    background: var(--accent-soft);
    border: 1px solid var(--select-border);
    font-size: 13px;
    color: var(--ink);
  }

  .confirm-actions {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }

  .confirm-ok-btn {
    font-size: 12px;
    padding: 5px 11px;
  }

  .confirm-cancel-btn {
    font-size: 12px;
    color: var(--muted);
    padding: 5px 9px;
  }

  .proj-completed-banner {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 4px 10px;
    margin: 4px 0 6px;
    border-radius: 8px;
    background: var(--mint-soft);
    color: var(--mint);
    font-size: 12.5px;
    font-weight: 600;
  }

  .inline-heading-card {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 7px 10px;
    margin: 8px 0 12px;
    border-radius: 10px;
    background: var(--card);
    border: 1px solid var(--select-border);
    box-shadow: 0 2px 8px rgba(15, 23, 42, 0.05);
  }

  .heading-glyph {
    color: var(--accent);
    font-weight: 700;
    font-size: 14px;
  }

  .inline-heading-input {
    flex: 1;
    min-width: 0;
    border: 0;
    background: transparent;
    padding: 3px 4px;
    font-size: 13.5px;
  }

  .inline-heading-input:focus {
    outline: none;
  }

  .heading-submit-btn {
    font-size: 12px;
    padding: 4px 10px;
    white-space: nowrap;
  }

  .heading-cancel-btn {
    font-size: 12px;
    color: var(--muted);
    padding: 4px 8px;
  }

  .proj-heading-group {
    position: relative;
    border-radius: 6px;
  }

  .proj-heading-group.heading-dragging {
    opacity: 0.45;
  }

  .proj-heading-group.heading-drop-above::before,
  .proj-heading-group.heading-drop-below::after {
    content: '';
    position: absolute;
    left: 0;
    right: 0;
    height: 2px;
    border-radius: 999px;
    background: var(--accent);
    pointer-events: none;
  }

  .proj-heading-group.heading-drop-above::before {
    top: -4px;
  }

  .proj-heading-group.heading-drop-below::after {
    bottom: -4px;
  }

  .sec-head {
    margin: 20px 0 8px;
    padding-bottom: 6px;
    border-bottom: 1px solid var(--line);
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .proj-sec-head {
    position: relative;
  }

  .proj-sec-head.heading-draggable {
    cursor: grab;
  }

  .proj-sec-head.heading-draggable:active {
    cursor: grabbing;
  }

  .heading-drag-grip {
    position: absolute;
    left: -15px;
    top: 50%;
    transform: translateY(-60%);
    width: 14px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: var(--muted-faint);
    opacity: 0;
    cursor: grab;
    user-select: none;
    transition: opacity 0.12s ease;
  }

  .proj-sec-head:hover .heading-drag-grip,
  .proj-sec-head:focus-within .heading-drag-grip {
    opacity: 0.72;
  }

  @media (max-width: 780px) {
    .heading-drag-grip {
      display: none;
    }
  }

  .project-heading {
    margin: 0;
    font-size: 14px;
    font-weight: 650;
    color: var(--accent);
  }

  .heading-title-btn {
    padding: 0;
    font: inherit;
    color: var(--accent);
    border-radius: 4px;
  }

  .heading-title-btn:hover {
    background: var(--accent-soft);
  }

  .rename-heading-form {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: 1;
    min-width: 0;
  }

  .rename-heading-input {
    flex: 1;
    min-width: 0;
    font-size: 13.5px;
    padding: 3px 7px;
  }

  .rename-save-btn {
    font-size: 11.5px;
    padding: 3px 9px;
  }

  .proj-sec-actions {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex: none;
  }

  .archive-heading-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 26px;
    height: 26px;
    padding: 0;
    color: var(--muted);
    border-radius: 6px;
    opacity: 0;
    transition: opacity 0.12s ease, color 0.12s ease, background 0.12s ease;
  }

  .proj-sec-head:hover .archive-heading-btn,
  .proj-sec-head:focus-within .archive-heading-btn,
  .archive-heading-btn:focus-visible {
    opacity: 1;
  }

  button.archive-heading-btn:hover:not(:disabled) {
    color: var(--danger);
    background: var(--danger-soft);
  }

  button.archive-heading-btn:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .disclosure-wrap {
    margin-top: 14px;
  }

  .disclosure-btn {
    font-size: 12.5px;
    font-weight: 560;
    color: var(--muted);
    padding: 4px 8px;
    border-radius: 7px;
    transition: background 0.12s ease, color 0.12s ease;
  }

  .disclosure-btn:hover {
    color: var(--ink);
  }

  button.icon-disclosure-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }

  button.icon-disclosure-btn:hover:not(:disabled) {
    color: var(--ink);
    background: var(--row-hover);
  }

  button.icon-disclosure-btn:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
    color: var(--ink);
  }

  .disclosure-chevron {
    flex: none;
    transition: transform 0.14s ease;
  }

  .disclosure-chevron.is-open {
    transform: rotate(90deg);
  }

  .archived-headings-list {
    margin-top: 8px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .archived-heading-card {
    border: 1px solid var(--line);
    border-radius: 10px;
    background: var(--rail);
    padding: 10px 12px;
  }

  .archived-heading-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding-bottom: 8px;
    border-bottom: 1px solid var(--line);
  }

  .archived-heading-meta {
    display: flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }

  .archived-heading-ico {
    display: inline-flex;
    align-items: center;
    color: var(--muted);
    flex: none;
  }

  .archived-heading-title {
    margin: 0;
    font-size: 13.5px;
    font-weight: 600;
    color: var(--ink-soft);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .archived-heading-count {
    font-size: 11.5px;
    font-weight: 500;
    color: var(--muted);
    background: var(--card);
    border: 1px solid var(--line);
    border-radius: 999px;
    padding: 1px 7px;
    flex: none;
  }

  .archived-heading-actions {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex: none;
  }

  .archived-heading-icon-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 26px;
    height: 26px;
    padding: 0;
    color: var(--muted);
    background: transparent;
    border: 1px solid transparent;
    border-radius: 6px;
    flex: none;
    transition: color 0.12s ease, background 0.12s ease, border-color 0.12s ease;
  }

  button.archived-heading-icon-btn:hover:not(:disabled) {
    color: var(--accent);
    background: var(--accent-soft);
    border-color: var(--select-border);
  }

  button.archived-heading-icon-btn.is-danger:hover:not(:disabled) {
    color: var(--danger);
    background: var(--danger-soft);
    border-color: color-mix(in srgb, var(--danger) 32%, transparent);
  }

  button.archived-heading-icon-btn:focus-visible,
  button.trash-choice-pill:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .archived-trash-choices {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    flex: none;
  }

  .trash-choice-pill {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    height: 26px;
    padding: 0 6px;
    border-radius: 7px;
    border: 1px solid var(--card-border);
    background: var(--card);
    color: var(--ink-soft);
    font-size: 12px;
    font-weight: 560;
    flex: none;
    transition:
      padding 0.16s ease,
      color 0.12s ease,
      background 0.12s ease,
      border-color 0.12s ease;
  }

  .trash-choice-ico {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }

  .trash-choice-label {
    display: inline-block;
    max-width: 0;
    opacity: 0;
    overflow: hidden;
    white-space: nowrap;
    margin-left: 0;
    transition:
      max-width 0.16s ease,
      opacity 0.14s ease,
      margin-left 0.16s ease;
  }

  button.trash-choice-pill:hover:not(:disabled),
  button.trash-choice-pill:focus-visible {
    padding: 0 9px;
    color: var(--accent);
    background: var(--accent-soft);
    border-color: var(--select-border);
  }

  button.trash-choice-pill:hover:not(:disabled) .trash-choice-label,
  button.trash-choice-pill:focus-visible .trash-choice-label {
    max-width: 96px;
    opacity: 1;
    margin-left: 5px;
  }

  .trash-choice-pill.is-danger {
    color: var(--danger);
    background: var(--danger-soft);
    border-color: color-mix(in srgb, var(--danger) 28%, transparent);
  }

  button.trash-choice-pill.is-danger:hover:not(:disabled),
  button.trash-choice-pill.is-danger:focus-visible {
    color: var(--danger);
    background: color-mix(in srgb, var(--danger) 18%, transparent);
    border-color: color-mix(in srgb, var(--danger) 46%, transparent);
  }

  .trash-choice-pill.is-cancel {
    color: var(--muted);
  }

  button.trash-choice-pill.is-cancel:hover:not(:disabled),
  button.trash-choice-pill.is-cancel:focus-visible {
    color: var(--ink);
    background: var(--row-hover);
    border-color: var(--line);
  }

  .archived-task-list {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .archived-task-row {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 6px;
    border-radius: 6px;
    font-size: 13.5px;
    color: var(--muted);
  }

  .archived-task-row.is-closed .archived-task-title {
    text-decoration: line-through;
    color: var(--muted-faint);
  }

  .archived-task-status {
    display: inline-flex;
    align-items: center;
    color: var(--check);
    flex: none;
  }

  .archived-task-status.is-completed {
    color: var(--mint);
  }

  .archived-task-status.is-canceled {
    color: var(--muted-faint);
  }

  .archived-task-title {
    min-width: 0;
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .archived-task-badge {
    font-size: 11px;
    color: var(--muted-faint);
    border: 1px solid var(--line);
    border-radius: 999px;
    padding: 0 6px;
    flex: none;
  }

  .archived-empty-hint {
    margin: 8px 0 2px;
    font-size: 12.5px;
    color: var(--muted-faint);
  }

  .quiet-hint {
    font-size: 12.5px;
    line-height: 20px;
    color: var(--muted);
    margin: 4px 0 8px;
    box-sizing: border-box;
    min-height: 32px;
    padding: 6px 8px;
    border-radius: 7px;
    outline: 1px dashed transparent;
    outline-offset: -1px;
    transition:
      background 0.12s ease,
      outline-color 0.12s ease,
      color 0.12s ease;
  }

  .quiet-hint.heading-drop-ready {
    color: var(--accent);
    background: var(--row-hover);
    outline-color: var(--select-border);
  }

  .quiet-hint:global(.drop-target-active) {
    color: var(--accent);
    background: var(--accent-soft);
    outline-color: var(--accent);
  }

  .empty-state {
    padding: 28px 16px;
    text-align: center;
    font-size: 13.5px;
    color: var(--muted);
    border: 1px dashed var(--line);
    border-radius: 12px;
    margin-top: 8px;
  }

  .surface-stack {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .surface-nl-form input {
    width: 100%;
    font-size: 13px;
  }

  .surface-tag-form {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 4px;
  }

  .surface-tag-form input {
    flex: 1;
    min-width: 0;
    font-size: 13px;
  }

  .tag-go-btn {
    font-size: 12px;
    padding: 5px 9px;
  }

  .surface-empty {
    margin: 4px;
    font-size: 12.5px;
    color: var(--muted);
  }

  .tag-check-mark {
    color: var(--accent);
    font-weight: 700;
    font-size: 12px;
  }

  .menu-sep {
    height: 1px;
    background: var(--line);
    margin: 3px 0;
  }

  .accent-row {
    color: var(--accent);
    font-weight: 600;
  }

  .danger-row {
    color: var(--danger);
  }

  @media (max-width: 780px) {
    .proj-meta-bar {
      height: auto;
      min-height: 34px;
    }

    .proj-pill,
    .proj-effort-pill,
    .proj-more-btn {
      height: 32px;
    }

    .archive-heading-btn {
      width: 32px;
      height: 32px;
      opacity: 1;
    }

    .archived-heading-icon-btn {
      width: 32px;
      height: 32px;
    }

    .archived-heading-head.is-trashing {
      flex-direction: column;
      align-items: stretch;
      gap: 8px;
    }

    .archived-trash-choices {
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      gap: 6px;
      width: 100%;
    }

    .trash-choice-pill {
      min-height: 32px;
      height: auto;
      padding: 5px 10px;
      gap: 5px;
    }

    button.trash-choice-pill:hover:not(:disabled),
    button.trash-choice-pill:focus-visible {
      padding: 5px 10px;
    }

    .trash-choice-label,
    button.trash-choice-pill:hover:not(:disabled) .trash-choice-label,
    button.trash-choice-pill:focus-visible .trash-choice-label {
      max-width: none;
      opacity: 1;
      margin-left: 0;
    }
  }
</style>
