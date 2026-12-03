<script lang="ts">
  import { onMount, untrack, type Snippet } from 'svelte';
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
    PlanningBucket,
    ProcessingState,
    Project,
    Task,
    TaskParent,
    UserTaskPlan,
  } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';
  import type {
    ChecklistItemEntity,
    ChecklistSlotProps,
    NotesSlotProps,
    ReminderEntity,
    RepeatCadencePreset,
    RepeatModeOption,
  } from '../task-editor';
  import {
    computeDeadlineBadge,
    formatMoveBreadcrumb,
    formatWhenPillLabel,
    handleTitleArrowDown,
    parseRepeatConfig,
    readTitleField,
    splitDirectAndInheritedTags,
    titleMirrorText,
  } from '../task-editor/model';
  import DeadlinePicker from '../task-editor/pickers/DeadlinePicker.svelte';
  import EffortPicker from '../task-editor/pickers/EffortPicker.svelte';
  import MovePicker from '../task-editor/pickers/MovePicker.svelte';
  import RepeatReminderPicker from '../task-editor/pickers/RepeatReminderPicker.svelte';
  import TagPicker from '../task-editor/pickers/TagPicker.svelte';
  import WhenPicker from '../task-editor/pickers/WhenPicker.svelte';
  import { EditingPresenceBanner } from '../presence';
  import {
    formatEffort,
    getTaskScheduledDate,
    type HeadingEntity,
    type RepeatTemplateEntity,
    type TagEntity,
  } from '../views/model';

  type PickerKind = 'when' | 'deadline' | 'move' | 'tags' | 'effort' | 'repeat' | null;

  interface Props {
    task: Task;
    plan?: UserTaskPlan;
    todayIso: string;
    allTags: readonly TagEntity[];
    projects: readonly Project[];
    areas: readonly Area[];
    headings: readonly HeadingEntity[];
    checklistItems?: readonly ChecklistItemEntity[];
    reminder?: ReminderEntity;
    repeatTemplate?: RepeatTemplateEntity;
    debounceMs?: number;
    readOnly?: boolean;
    draftScope?: string;
    onSaveContent: (
      taskId: string,
      patch: { title?: string; notes?: string },
      originScope?: string,
    ) => boolean | void | Promise<boolean | void>;
    onToggleComplete: (taskId: string) => void | Promise<void>;
    onSelectWhen: (taskId: string, planning: PlanningBucket, evening: boolean) => void | Promise<void>;
    onClearWhen: (taskId: string) => void | Promise<void>;
    onSelectDeadline: (taskId: string, deadlineIso: string | null) => void | Promise<void>;
    onMoveTask: (
      taskId: string,
      parent: TaskParent | null,
      processing: ProcessingState,
    ) => void | Promise<void>;
    onCreateProjectAndMove: (taskId: string, projectTitle: string) => void | Promise<void>;
    onToggleTag: (taskId: string, tagId: string) => void | Promise<void>;
    onCreateAndAttachTag: (taskId: string, tagName: string) => void | Promise<void>;
    onSetEffort: (taskId: string, minutes: number | null) => void | Promise<void>;
    onSetReminder: (taskId: string, time: string | null) => void | Promise<void>;
    onSaveRepeat: (
      taskId: string,
      config: { cadence: RepeatCadencePreset; interval: number; mode: RepeatModeOption },
    ) => void | Promise<void>;
    onPauseRepeat?: (taskId: string, paused: boolean) => void | Promise<void>;
    onStopRepeat?: (taskId: string) => void | Promise<void>;
    onDuplicate: (taskId: string) => void | Promise<void>;
    onConvertToProject: (taskId: string) => void | Promise<void>;
    onToggleCancel: (taskId: string) => void | Promise<void>;
    onTrash: (taskId: string) => void | Promise<void>;
    onClose: () => void;
    editingNotice?: string | null;
    onBeginEditing?: (taskId: string, field?: string) => void;
    onEndEditing?: (taskId: string) => void;
    notesSlot?: Snippet<[NotesSlotProps]>;
    checklistSlot?: Snippet<[ChecklistSlotProps]>;
  }

  let {
    task,
    plan,
    todayIso,
    allTags,
    projects,
    areas,
    headings,
    checklistItems = [],
    reminder,
    repeatTemplate,
    readOnly = false,
    draftScope,
    onSaveContent,
    onToggleComplete,
    onSelectWhen,
    onClearWhen,
    onSelectDeadline,
    onMoveTask,
    onCreateProjectAndMove,
    onToggleTag,
    onCreateAndAttachTag,
    onSetEffort,
    onSetReminder,
    onSaveRepeat,
    onPauseRepeat,
    onStopRepeat,
    onDuplicate,
    onConvertToProject,
    onToggleCancel,
    onTrash,
    onClose,
    editingNotice = null,
    onBeginEditing,
    onEndEditing,
    notesSlot,
    checklistSlot,
  }: Props = $props();

  let titleInputEl = $state<HTMLTextAreaElement | null>(null);
  let titleMirrorEl = $state<HTMLSpanElement | null>(null);
  let notesWrapEl = $state<HTMLDivElement | null>(null);
  let checklistSlotEl = $state<HTMLDivElement | null>(null);
  let activePicker = $state<PickerKind>(null);
  let actionsTriggerEl = $state<HTMLButtonElement | null>(null);
  let actionsSheetOpen = $state(false);

  let trackedTaskId = $state('');
  let trackedDraftScope = '';
  let trackedReadOnly = false;
  let trackedCanFlushTitle = false;
  let trackedCanFlushNotes = false;
  let lastCommittedTitle = $state('');
  let lastCommittedNotes = $state('');
  let draftTitle = $state('');
  let draftNotes = $state('');
  let titleFocused = $state(false);
  let notesFocused = $state(false);
  let checklistFocused = $state(false);
  let hasLiveTitleEdit = $state(false);
  let hasLiveNotesEdit = $state(false);
  let hasOpenEditClaim = $state(false);
  let localSessionExemption = $state(false);
  let editAnywayOverride = $state(false);
  let pendingNotesPreviewHandoff = false;
  let notesPreviewHandoffTimer: ReturnType<typeof setTimeout> | null = null;
  let activePresenceEntityId: string | null = null;
  let activePresenceField: 'title' | 'notes' | 'checklist' | null = null;
  let hadOpenEditClaimBeforePageHide = false;
  let titleDraftKey: string | null = null;
  let titleDraftToken: string | null = null;
  let notesDraftKey: string | null = null;
  let notesDraftToken: string | null = null;
  const pendingFieldSaves: Record<string, number> = {};
  const pendingTitleTokens: Record<string, true> = {};
  const pendingNotesTokens: Record<string, true> = {};
  let canceling = false;
  const pendingSavesByTask: Record<string, Promise<boolean>> = {};

  function pendingTaskKey(scope: string, taskId: string): string {
    return `${scope}:${taskId}`;
  }

  function pendingFieldKey(scope: string, taskId: string, field: 'title' | 'notes'): string {
    return `${scope}:${taskId}:${field}`;
  }

  const hasUncommittedLocalEdit = $derived.by(() => {
    if (readOnly) return false;
    const currentTitle = draftTitle.trim() || lastCommittedTitle || task.title;
    const titleDirty = hasLiveTitleEdit && currentTitle !== lastCommittedTitle;
    const notesDirty = hasLiveNotesEdit && draftNotes !== lastCommittedNotes;
    return titleDirty || notesDirty;
  });
  const hasAnyTextFocus = $derived(titleFocused || notesFocused || checklistFocused);
  const isLocallyEditing = $derived(
    hasOpenEditClaim || hasAnyTextFocus || hasUncommittedLocalEdit || localSessionExemption,
  );
  const effectiveTextReadOnly = $derived(
    readOnly || (Boolean(editingNotice) && !editAnywayOverride && !isLocallyEditing),
  );
  const isSoftReadOnly = $derived(!readOnly && Boolean(editingNotice) && !isLocallyEditing);
  const isOverrideActive = $derived(
    !readOnly && Boolean(editingNotice) && (editAnywayOverride || isLocallyEditing),
  );

  function canFlushTaskField(field: 'title' | 'notes', allowWhenAuthorized = false): boolean {
    if (readOnly) return false;
    if (!editingNotice || editAnywayOverride) return true;
    if (field === 'title') return hasLiveTitleEdit || allowWhenAuthorized;
    return hasLiveNotesEdit || allowWhenAuthorized;
  }

  function emitBeginEditing(
    field: 'title' | 'notes' | 'checklist',
    force = false,
  ): void {
    if (readOnly || effectiveTextReadOnly) return;
    const id = trackedTaskId || task.id;
    if (!id) return;
    if (!force && activePresenceEntityId === id && activePresenceField === field) {
      return;
    }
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

  function clearNotesPreviewHandoff(): void {
    pendingNotesPreviewHandoff = false;
    if (notesPreviewHandoffTimer !== null) {
      clearTimeout(notesPreviewHandoffTimer);
      notesPreviewHandoffTimer = null;
    }
  }

  function handleNotesWrapPointerDown(event: PointerEvent): void {
    if (readOnly || !editingNotice || !hasAnyTextFocus) return;
    const target = event.target;
    if (
      target instanceof Element &&
      notesWrapEl?.contains(target) &&
      target.closest('.md-preview, [role="textbox"]')
    ) {
      clearNotesPreviewHandoff();
      pendingNotesPreviewHandoff = true;
      notesPreviewHandoffTimer = setTimeout(() => {
        notesPreviewHandoffTimer = null;
        if (pendingNotesPreviewHandoff) {
          pendingNotesPreviewHandoff = false;
          if (!titleFocused && !notesFocused && !checklistFocused) {
            localSessionExemption = false;
            if (!hasOpenEditClaim) {
              emitEndEditing();
            }
          }
        }
      }, 150);
    }
  }

  function isTextFieldTarget(target: EventTarget | null | undefined): boolean {
    if (!(target instanceof Element) || !isEditableTextControl(target)) return false;
    if (titleInputEl && target === titleInputEl) return true;
    if (notesWrapEl && notesWrapEl.contains(target)) return true;
    if (checklistSlotEl && checklistSlotEl.contains(target)) return true;
    return false;
  }

  function hasPendingFieldSave(scope: string, taskId: string, field: 'title' | 'notes'): boolean {
    return (pendingFieldSaves[pendingFieldKey(scope, taskId, field)] ?? 0) > 0;
  }

  function adjustPendingFieldSave(
    scope: string,
    taskId: string,
    field: 'title' | 'notes',
    delta: number,
  ): void {
    const key = pendingFieldKey(scope, taskId, field);
    const next = (pendingFieldSaves[key] ?? 0) + delta;
    if (next <= 0) {
      delete pendingFieldSaves[key];
    } else {
      pendingFieldSaves[key] = next;
    }
  }

  function syncFocusFromDom(isReadOnly: boolean): void {
    if (isReadOnly || typeof document === 'undefined') {
      titleFocused = false;
      notesFocused = false;
      return;
    }
    const activeEl = document.activeElement;
    titleFocused = Boolean(titleInputEl && activeEl === titleInputEl);
    notesFocused = Boolean(
      notesWrapEl &&
        activeEl instanceof Element &&
        notesWrapEl.contains(activeEl) &&
        (activeEl instanceof HTMLTextAreaElement || activeEl instanceof HTMLInputElement),
    );
  }

  $effect(() => {
    const currentId = task.id;
    const incomingTitle = task.title;
    const incomingNotes = task.notes;
    const currentReadOnly = readOnly;
    const currentScope = draftScope ?? getDraftScope();

    const scopeChanged = trackedDraftScope !== '' && trackedDraftScope !== currentScope;
    if (trackedTaskId !== currentId || scopeChanged) {
      const prevId = untrack(() => trackedTaskId);
      const prevReadOnly = trackedReadOnly;
      const prevCanFlushTitle = trackedCanFlushTitle;
      const prevCanFlushNotes = trackedCanFlushNotes;
      const prevScope = trackedDraftScope || currentScope;
      if (prevId && !prevReadOnly && !scopeChanged) {
        const prevTitle = untrack(() => draftTitle);
        const prevNotes = untrack(() => draftNotes);
        const prevCommittedTitle = untrack(() => lastCommittedTitle);
        const prevCommittedNotes = untrack(() => lastCommittedNotes);
        const switchPatch: { title?: string; notes?: string } = {};
        const trimmedPrevTitle = prevTitle.trim();
        if (prevCanFlushTitle && trimmedPrevTitle && trimmedPrevTitle !== prevCommittedTitle) {
          switchPatch.title = trimmedPrevTitle;
        }
        if (prevCanFlushNotes && prevNotes !== prevCommittedNotes) {
          switchPatch.notes = prevNotes;
        }
        if (switchPatch.title !== undefined || switchPatch.notes !== undefined) {
          void commitExplicitPatch(
            prevId,
            switchPatch,
            prevCommittedTitle,
            prevCommittedNotes,
            titleDraftKey,
            titleDraftToken,
            notesDraftKey,
            notesDraftToken,
            prevScope,
          );
        }
      }

      emitEndEditing();
      trackedTaskId = currentId;
      trackedDraftScope = currentScope;
      trackedReadOnly = currentReadOnly;
      editAnywayOverride = false;
      localSessionExemption = false;
      clearNotesPreviewHandoff();
      hasLiveTitleEdit = false;
      hasLiveNotesEdit = false;
      checklistFocused = false;
      const incomingNotice = untrack(() => Boolean(editingNotice));
      hasOpenEditClaim = !currentReadOnly && !incomingNotice;
      hadOpenEditClaimBeforePageHide = false;
      syncFocusFromDom(currentReadOnly || incomingNotice);
      lastCommittedTitle = incomingTitle;
      lastCommittedNotes = incomingNotes;

      const recoveredTitle = currentReadOnly
        ? null
        : loadFieldDraftWithMeta(
            makeDraftKey('task', currentId, 'title', currentScope),
            incomingTitle,
          );
      const recoveredNotes = currentReadOnly
        ? null
        : loadFieldDraftWithMeta(
            makeDraftKey('task', currentId, 'notes', currentScope),
            incomingNotes,
          );

      draftTitle = recoveredTitle?.value ?? incomingTitle;
      draftNotes = recoveredNotes?.value ?? incomingNotes;
      titleDraftKey = recoveredTitle?.storageKey ?? null;
      titleDraftToken = recoveredTitle?.token ?? null;
      notesDraftKey = recoveredNotes?.storageKey ?? null;
      notesDraftToken = recoveredNotes?.token ?? null;
      if (hasOpenEditClaim) {
        emitBeginEditing(untrack(() => notesFocused) ? 'notes' : 'title');
      }
      return;
    }

    trackedReadOnly = currentReadOnly;
    if (currentReadOnly) {
      titleFocused = false;
      notesFocused = false;
      checklistFocused = false;
      hasOpenEditClaim = false;
      hadOpenEditClaimBeforePageHide = false;
      editAnywayOverride = false;
      localSessionExemption = false;
      clearNotesPreviewHandoff();
      hasLiveTitleEdit = false;
      hasLiveNotesEdit = false;
      emitEndEditing();
      draftTitle = incomingTitle;
      draftNotes = incomingNotes;
      lastCommittedTitle = incomingTitle;
      lastCommittedNotes = incomingNotes;
      titleDraftKey = null;
      titleDraftToken = null;
      notesDraftKey = null;
      notesDraftToken = null;
      return;
    }

    const isTitleFocused = untrack(() => titleFocused);
    const isNotesFocused = untrack(() => notesFocused);
    const curDraftTitle = untrack(() => draftTitle);
    const curDraftNotes = untrack(() => draftNotes);
    const curCommittedTitle = untrack(() => lastCommittedTitle);
    const curCommittedNotes = untrack(() => lastCommittedNotes);

    if (!isTitleFocused && curDraftTitle === curCommittedTitle && incomingTitle !== curCommittedTitle) {
      draftTitle = incomingTitle;
      lastCommittedTitle = incomingTitle;
    }
    if (!isNotesFocused && curDraftNotes === curCommittedNotes && incomingNotes !== curCommittedNotes) {
      draftNotes = incomingNotes;
      lastCommittedNotes = incomingNotes;
    }
  });

  $effect(() => {
    trackedCanFlushTitle = canFlushTaskField('title');
    trackedCanFlushNotes = canFlushTaskField('notes');
  });

  $effect(() => {
    if (!editingNotice && !hasAnyTextFocus) {
      editAnywayOverride = false;
      localSessionExemption = false;
    }
  });

  const presenceTrackKey = $derived(`${draftScope ?? getDraftScope()}:${task.id}`);

  $effect(() => {
    const trackKey = presenceTrackKey;
    const capturedId = untrack(() => task.id);
    void trackKey;
    return () => {
      if (capturedId && activePresenceEntityId === capturedId) {
        emitEndEditing();
      }
    };
  });

  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));
  const isCompleted = $derived(task.lifecycle.status === 'completed');
  const isCanceled = $derived(task.lifecycle.status === 'canceled');
  const startDate = $derived(getTaskScheduledDate(plan));
  const whenDisplay = $derived(formatWhenPillLabel(task, plan, todayIso));
  const deadlineBadge = $derived(computeDeadlineBadge(task.deadline, todayIso));
  const moveBreadcrumb = $derived(formatMoveBreadcrumb(task, projects, areas, headings));
  const effortLabel = $derived(
    task.effort_minutes !== null ? formatEffort(task.effort_minutes) : null,
  );
  const splitTags = $derived(splitDirectAndInheritedTags(task, allTags, projectById, areaById));
  const inheritedTagIds = $derived(splitTags.inherited.map((t) => t.id));
  const activeReminder = $derived(
    reminder && reminder.state !== 'dismissed' ? reminder : undefined,
  );
  const repeatConfig = $derived(parseRepeatConfig(repeatTemplate));
  const hasActiveRepeat = $derived(repeatConfig.cadence !== 'none' && !repeatConfig.stopped);

  function commitExplicitPatch(
    targetTaskId: string,
    patch: { title?: string; notes?: string },
    prevCommittedTitle: string,
    prevCommittedNotes: string,
    capturedTitleKey: string | null,
    capturedTitleToken: string | null,
    capturedNotesKey: string | null,
    capturedNotesToken: string | null,
    capturedScope: string,
  ): boolean | Promise<boolean> {
    const hasTitle = patch.title !== undefined;
    const hasNotes = patch.notes !== undefined;
    if (hasTitle) {
      adjustPendingFieldSave(capturedScope, targetTaskId, 'title', 1);
      if (capturedTitleToken) pendingTitleTokens[capturedTitleToken] = true;
    }
    if (hasNotes) {
      adjustPendingFieldSave(capturedScope, targetTaskId, 'notes', 1);
      if (capturedNotesToken) pendingNotesTokens[capturedNotesToken] = true;
    }

    const releasePending = (): void => {
      if (hasTitle) {
        adjustPendingFieldSave(capturedScope, targetTaskId, 'title', -1);
        if (capturedTitleToken) delete pendingTitleTokens[capturedTitleToken];
      }
      if (hasNotes) {
        adjustPendingFieldSave(capturedScope, targetTaskId, 'notes', -1);
        if (capturedNotesToken) delete pendingNotesTokens[capturedNotesToken];
      }
    };

    const onSuccess = (): boolean => {
      releasePending();
      if (hasTitle && capturedTitleKey && capturedTitleToken) {
        clearFieldDraftByKey(capturedTitleKey, capturedTitleToken);
        if (trackedTaskId === targetTaskId && titleDraftToken === capturedTitleToken) {
          titleDraftKey = null;
          titleDraftToken = null;
        }
      }
      if (
        hasTitle &&
        trackedTaskId === targetTaskId &&
        (draftTitle.trim() || lastCommittedTitle || task.title) === patch.title
      ) {
        hasLiveTitleEdit = false;
      }
      if (hasNotes && capturedNotesKey && capturedNotesToken) {
        clearFieldDraftByKey(capturedNotesKey, capturedNotesToken);
        if (trackedTaskId === targetTaskId && notesDraftToken === capturedNotesToken) {
          notesDraftKey = null;
          notesDraftToken = null;
        }
      }
      if (hasNotes && trackedTaskId === targetTaskId && draftNotes === patch.notes) {
        hasLiveNotesEdit = false;
      }
      return true;
    };

    const onError = (): boolean => {
      releasePending();
      if (trackedTaskId === targetTaskId) {
        if (hasTitle && lastCommittedTitle === patch.title) {
          lastCommittedTitle = prevCommittedTitle;
        }
        if (hasNotes && lastCommittedNotes === patch.notes) {
          lastCommittedNotes = prevCommittedNotes;
        }
      }
      return false;
    };

    try {
      const result =
        draftScope !== undefined
          ? onSaveContent(targetTaskId, patch, capturedScope)
          : onSaveContent(targetTaskId, patch);
      if (result && typeof (result as PromiseLike<boolean | void>).then === 'function') {
        const taskSaveKey = pendingTaskKey(capturedScope, targetTaskId);
        const prevForTask = pendingSavesByTask[taskSaveKey];
        const savePromise = Promise.resolve(result).then(
          (ok) => (ok === false ? onError() : onSuccess()),
          () => onError(),
        );
        const tracked = (
          prevForTask
            ? prevForTask.then(
                (prevOk) => savePromise.then((currOk) => prevOk && currOk),
                () => savePromise.then(() => false),
              )
            : savePromise
        ).finally(() => {
          if (pendingSavesByTask[taskSaveKey] === tracked) {
            delete pendingSavesByTask[taskSaveKey];
          }
        });
        pendingSavesByTask[taskSaveKey] = tracked;
        return tracked;
      }
      if (result === false) {
        return onError();
      }
      return onSuccess();
    } catch {
      return onError();
    }
  }

  function commitFields(
    fields: { title?: boolean; notes?: boolean },
    allowWhenAuthorized = false,
  ): boolean | Promise<boolean> {
    if (readOnly) return true;
    const targetTaskId = trackedTaskId || task.id;
    const capturedScope = trackedDraftScope || draftScope || getDraftScope();
    const capturedRawTitle = draftTitle;
    const capturedRawNotes = draftNotes;
    const prevTitle = lastCommittedTitle;
    const prevNotes = lastCommittedNotes;
    const capturedTitleKey = titleDraftKey;
    const capturedTitleToken = titleDraftToken;
    const capturedNotesKey = notesDraftKey;
    const capturedNotesToken = notesDraftToken;
    const patch: { title?: string; notes?: string } = {};

    if (fields.title && canFlushTaskField('title', allowWhenAuthorized)) {
      const nextTitle = capturedRawTitle.trim() || prevTitle || task.title;
      if (nextTitle !== prevTitle) {
        patch.title = nextTitle;
        lastCommittedTitle = nextTitle;
      } else {
        hasLiveTitleEdit = false;
      }
    }

    if (fields.notes && canFlushTaskField('notes', allowWhenAuthorized)) {
      if (capturedRawNotes !== prevNotes) {
        patch.notes = capturedRawNotes;
        lastCommittedNotes = capturedRawNotes;
      } else {
        hasLiveNotesEdit = false;
      }
    }

    if (patch.title === undefined && patch.notes === undefined) return true;
    return commitExplicitPatch(
      targetTaskId,
      patch,
      prevTitle,
      prevNotes,
      capturedTitleKey,
      capturedTitleToken,
      capturedNotesKey,
      capturedNotesToken,
      capturedScope,
    );
  }

  function hasDirtyContent(): boolean {
    const currentId = trackedTaskId || task.id;
    const currentScope = trackedDraftScope || draftScope || getDraftScope();
    if (pendingSavesByTask[pendingTaskKey(currentScope, currentId)] !== undefined) return true;
    if (readOnly) return false;
    const nextTitle = draftTitle.trim() || lastCommittedTitle || task.title;
    const titleDirty = canFlushTaskField('title') && nextTitle !== lastCommittedTitle;
    const notesDirty = canFlushTaskField('notes') && draftNotes !== lastCommittedNotes;
    return titleDirty || notesDirty;
  }

  function flushSave(allowWhenAuthorized = false): Promise<boolean> {
    const currentId = trackedTaskId || task.id;
    const currentScope = trackedDraftScope || draftScope || getDraftScope();
    const next = commitFields({ title: true, notes: true }, allowWhenAuthorized);
    if (next && typeof (next as PromiseLike<boolean>).then === 'function') {
      return Promise.resolve(next);
    }
    if (next === false) {
      return Promise.resolve(false);
    }
    const inFlightForTask = pendingSavesByTask[pendingTaskKey(currentScope, currentId)];
    if (inFlightForTask) return inFlightForTask;
    return Promise.resolve(true);
  }

  function handleTitleFocus(): void {
    if (effectiveTextReadOnly) return;
    localSessionExemption = false;
    hasOpenEditClaim = true;
    canceling = false;
    if (notesFocused) {
      notesFocused = false;
      void commitFields({ notes: true }, true);
    }
    titleFocused = true;
    emitBeginEditing('title');
  }

  async function handleTitleBlur(event?: FocusEvent): Promise<void> {
    const wasAllowedToEdit = !effectiveTextReadOnly;
    const movingToSiblingField =
      isTextFieldTarget(event?.relatedTarget) || pendingNotesPreviewHandoff;
    if (movingToSiblingField && editingNotice && !readOnly) {
      localSessionExemption = true;
    } else if (!notesFocused && !checklistFocused) {
      localSessionExemption = false;
    }
    titleFocused = false;
    if (!hasOpenEditClaim && !notesFocused && !checklistFocused && !movingToSiblingField) {
      emitEndEditing();
    }
    if (canceling || !wasAllowedToEdit) return;
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const activeTaskId = trackedTaskId || task.id;
    const trimmed = draftTitle.trim();
    if (!trimmed || trimmed === lastCommittedTitle) {
      if (hasPendingFieldSave(activeScope, activeTaskId, 'title')) return;
      hasLiveTitleEdit = false;
      draftTitle = task.title;
      lastCommittedTitle = task.title;
      if (titleDraftKey && titleDraftToken) {
        clearFieldDraftByKey(titleDraftKey, titleDraftToken);
      }
      titleDraftKey = null;
      titleDraftToken = null;
      return;
    }
    // Moving focus into Task Actions leaves the save to the selected action.
    if (!actionsSheetOpen) await commitFields({ title: true }, wasAllowedToEdit);
  }

  function handleNotesFocus(): void {
    if (effectiveTextReadOnly) return;
    clearNotesPreviewHandoff();
    localSessionExemption = false;
    hasOpenEditClaim = true;
    canceling = false;
    if (titleFocused) {
      titleFocused = false;
      void commitFields({ title: true }, true);
    }
    notesFocused = true;
    emitBeginEditing('notes');
  }

  function handleNotesFocusIn(event: FocusEvent): void {
    if (effectiveTextReadOnly || notesFocused) return;
    if (
      event.target instanceof HTMLTextAreaElement ||
      event.target instanceof HTMLInputElement
    ) {
      handleNotesFocus();
    }
  }

  async function handleNotesBlur(nextValue?: string, event?: FocusEvent): Promise<void> {
    const wasAllowedToEdit = !effectiveTextReadOnly;
    const movingToSiblingField = isTextFieldTarget(event?.relatedTarget);
    if (movingToSiblingField && editingNotice && !readOnly) {
      localSessionExemption = true;
    } else if (!titleFocused && !checklistFocused) {
      localSessionExemption = false;
    }
    notesFocused = false;
    if (!hasOpenEditClaim && !titleFocused && !checklistFocused && !movingToSiblingField) {
      emitEndEditing();
    }
    if (canceling || !wasAllowedToEdit) return;
    if (nextValue !== undefined && nextValue !== draftNotes) {
      handleNotesInput(nextValue);
    }
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const activeTaskId = trackedTaskId || task.id;
    if (draftNotes === lastCommittedNotes) {
      if (hasPendingFieldSave(activeScope, activeTaskId, 'notes')) return;
      hasLiveNotesEdit = false;
      draftNotes = task.notes;
      lastCommittedNotes = task.notes;
      if (notesDraftKey && notesDraftToken) {
        clearFieldDraftByKey(notesDraftKey, notesDraftToken);
      }
      notesDraftKey = null;
      notesDraftToken = null;
      return;
    }
    if (!actionsSheetOpen) await commitFields({ notes: true }, wasAllowedToEdit);
  }

  function handleChecklistFocus(): void {
    if (effectiveTextReadOnly) return;
    localSessionExemption = false;
    hasOpenEditClaim = true;
    checklistFocused = true;
    emitBeginEditing('checklist');
  }

  function handleChecklistBlur(event?: FocusEvent): void {
    const movingToSiblingField =
      isTextFieldTarget(event?.relatedTarget) || pendingNotesPreviewHandoff;
    if (movingToSiblingField && editingNotice && !readOnly) {
      localSessionExemption = true;
    } else if (!titleFocused && !notesFocused) {
      localSessionExemption = false;
    }
    checklistFocused = false;
    if (!hasOpenEditClaim && !titleFocused && !notesFocused && !movingToSiblingField) {
      emitEndEditing();
    }
  }

  function handleNotesInput(value: string): void {
    if (effectiveTextReadOnly) return;
    hasLiveNotesEdit = true;
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const activeTaskId = trackedTaskId || task.id;
    const notesPending = hasPendingFieldSave(activeScope, activeTaskId, 'notes');
    if (value === draftNotes && notesPending) return;
    draftNotes = value;
    const notesStorageKey = resolveFieldDraftKey(
      makeDraftKey('task', activeTaskId, 'notes', activeScope),
    );
    const notesBase = notesPending ? task.notes : lastCommittedNotes;
    notesDraftToken = saveFieldDraft(notesStorageKey, draftNotes, notesBase, notesDraftToken);
    notesDraftKey = notesDraftToken ? notesStorageKey : null;
  }

  async function handleDone(): Promise<void> {
    canceling = false;
    const currentId = trackedTaskId || task.id;
    const currentScope = trackedDraftScope || draftScope || getDraftScope();
    const flushTitleAllowed = canFlushTaskField('title', titleFocused);
    const flushNotesAllowed = canFlushTaskField('notes', notesFocused);
    clearNotesPreviewHandoff();
    titleFocused = false;
    notesFocused = false;
    checklistFocused = false;
    localSessionExemption = false;
    const existingInFlight = pendingSavesByTask[pendingTaskKey(currentScope, currentId)];
    if (existingInFlight && !(await existingInFlight)) return;
    if (flushTitleAllowed || flushNotesAllowed) {
      const ok = await Promise.resolve(
        commitFields({ title: flushTitleAllowed, notes: flushNotesAllowed }, true),
      );
      if (!ok) return;
      const inFlight = pendingSavesByTask[pendingTaskKey(currentScope, currentId)];
      if (inFlight && !(await inFlight)) return;
    }
    hasOpenEditClaim = false;
    hadOpenEditClaimBeforePageHide = false;
    emitEndEditing();
    onClose();
  }

  function handleCancel(): void {
    canceling = false;
    // Clear any newer uncommitted draft whose revision token is NOT currently in flight.
    if (titleDraftKey && titleDraftToken && !pendingTitleTokens[titleDraftToken]) {
      clearFieldDraftByKey(titleDraftKey, titleDraftToken);
    }
    if (notesDraftKey && notesDraftToken && !pendingNotesTokens[notesDraftToken]) {
      clearFieldDraftByKey(notesDraftKey, notesDraftToken);
    }
    titleDraftKey = null;
    titleDraftToken = null;
    notesDraftKey = null;
    notesDraftToken = null;
    titleFocused = false;
    notesFocused = false;
    checklistFocused = false;
    hasOpenEditClaim = false;
    hadOpenEditClaimBeforePageHide = false;
    localSessionExemption = false;
    hasLiveTitleEdit = false;
    hasLiveNotesEdit = false;
    emitEndEditing();
    draftTitle = task.title;
    draftNotes = task.notes;
    lastCommittedTitle = task.title;
    lastCommittedNotes = task.notes;
    onClose();
  }

  onMount(() => {
    if (!effectiveTextReadOnly) {
      titleInputEl?.focus();
    }

    const reacquirePresenceIfOpen = (): void => {
      if (readOnly || effectiveTextReadOnly || !hasOpenEditClaim) return;
      if (titleFocused) {
        emitBeginEditing('title', true);
      } else if (notesFocused) {
        emitBeginEditing('notes', true);
      } else if (checklistFocused) {
        emitBeginEditing('checklist', true);
      } else {
        emitBeginEditing(activePresenceField ?? 'title', true);
      }
    };

    const onVisibilityChange = (): void => {
      if (document.visibilityState === 'hidden') {
        void flushSave();
      } else if (document.visibilityState === 'visible') {
        reacquirePresenceIfOpen();
      }
    };

    const onPageHide = (): void => {
      void flushSave();
      hadOpenEditClaimBeforePageHide = hasOpenEditClaim;
      hasOpenEditClaim = false;
      titleFocused = false;
      notesFocused = false;
      checklistFocused = false;
      localSessionExemption = false;
      emitEndEditing();
    };

    const onPageShow = (event: PageTransitionEvent): void => {
      if (event.persisted && hadOpenEditClaimBeforePageHide && !readOnly && !editingNotice) {
        hasOpenEditClaim = true;
      }
      hadOpenEditClaimBeforePageHide = false;
      if (hasOpenEditClaim) {
        syncFocusFromDom(readOnly || effectiveTextReadOnly);
      }
      reacquirePresenceIfOpen();
    };

    document.addEventListener('visibilitychange', onVisibilityChange);
    window.addEventListener('pagehide', onPageHide);
    window.addEventListener('pageshow', onPageShow);
    return () => {
      clearNotesPreviewHandoff();
      document.removeEventListener('visibilitychange', onVisibilityChange);
      window.removeEventListener('pagehide', onPageHide);
      window.removeEventListener('pageshow', onPageShow);
    };
  });
</script>

<li
  class="mob-editor-item"
  data-testid="engine-task-row"
  data-task-id={task.id}
>
  <div class="mob-editor-card" data-testid="inline-task-editor">
    <div class="mob-ed-top">
      <div class="task-title-check">
        <button
          type="button"
          class="chk mob-ed-chk"
          class:checked={isCompleted}
          class:canceled={isCanceled}
          disabled={readOnly}
          aria-pressed={isCompleted}
          aria-label={`Toggle "${task.title}"`}
          onclick={() => {
            if (readOnly) return;
            const capturedId = task.id;
            void flushSave().then((ok) => {
              if (ok) return onToggleComplete(capturedId);
            });
          }}
        ></button>
      </div>

      <div class="task-title-field mob-ed-title">
        <textarea
          bind:this={titleInputEl}
          rows="1"
          enterkeyhint="done"
          data-testid="inline-task-editor-input"
          aria-label="Edit task title"
          value={draftTitle}
          readonly={effectiveTextReadOnly}
          disabled={effectiveTextReadOnly}
          onfocus={handleTitleFocus}
          oninput={(event) => {
            if (effectiveTextReadOnly) return;
            hasLiveTitleEdit = true;
            const nextTitle = readTitleField(event.currentTarget);
            const activeScope = trackedDraftScope || draftScope || getDraftScope();
            const activeTaskId = trackedTaskId || task.id;
            const titlePending = hasPendingFieldSave(activeScope, activeTaskId, 'title');
            if (nextTitle === draftTitle && titlePending) return;
            draftTitle = nextTitle;
            const titleStorageKey = resolveFieldDraftKey(
              makeDraftKey('task', activeTaskId, 'title', activeScope),
            );
            const titleBase = titlePending ? task.title : lastCommittedTitle;
            titleDraftToken = saveFieldDraft(
              titleStorageKey,
              draftTitle,
              titleBase,
              titleDraftToken,
            );
            titleDraftKey = titleDraftToken ? titleStorageKey : null;
          }}
          onblur={(e) => void handleTitleBlur(e)}
          onkeydown={(event) => {
            if (event.isComposing) return;
            if (event.key === 'Enter' || event.key === 'Escape') {
              event.preventDefault();
              void handleDone();
            } else {
              handleTitleArrowDown(event, titleMirrorEl, notesWrapEl);
            }
          }}
        ></textarea>
        <span class="task-title-mirror" aria-hidden="true" bind:this={titleMirrorEl}>
          {titleMirrorText(draftTitle)}
        </span>
      </div>
    </div>

    {#if editingNotice}
      <div class="mob-ed-presence-wrap">
        <EditingPresenceBanner
          notice={editingNotice}
          softReadOnly={isSoftReadOnly}
          overrideActive={isOverrideActive}
          onEditAnyway={readOnly
            ? undefined
            : () => {
                editAnywayOverride = true;
              }}
          testId="mobile-task-editor-presence-banner"
        />
      </div>
    {/if}

    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="mob-ed-notes"
      bind:this={notesWrapEl}
      onpointerdown={handleNotesWrapPointerDown}
      onfocusin={handleNotesFocusIn}
    >
      {#if notesSlot}
        {#key `${draftScope ?? ''}:${task.id}`}
          {@render notesSlot({
            task,
            notes: draftNotes,
            readOnly: effectiveTextReadOnly,
            onFocusNotes: handleNotesFocus,
            onChangeNotes: handleNotesInput,
            onBlurNotes: (nextValue, event) => void handleNotesBlur(nextValue, event),
          })}
        {/key}
      {:else}
        <textarea
          class="mob-ed-notes-area"
          rows="2"
          placeholder="Notes"
          aria-label="Task notes"
          value={draftNotes}
          readonly={effectiveTextReadOnly}
          disabled={effectiveTextReadOnly}
          onfocus={handleNotesFocus}
          oninput={(event) => handleNotesInput((event.currentTarget as HTMLTextAreaElement).value)}
          onblur={(e) => void handleNotesBlur(undefined, e)}
        ></textarea>
      {/if}
    </div>

    {#if checklistSlot}
      <div class="mob-ed-checklist" bind:this={checklistSlotEl}>
        {@render checklistSlot({
          task,
          items: checklistItems,
          readOnly: effectiveTextReadOnly,
          onFocusStep: handleChecklistFocus,
          onBlurStep: handleChecklistBlur,
        })}
      </div>
    {/if}

    <div class="mob-ed-pills" data-testid="mob-editor-pills">
      <button
        type="button"
        class="mob-ed-pill"
        class:is-set={Boolean(startDate) || plan?.planning === 'someday'}
        data-testid="mob-pill-when"
        onclick={() => (activePicker = activePicker === 'when' ? null : 'when')}
      >
        <Icon name={plan?.evening_intent ? 'moon' : 'calendar'} size={14} />
        <span>{whenDisplay.label || 'When'}</span>
      </button>

      <button
        type="button"
        class="mob-ed-pill"
        class:is-set={Boolean(deadlineBadge)}
        class:is-urgent={deadlineBadge?.tone === 'overdue' || deadlineBadge?.tone === 'today'}
        data-testid="mob-pill-deadline"
        onclick={() => (activePicker = activePicker === 'deadline' ? null : 'deadline')}
      >
        <Icon name="flag" size={14} />
        <span>{deadlineBadge ? deadlineBadge.label : 'Deadline'}</span>
      </button>

      <button
        type="button"
        class="mob-ed-pill"
        class:is-set={Boolean(moveBreadcrumb)}
        data-testid="mob-pill-move"
        onclick={() => (activePicker = activePicker === 'move' ? null : 'move')}
      >
        <Icon name="folder" size={14} />
        <span class="mob-ed-pill-cap">{moveBreadcrumb ?? 'Move'}</span>
      </button>

      <button
        type="button"
        class="mob-ed-pill"
        class:is-set={splitTags.direct.length > 0}
        data-testid="mob-pill-tags"
        onclick={() => (activePicker = activePicker === 'tags' ? null : 'tags')}
      >
        <Icon name="tag" size={14} />
        <span>
          {splitTags.direct.length > 0 ? `#${splitTags.direct.length}` : 'Tags'}
        </span>
      </button>

      <button
        type="button"
        class="mob-ed-pill"
        class:is-set={Boolean(effortLabel)}
        data-testid="mob-pill-effort"
        onclick={() => (activePicker = activePicker === 'effort' ? null : 'effort')}
      >
        <Icon name="clock" size={14} />
        <span>{effortLabel ?? 'Effort'}</span>
      </button>

      <button
        type="button"
        class="mob-ed-pill"
        class:is-set={Boolean(activeReminder) || hasActiveRepeat}
        data-testid="mob-pill-repeat"
        onclick={() => (activePicker = activePicker === 'repeat' ? null : 'repeat')}
      >
        <Icon name="repeat" size={14} />
        <span>{activeReminder ? activeReminder.time : hasActiveRepeat ? repeatConfig.cadence : 'Repeat'}</span>
      </button>

      <!-- Keep pointer activation from blurring the editor before the sheet owns focus. -->
      <button
        bind:this={actionsTriggerEl}
        type="button"
        class="mob-ed-pill mob-ed-more"
        data-testid="mob-task-actions-trigger"
        aria-label="Task actions"
        onpointerdown={(event) => event.preventDefault()}
        onmousedown={(event) => event.preventDefault()}
        onclick={() => (actionsSheetOpen = true)}
      >
        <Icon name="more-dots" size={15} />
      </button>
    </div>

    <div class="mob-ed-foot">
      <button
        type="button"
        class="mob-ed-cancel"
        data-testid="inline-task-editor-cancel"
        onpointerdown={(event) => {
          event.preventDefault();
          canceling = true;
        }}
        onmousedown={(event) => {
          event.preventDefault();
          canceling = true;
        }}
        onpointercancel={() => {
          canceling = false;
        }}
        onpointerleave={() => {
          canceling = false;
        }}
        onclick={handleCancel}
      >
        Cancel
      </button>
      <button
        type="button"
        class="mob-ed-done"
        data-testid="inline-task-editor-done"
        onclick={() => void handleDone()}
      >
        Done
      </button>
    </div>
  </div>

  <!-- Bottom-sheet pickers (rendered via FloatingSurface sheet mode on mobile) -->
  <WhenPicker
    open={activePicker === 'when'}
    {todayIso}
    currentStartDate={startDate}
    currentPlanning={plan?.planning}
    currentEvening={Boolean(plan?.evening_intent)}
    onSelectWhen={(planning, evening) => onSelectWhen(task.id, planning, evening)}
    onClearWhen={() => onClearWhen(task.id)}
    onClose={() => (activePicker = null)}
  />

  <DeadlinePicker
    open={activePicker === 'deadline'}
    {todayIso}
    currentDeadline={task.deadline}
    onSelectDeadline={(iso) => onSelectDeadline(task.id, iso)}
    onClose={() => (activePicker = null)}
  />

  <MovePicker
    open={activePicker === 'move'}
    {areas}
    {projects}
    {headings}
    currentParent={task.parent}
    onMove={(parent, processing) => {
      const capturedId = task.id;
      if (!hasDirtyContent()) return onMoveTask(capturedId, parent, processing);
      return flushSave().then((ok) => {
        if (ok) return onMoveTask(capturedId, parent, processing);
      });
    }}
    onCreateProjectAndMove={(title) => {
      const capturedId = task.id;
      if (!hasDirtyContent()) return onCreateProjectAndMove(capturedId, title);
      return flushSave().then((ok) => {
        if (ok) return onCreateProjectAndMove(capturedId, title);
      });
    }}
    onClose={() => (activePicker = null)}
  />

  <TagPicker
    open={activePicker === 'tags'}
    {allTags}
    directTagIds={task.tag_ids}
    {inheritedTagIds}
    onToggleTag={(tagId) => onToggleTag(task.id, tagId)}
    onCreateTag={(name) => onCreateAndAttachTag(task.id, name)}
    onClose={() => (activePicker = null)}
  />

  <EffortPicker
    open={activePicker === 'effort'}
    currentMinutes={task.effort_minutes}
    onSelectEffort={(minutes) => onSetEffort(task.id, minutes)}
    onClose={() => (activePicker = null)}
  />

  <RepeatReminderPicker
    open={activePicker === 'repeat'}
    reminder={activeReminder}
    {repeatConfig}
    onSetReminder={(time) => onSetReminder(task.id, time)}
    onSaveRepeat={(config) => onSaveRepeat(task.id, config)}
    onPauseRepeat={(paused) => onPauseRepeat?.(task.id, paused)}
    onStopRepeat={() => onStopRepeat?.(task.id)}
    onClose={() => (activePicker = null)}
  />

  <!-- ••• Task Actions Bottom Sheet -->
  <FloatingSurface
    bind:open={actionsSheetOpen}
    anchor={actionsTriggerEl}
    forceMode="sheet"
    label="Task actions"
    mobileTitle="Task Actions"
    testId="mob-task-actions-sheet"
  >
    <div class="mob-actions-list">
      <button
        type="button"
        class="surface-action-row"
        data-testid="mob-act-evening"
        onclick={async () => {
          const capturedId = task.id;
          actionsSheetOpen = false;
          if (!(await flushSave())) return;
          await onSelectWhen(capturedId, { scheduled: todayIso }, !plan?.evening_intent);
        }}
      >
        <span class="surface-action-lead">
          <Icon name={plan?.evening_intent ? 'sun' : 'moon'} size={16} />
          <span>{plan?.evening_intent ? 'Move to Daytime' : 'Move to This Evening'}</span>
        </span>
      </button>

      <button
        type="button"
        class="surface-action-row"
        data-testid="mob-act-duplicate"
        onclick={async () => {
          const capturedId = task.id;
          actionsSheetOpen = false;
          if (!(await flushSave())) return;
          await onDuplicate(capturedId);
        }}
      >
        <span class="surface-action-lead">
          <Icon name="layers" size={16} />
          <span>Duplicate To-Do</span>
        </span>
      </button>

      <button
        type="button"
        class="surface-action-row"
        data-testid="mob-act-convert"
        onclick={async () => {
          const capturedId = task.id;
          actionsSheetOpen = false;
          if (!(await flushSave())) return;
          onClose();
          await onConvertToProject(capturedId);
        }}
      >
        <span class="surface-action-lead">
          <Icon name="folder" size={16} />
          <span>Convert to Project</span>
        </span>
      </button>

      <button
        type="button"
        class="surface-action-row"
        data-testid="mob-act-cancel"
        onclick={async () => {
          const capturedId = task.id;
          actionsSheetOpen = false;
          if (!(await flushSave())) return;
          await onToggleCancel(capturedId);
        }}
      >
        <span class="surface-action-lead">
          <Icon name="check-circle" size={16} />
          <span>{isCanceled ? 'Reopen To-Do' : 'Cancel To-Do'}</span>
        </span>
      </button>

      <button
        type="button"
        class="surface-action-row danger"
        data-testid="mob-act-trash"
        onclick={async () => {
          const capturedId = task.id;
          actionsSheetOpen = false;
          if (!(await flushSave())) return;
          onClose();
          await onTrash(capturedId);
        }}
      >
        <span class="surface-action-lead">
          <Icon name="trash" size={16} />
          <span>Move to Trash</span>
        </span>
      </button>
    </div>
  </FloatingSurface>
</li>

<style>
  .mob-editor-item {
    list-style: none;
    margin: 6px 0 10px;
    padding: 0;
  }

  .mob-editor-card {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px 12px 12px;
    border-radius: 14px;
    background: var(--card);
    border: 1px solid var(--select-border);
    box-shadow: var(--card-shadow);
    width: 100%;
    max-width: 100%;
  }

  .mob-ed-top {
    --task-title-line-height: 22px;
    --task-title-padding: 4px;
    display: flex;
    align-items: flex-start;
    gap: 10px;
  }

  .mob-ed-chk {
    position: relative;
    width: 21px;
    height: 21px;
    min-width: 21px;
    min-height: 21px;
    border-radius: 6px;
    border: 1.75px solid var(--check);
    padding: 0;
    background: transparent;
    display: inline-grid;
    place-items: center;
    flex: none;
  }

  .mob-ed-chk::after {
    content: '';
    position: absolute;
    inset: -10px;
  }

  .mob-ed-chk.checked {
    background: var(--accent);
    border-color: var(--accent);
  }

  .mob-ed-chk.checked::before {
    content: '';
    width: 6px;
    height: 10px;
    border: solid var(--accent-ink);
    border-width: 0 2px 2px 0;
    transform: rotate(42deg) translate(-0.5px, -1px);
  }

  .mob-ed-title {
    font-size: 16px;
    font-weight: 600;
    color: var(--ink);
  }

  .mob-ed-notes {
    padding-left: 31px;
  }

  .mob-ed-notes-area {
    width: 100%;
    min-height: 44px;
    border: 0;
    background: transparent;
    padding: 2px 0;
    font-size: 14.5px;
    color: var(--ink-soft);
    outline: none;
  }

  .mob-ed-checklist {
    padding-left: 31px;
  }

  .mob-ed-presence-wrap {
    padding-left: 31px;
  }

  .mob-ed-pills {
    display: flex;
    align-items: center;
    gap: 7px;
    overflow-x: auto;
    flex-wrap: nowrap;
    -webkit-overflow-scrolling: touch;
    scrollbar-width: none;
    padding: 2px 0;
  }

  .mob-ed-pills::-webkit-scrollbar {
    display: none;
  }

  .mob-ed-pill {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    min-height: 34px;
    padding: 5px 11px;
    border-radius: 999px;
    background: var(--line-soft);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    font-size: 13px;
    font-weight: 560;
    white-space: nowrap;
    flex: none;
  }

  .mob-ed-pill.is-set {
    background: var(--accent-soft);
    border-color: var(--select-border);
    color: var(--accent);
  }

  .mob-ed-pill.is-urgent {
    background: var(--danger-soft);
    border-color: color-mix(in srgb, var(--danger) 30%, transparent);
    color: var(--danger);
  }

  .mob-ed-pill-cap {
    max-width: 140px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .mob-ed-more {
    min-width: 38px;
    justify-content: center;
    padding: 5px 9px;
  }

  .mob-ed-foot {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    padding-top: 6px;
    border-top: 1px solid var(--line-soft);
  }

  .mob-ed-cancel {
    min-height: 36px;
    padding: 6px 14px;
    border-radius: 9px;
    color: var(--muted);
    font-size: 13.5px;
    font-weight: 560;
  }

  .mob-ed-done {
    min-height: 36px;
    padding: 6px 16px;
    border-radius: 9px;
    background: var(--accent);
    color: var(--accent-ink);
    font-size: 13.5px;
    font-weight: 650;
  }

  .mob-ed-done:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 88%, #000000);
  }

  .mob-actions-list {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .surface-action-row.danger {
    color: var(--danger);
  }
</style>
