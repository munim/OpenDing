<script lang="ts">
  import { onDestroy, onMount, untrack, type Snippet } from 'svelte';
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
  import {
    formatEffort,
    getTaskScheduledDate,
    type HeadingEntity,
    type RepeatTemplateEntity,
    type TagEntity,
  } from '../views/model';
  import {
    absorbLiveTitleTokens,
    cleanTagName,
    computeDeadlineBadge,
    formatMoveBreadcrumb,
    formatWhenPillLabel,
    handleTitleArrowDown,
    parseRepeatConfig,
    readTitleField,
    splitDirectAndInheritedTags,
    titleMirrorText,
    type ChecklistItemEntity,
    type ReminderEntity,
    type RepeatCadencePreset,
    type RepeatModeOption,
  } from './model';
  import DeadlinePicker from './pickers/DeadlinePicker.svelte';
  import EffortPicker from './pickers/EffortPicker.svelte';
  import MovePicker from './pickers/MovePicker.svelte';
  import RepeatReminderPicker from './pickers/RepeatReminderPicker.svelte';
  import TagPicker from './pickers/TagPicker.svelte';
  import AssigneePicker from '../sharing/AssigneePicker.svelte';
  import type { MemberInfo } from '../sharing/types';
  import { EditingPresenceBanner } from '../presence';
  import WhenPicker from './pickers/WhenPicker.svelte';

  export interface NotesSlotProps {
    task: Task;
    notes: string;
    readOnly?: boolean;
    onFocusNotes?: () => void;
    onChangeNotes: (value: string) => void;
    onBlurNotes: (nextValue?: string, event?: FocusEvent) => void;
  }

  export interface ChecklistSlotProps {
    task: Task;
    items: readonly ChecklistItemEntity[];
    readOnly?: boolean;
    onFocusStep?: () => void;
    onBlurStep?: (event?: FocusEvent) => void;
  }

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
    onMoveTask: (taskId: string, parent: TaskParent | null, processing: ProcessingState) => void | Promise<void>;
    onCreateProjectAndMove: (taskId: string, projectTitle: string) => void | Promise<void>;
    onToggleTag: (taskId: string, tagId: string) => void | Promise<void>;
    onCreateAndAttachTag: (taskId: string, tagName: string) => void | Promise<void>;
    onCreateAndAttachTags?: (taskId: string, tagNames: readonly string[]) => void | Promise<void>;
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
    onUndo?: () => void | Promise<void>;
    onClose: () => void;
    /** Optional sharing state: AssigneePicker shown ONLY when isShared is true */
    isShared?: boolean;
    readOnly?: boolean;
    shareMembers?: readonly MemberInfo[];
    onSelectAssignee?: (taskId: string, assigneeId: string | null) => void | Promise<void>;
    editingNotice?: string | null;
    onBeginEditing?: (taskId: string, field?: string) => void;
    onEndEditing?: (taskId: string) => void;
    /** Optional M1-7 extension slot for MarkdownNotes */
    notesSlot?: Snippet<[NotesSlotProps]>;
    /** Optional M1-7 extension slot for ChecklistEditor */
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
    onCreateAndAttachTags,
    onSetEffort,
    onSetReminder,
    onSaveRepeat,
    onPauseRepeat,
    onStopRepeat,
    onDuplicate,
    onConvertToProject,
    onToggleCancel,
    onTrash,
    onUndo,
    onClose,
    isShared = false,
    readOnly = false,
    shareMembers = [],
    onSelectAssignee,
    editingNotice = null,
    onBeginEditing,
    onEndEditing,
    notesSlot,
    checklistSlot,
  }: Props = $props();

  let cardEl = $state<HTMLDivElement | null>(null);
  let titleInputEl = $state<HTMLTextAreaElement | null>(null);
  let titleMirrorEl = $state<HTMLSpanElement | null>(null);
  let notesWrapEl = $state<HTMLDivElement | null>(null);
  let notesAreaEl = $state<HTMLTextAreaElement | null>(null);
  let checklistSlotEl = $state<HTMLDivElement | null>(null);

  let whenBtnEl = $state<HTMLButtonElement | null>(null);
  let deadlineBtnEl = $state<HTMLButtonElement | null>(null);
  let moveBtnEl = $state<HTMLButtonElement | null>(null);
  let tagsBtnEl = $state<HTMLButtonElement | null>(null);
  let effortBtnEl = $state<HTMLButtonElement | null>(null);
  let repeatBtnEl = $state<HTMLButtonElement | null>(null);
  let overflowBtnEl = $state<HTMLButtonElement | null>(null);

  let activePicker = $state<PickerKind>(null);
  let overflowOpen = $state(false);

  let trackedTaskId = $state('');
  let trackedDraftScope = '';
  let trackedReadOnly = false;
  let trackedCanFlushTitle = false;
  let trackedCanFlushNotes = false;
  let draftTitle = $state('');
  let draftNotes = $state('');
  let lastCommittedTitle = $state('');
  let lastCommittedNotes = $state('');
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
  let poppedTagNames = $state<string[]>([]);
  let effortPopped = $state(false);

  let suppressTimer: ReturnType<typeof setTimeout> | null = null;
  let closed = false;
  let suppressOutsideClose = false;

  function clearSuppressTimer(): void {
    if (suppressTimer !== null) {
      clearTimeout(suppressTimer);
      suppressTimer = null;
    }
  }

  function markSurfaceClosed(): void {
    suppressOutsideClose = true;
    clearSuppressTimer();
    suppressTimer = setTimeout(() => {
      suppressTimer = null;
      suppressOutsideClose = false;
    }, 0);
  }

  function closePicker(kind: Exclude<PickerKind, null>): void {
    if (activePicker === kind) {
      activePicker = null;
      markSurfaceClosed();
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
      // Never flush the outgoing account's draft across an account/scope switch or while soft-locked.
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

    // Protect focused or dirty fields from remote sync overwrites.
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

  const splitTags = $derived(splitDirectAndInheritedTags(task, allTags, projectById, areaById));
  const inheritedTagIds = $derived(splitTags.inherited.map((t) => t.id));

  const activeReminder = $derived(
    reminder && reminder.state !== 'dismissed' ? reminder : undefined,
  );
  const repeatConfig = $derived(parseRepeatConfig(repeatTemplate));
  const hasActiveRepeat = $derived(repeatConfig.cadence !== 'none' && !repeatConfig.stopped);
  const repeatReminderLabel = $derived.by(() => {
    const parts: string[] = [];
    if (activeReminder) parts.push(activeReminder.time);
    if (hasActiveRepeat) {
      parts.push(
        repeatConfig.paused ? `${repeatConfig.cadence} (paused)` : repeatConfig.cadence,
      );
    }
    return parts.join(' · ');
  });

  function resizeNotes(): void {
    if (!notesAreaEl) return;
    notesAreaEl.style.height = 'auto';
    notesAreaEl.style.height = `${Math.max(44, notesAreaEl.scrollHeight)}px`;
  }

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
    if (hasTitle) adjustPendingFieldSave(capturedScope, targetTaskId, 'title', 1);
    if (hasNotes) adjustPendingFieldSave(capturedScope, targetTaskId, 'notes', 1);

    const releasePending = (): void => {
      if (hasTitle) adjustPendingFieldSave(capturedScope, targetTaskId, 'title', -1);
      if (hasNotes) adjustPendingFieldSave(capturedScope, targetTaskId, 'notes', -1);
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
      // Keep local crash-recovery drafts intact and restore baselines for retry.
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

    if (patch.title === undefined && patch.notes === undefined) {
      return true;
    }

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

  function flushContentNow(allowWhenAuthorized = false): Promise<boolean> {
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
    if (!wasAllowedToEdit) return;
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const activeTaskId = trackedTaskId || task.id;
    const trimmed = draftTitle.trim();
    if (!trimmed || trimmed === lastCommittedTitle) {
      // Never clear recovery draft or overwrite local text while a title save is still pending.
      if (hasPendingFieldSave(activeScope, activeTaskId, 'title')) return;
      // Clean blur (or cleared to empty): adopt latest remote task.title.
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
    await commitFields({ title: true }, wasAllowedToEdit);
  }

  function handleNotesFocus(): void {
    if (effectiveTextReadOnly) return;
    clearNotesPreviewHandoff();
    localSessionExemption = false;
    hasOpenEditClaim = true;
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
    if (!wasAllowedToEdit) return;
    if (nextValue !== undefined && nextValue !== draftNotes) {
      handleNotesInput(nextValue);
    }
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const activeTaskId = trackedTaskId || task.id;
    if (draftNotes === lastCommittedNotes) {
      // Never clear recovery draft or overwrite local text while a notes save is still pending.
      if (hasPendingFieldSave(activeScope, activeTaskId, 'notes')) return;
      // Clean blur: adopt latest remote task.notes.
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
    await commitFields({ notes: true }, wasAllowedToEdit);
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

  async function flushAndClose(): Promise<void> {
    if (closed) return;
    closed = true;
    const currentId = trackedTaskId || task.id;
    const currentScope = trackedDraftScope || draftScope || getDraftScope();
    const flushTitleAllowed = canFlushTaskField('title', titleFocused);
    const flushNotesAllowed = canFlushTaskField('notes', notesFocused);
    clearNotesPreviewHandoff();
    activePicker = null;
    overflowOpen = false;
    titleFocused = false;
    notesFocused = false;
    checklistFocused = false;
    hasOpenEditClaim = false;
    hadOpenEditClaimBeforePageHide = false;
    localSessionExemption = false;
    emitEndEditing();
    const existingInFlight = pendingSavesByTask[pendingTaskKey(currentScope, currentId)];
    if (existingInFlight) {
      await existingInFlight;
    }
    if (flushTitleAllowed || flushNotesAllowed) {
      await commitFields(
        { title: flushTitleAllowed, notes: flushNotesAllowed },
        true,
      );
      const inFlight = pendingSavesByTask[pendingTaskKey(currentScope, currentId)];
      if (inFlight) await inFlight;
    }
    onClose();
  }

  function togglePicker(kind: Exclude<PickerKind, null>): void {
    // Viewers may still open the personal 'when' planner, while shared-field pickers stay locked.
    if (readOnly && kind !== 'when') return;
    overflowOpen = false;
    activePicker = activePicker === kind ? null : kind;
  }

  function toggleOverflow(): void {
    if (readOnly) return;
    activePicker = null;
    overflowOpen = !overflowOpen;
  }

  async function attachAbsorbedTags(tagNames: readonly string[]): Promise<void> {
    if (readOnly || tagNames.length === 0) return;
    if (onCreateAndAttachTags) {
      await onCreateAndAttachTags(task.id, tagNames);
      return;
    }
    for (const tagName of tagNames) {
      await onCreateAndAttachTag(task.id, tagName);
    }
  }

  function handleTitleInput(event: Event): void {
    if (effectiveTextReadOnly) return;
    hasLiveTitleEdit = true;
    const title = event.currentTarget as HTMLTextAreaElement;
    const absorbed = absorbLiveTitleTokens(readTitleField(title));
    draftTitle = absorbed.title;
    if (title.value !== draftTitle) title.value = draftTitle;

    if (absorbed.absorbedTags.length > 0) {
      for (const tagName of absorbed.absorbedTags) {
        if (!poppedTagNames.includes(tagName.toLowerCase())) {
          poppedTagNames = [...poppedTagNames, tagName.toLowerCase()];
        }
      }
      void attachAbsorbedTags(absorbed.absorbedTags);
    }

    if (absorbed.absorbedEffortMinutes !== null) {
      effortPopped = true;
      void onSetEffort(task.id, absorbed.absorbedEffortMinutes);
    }

    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const activeTaskId = trackedTaskId || task.id;
    const titleStorageKey = resolveFieldDraftKey(
      makeDraftKey('task', activeTaskId, 'title', activeScope),
    );
    const titlePending = hasPendingFieldSave(activeScope, activeTaskId, 'title');
    const titleBase = titlePending ? task.title : lastCommittedTitle;
    titleDraftToken = saveFieldDraft(titleStorageKey, draftTitle, titleBase, titleDraftToken);
    titleDraftKey = titleDraftToken ? titleStorageKey : null;
  }

  function handleNotesInput(value: string): void {
    if (effectiveTextReadOnly) return;
    hasLiveNotesEdit = true;
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const activeTaskId = trackedTaskId || task.id;
    const notesPending = hasPendingFieldSave(activeScope, activeTaskId, 'notes');
    if (value === draftNotes && notesPending) return;
    draftNotes = value;
    resizeNotes();
    const notesStorageKey = resolveFieldDraftKey(
      makeDraftKey('task', activeTaskId, 'notes', activeScope),
    );
    const notesBase = notesPending ? task.notes : lastCommittedNotes;
    notesDraftToken = saveFieldDraft(notesStorageKey, draftNotes, notesBase, notesDraftToken);
    notesDraftKey = notesDraftToken ? notesStorageKey : null;
  }

  function focusChecklistAdd(): void {
    const input = cardEl?.querySelector<HTMLInputElement>(
      '.te-card-checklist-slot input[type="text"], [data-testid="checklist-add-input"]',
    );
    if (input) {
      input.focus();
      return;
    }
    const addBtn = cardEl?.querySelector<HTMLButtonElement>(
      '[data-testid="checklist-add-btn"], .te-card-checklist-slot button',
    );
    addBtn?.click();
  }

  function handleTitleKeydown(event: KeyboardEvent & { currentTarget: HTMLTextAreaElement }): void {
    if (event.key === 'Enter' && !event.isComposing) {
      event.preventDefault();
    }
    handleTitleArrowDown(event, titleMirrorEl, notesWrapEl);
  }

  function handleNotesKeydown(event: KeyboardEvent): void {
    if (
      event.key === 'ArrowUp' &&
      !event.shiftKey &&
      !event.metaKey &&
      !event.ctrlKey &&
      !event.altKey
    ) {
      const textarea = event.currentTarget as HTMLTextAreaElement;
      if (textarea.selectionStart === 0 && textarea.selectionEnd === 0) {
        event.preventDefault();
        titleInputEl?.focus();
      }
    }
  }

  function handleCardKeydown(event: KeyboardEvent): void {
    const mod = event.metaKey || event.ctrlKey;
    const key = event.key.toLowerCase();

    if (mod && event.key === 'Enter') {
      event.preventDefault();
      event.stopPropagation();
      void flushAndClose();
      return;
    }

    if (mod && !event.shiftKey && !event.altKey && key === 'z') {
      if (onUndo) {
        const target = event.target as HTMLElement | null;
        const inText = target?.tagName === 'INPUT' || target?.tagName === 'TEXTAREA';
        if (!inText || (draftTitle === lastCommittedTitle && draftNotes === lastCommittedNotes)) {
          event.preventDefault();
          void onUndo();
        }
      }
      return;
    }

    // Mouse-free scheduling & metadata shortcuts inside TaskEditorCard
    if (mod && !event.shiftKey && !event.altKey) {
      if (key === 's') {
        event.preventDefault();
        event.stopPropagation();
        togglePicker('when');
        return;
      }
      if (key === 't') {
        event.preventDefault();
        event.stopPropagation();
        void onSelectWhen(task.id, { scheduled: todayIso }, false);
        return;
      }
      if (key === 'e') {
        event.preventDefault();
        event.stopPropagation();
        void onSelectWhen(task.id, { scheduled: todayIso }, true);
        return;
      }
      if (key === 'k' && !readOnly) {
        event.preventDefault();
        event.stopPropagation();
        const capturedId = task.id;
        void flushContentNow().then((ok) => {
          if (ok) return onToggleComplete(capturedId);
        });
        return;
      }
      if (key === 'd' && !readOnly) {
        event.preventDefault();
        event.stopPropagation();
        const capturedId = task.id;
        void flushContentNow().then((ok) => {
          if (ok) return onDuplicate(capturedId);
        });
        return;
      }
    }

    if (mod && event.altKey && !event.shiftKey && key === 'k' && !readOnly) {
      event.preventDefault();
      event.stopPropagation();
      const capturedId = task.id;
      void flushContentNow().then((ok) => {
        if (ok) return onToggleCancel(capturedId);
      });
      return;
    }

    if (mod && event.shiftKey && !event.altKey && !readOnly) {
      if (key === 'd') {
        event.preventDefault();
        event.stopPropagation();
        togglePicker('deadline');
        return;
      }
      if (key === 'm') {
        event.preventDefault();
        event.stopPropagation();
        togglePicker('move');
        return;
      }
      if (key === 't') {
        event.preventDefault();
        event.stopPropagation();
        togglePicker('tags');
        return;
      }
      if (key === 'e') {
        event.preventDefault();
        event.stopPropagation();
        togglePicker('effort');
        return;
      }
      if (key === 'r') {
        event.preventDefault();
        event.stopPropagation();
        togglePicker('repeat');
        return;
      }
      if (key === 'c') {
        event.preventDefault();
        event.stopPropagation();
        focusChecklistAdd();
        return;
      }
      if (event.key === 'Backspace') {
        event.preventDefault();
        event.stopPropagation();
        const capturedId = task.id;
        void flushContentNow().then((ok) => {
          if (!ok) return;
          void onTrash(capturedId);
          onClose();
        });
        return;
      }
    }

    if (event.key === 'Escape') {
      if (activePicker !== null || overflowOpen) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      void flushAndClose();
    }
  }

  function isTargetInsideFloatingSurface(target: EventTarget | null): boolean {
    if (!(target instanceof Element)) return false;
    return Boolean(
      target.closest(
        '.float-popover, .float-sheet, .surface-scrim, [data-testid="sync-status-pill"], [data-testid="sidebar-account-trigger"]',
      ),
    );
  }

  onMount(() => {
    if (!effectiveTextReadOnly) {
      titleInputEl?.focus();
    }
    resizeNotes();

    // Defer outside dismissal from pointerdown to click (capture phase) so collapsing
    // the card never shifts lower sibling rows out from under the pointer before mouseup/click.
    // Also lock cardEl's rendered height strictly (height + minHeight + maxHeight + overflow)
    // on eligible outside pointerdown so blurring a notes field (e.g. MarkdownNotes swapping
    // textarea -> preview on mousedown/blur) can neither shrink nor grow the card before mouseup.
    let outsidePointerDownEligible: boolean | null = null;
    let heightUnlockTimer: ReturnType<typeof setTimeout> | null = null;
    let priorCardBoxStyles: {
      height: string;
      minHeight: string;
      maxHeight: string;
      overflow: string;
    } | null = null;

    const clearHeightUnlockTimer = (): void => {
      if (heightUnlockTimer !== null) {
        clearTimeout(heightUnlockTimer);
        heightUnlockTimer = null;
      }
    };

    const lockCardHeight = (): void => {
      clearHeightUnlockTimer();
      if (!cardEl) return;
      const height = cardEl.getBoundingClientRect().height;
      if (height <= 0) return;
      if (priorCardBoxStyles === null) {
        priorCardBoxStyles = {
          height: cardEl.style.height,
          minHeight: cardEl.style.minHeight,
          maxHeight: cardEl.style.maxHeight,
          overflow: cardEl.style.overflow,
        };
      }
      const px = `${height}px`;
      cardEl.style.height = px;
      cardEl.style.minHeight = px;
      cardEl.style.maxHeight = px;
      cardEl.style.overflow = 'hidden';
    };

    const unlockCardHeight = (): void => {
      clearHeightUnlockTimer();
      if (!cardEl || priorCardBoxStyles === null) {
        priorCardBoxStyles = null;
        return;
      }
      cardEl.style.height = priorCardBoxStyles.height;
      cardEl.style.minHeight = priorCardBoxStyles.minHeight;
      cardEl.style.maxHeight = priorCardBoxStyles.maxHeight;
      cardEl.style.overflow = priorCardBoxStyles.overflow;
      priorCardBoxStyles = null;
    };

    const onDocumentPointerDown = (event: PointerEvent): void => {
      if (closed) return;
      if (event.pointerType === 'mouse' && event.button !== 0) return;
      // When a picker or overflow menu was just closed during capture phase on this same
      // pointerdown (via FloatingSurface's surfaceStack), consume the suppression and keep card open.
      if (suppressOutsideClose) {
        suppressOutsideClose = false;
        clearSuppressTimer();
        outsidePointerDownEligible = false;
        unlockCardHeight();
        return;
      }
      if (activePicker !== null || overflowOpen) {
        outsidePointerDownEligible = false;
        unlockCardHeight();
        return;
      }
      const target = event.target;
      if (target instanceof Node && cardEl?.contains(target)) {
        outsidePointerDownEligible = false;
        unlockCardHeight();
        return;
      }
      if (isTargetInsideFloatingSurface(target)) {
        outsidePointerDownEligible = false;
        unlockCardHeight();
        return;
      }
      outsidePointerDownEligible = true;
      lockCardHeight();
    };

    const onDocumentPointerUp = (): void => {
      if (outsidePointerDownEligible !== true) return;
      // Release the height lock if the pointerup does not lead to a click (e.g. drag outside).
      clearHeightUnlockTimer();
      heightUnlockTimer = setTimeout(() => {
        heightUnlockTimer = null;
        if (!closed) {
          unlockCardHeight();
        }
      }, 0);
    };

    const onDocumentPointerCancel = (): void => {
      outsidePointerDownEligible = null;
      unlockCardHeight();
    };

    const onWindowBlur = (): void => {
      outsidePointerDownEligible = null;
      unlockCardHeight();
    };

    const onDocumentClick = (event: MouseEvent): void => {
      if (closed) return;
      const wasEligible = outsidePointerDownEligible;
      outsidePointerDownEligible = null;
      clearHeightUnlockTimer();
      if (wasEligible === false) {
        unlockCardHeight();
        return;
      }
      if (suppressOutsideClose) {
        suppressOutsideClose = false;
        clearSuppressTimer();
        unlockCardHeight();
        return;
      }
      if (activePicker !== null || overflowOpen) {
        unlockCardHeight();
        return;
      }
      const target = event.target;
      if (target instanceof Node && cardEl?.contains(target)) {
        unlockCardHeight();
        return;
      }
      if (isTargetInsideFloatingSurface(target)) {
        unlockCardHeight();
        return;
      }
      void flushAndClose();
    };

    const reacquirePresenceIfOpen = (): void => {
      if (closed || readOnly || effectiveTextReadOnly || !hasOpenEditClaim) return;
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
        void flushContentNow();
      } else if (document.visibilityState === 'visible') {
        reacquirePresenceIfOpen();
      }
    };

    const onPageHide = (): void => {
      void flushContentNow();
      hadOpenEditClaimBeforePageHide = hasOpenEditClaim;
      hasOpenEditClaim = false;
      titleFocused = false;
      notesFocused = false;
      checklistFocused = false;
      localSessionExemption = false;
      emitEndEditing();
    };

    const onPageShow = (event: PageTransitionEvent): void => {
      if (event.persisted && hadOpenEditClaimBeforePageHide && !closed && !readOnly && !editingNotice) {
        hasOpenEditClaim = true;
      }
      hadOpenEditClaimBeforePageHide = false;
      if (hasOpenEditClaim && !closed) {
        syncFocusFromDom(readOnly || effectiveTextReadOnly);
      }
      reacquirePresenceIfOpen();
    };

    document.addEventListener('pointerdown', onDocumentPointerDown);
    document.addEventListener('pointerup', onDocumentPointerUp);
    document.addEventListener('pointercancel', onDocumentPointerCancel);
    document.addEventListener('click', onDocumentClick, true);
    document.addEventListener('visibilitychange', onVisibilityChange);
    window.addEventListener('pagehide', onPageHide);
    window.addEventListener('pageshow', onPageShow);
    window.addEventListener('blur', onWindowBlur);
    return () => {
      unlockCardHeight();
      document.removeEventListener('pointerdown', onDocumentPointerDown);
      document.removeEventListener('pointerup', onDocumentPointerUp);
      document.removeEventListener('pointercancel', onDocumentPointerCancel);
      document.removeEventListener('click', onDocumentClick, true);
      document.removeEventListener('visibilitychange', onVisibilityChange);
      window.removeEventListener('pagehide', onPageHide);
      window.removeEventListener('pageshow', onPageShow);
      window.removeEventListener('blur', onWindowBlur);
    };
  });

  onDestroy(() => {
    clearSuppressTimer();
    clearNotesPreviewHandoff();
  });
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<li class="te-card-li" data-task-id={task.id}>
  <div
    bind:this={cardEl}
    class="task-card te-editor-card"
    data-testid="task-editor-card"
    data-task-id={task.id}
    role="region"
    aria-label={`Edit task "${task.title}"`}
    onkeydown={handleCardKeydown}
  >
    <div class="te-card-head">
      <div class="task-title-check">
        <button
          type="button"
          class="chk te-card-chk"
          class:checked={isCompleted}
          class:is-canceled={isCanceled}
          disabled={readOnly}
          aria-pressed={isCompleted}
          aria-label={isCompleted ? `Mark "${task.title}" incomplete` : `Complete "${task.title}"`}
          title={readOnly ? 'Read-only (Viewer)' : undefined}
          onclick={() => {
            if (readOnly) return;
            const capturedId = task.id;
            void flushContentNow().then((ok) => {
              if (ok) return onToggleComplete(capturedId);
            });
          }}
        >
          <span class="chk-box" aria-hidden="true">
            {#if isCompleted}
              <svg
                width="12"
                height="12"
                viewBox="0 0 12 12"
                fill="none"
                stroke="currentColor"
                stroke-width="2"
                stroke-linecap="round"
                stroke-linejoin="round"
                aria-hidden="true"
              >
                <path d="m2.5 6.2 2.3 2.3 4.7-5" />
              </svg>
            {:else if isCanceled}
              <svg
                width="10"
                height="10"
                viewBox="0 0 10 10"
                fill="none"
                stroke="currentColor"
                stroke-width="1.8"
                stroke-linecap="round"
                aria-hidden="true"
              >
                <path d="m2.5 2.5 5 5m0-5-5 5" />
              </svg>
            {/if}
          </span>
        </button>
      </div>

      <div class="task-title-field te-card-title">
        <textarea
          bind:this={titleInputEl}
          rows="1"
          data-testid="task-editor-title"
          value={draftTitle}
          readonly={effectiveTextReadOnly}
          disabled={effectiveTextReadOnly}
          placeholder="New To-Do (type #tag or ~15m)"
          autocomplete="off"
          aria-label="Task title"
          onfocus={handleTitleFocus}
          oninput={handleTitleInput}
          onkeydown={handleTitleKeydown}
          onblur={(e) => void handleTitleBlur(e)}
        ></textarea>
        <span class="task-title-mirror" aria-hidden="true" bind:this={titleMirrorEl}>
          {titleMirrorText(draftTitle)}
        </span>
      </div>
    </div>

    {#if readOnly}
      <div class="te-viewer-lock" data-testid="editor-viewer-lock" role="status">
        Read-only (Viewer) — You can still adjust your personal When / Today schedule below.
      </div>
    {/if}

    {#if editingNotice}
      <div class="te-presence-wrap">
        <EditingPresenceBanner
          notice={editingNotice}
          softReadOnly={isSoftReadOnly}
          overrideActive={isOverrideActive}
          onEditAnyway={readOnly
            ? undefined
            : () => {
                editAnywayOverride = true;
              }}
          testId="task-editor-presence-banner"
        />
      </div>
    {/if}

    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="te-card-notes-wrap"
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
          bind:this={notesAreaEl}
          class="te-card-notes"
          data-testid="task-editor-notes"
          placeholder="Notes"
          rows="2"
          value={draftNotes}
          readonly={effectiveTextReadOnly}
          disabled={effectiveTextReadOnly}
          aria-label="Task notes"
          onfocus={handleNotesFocus}
          oninput={(e) => handleNotesInput((e.currentTarget as HTMLTextAreaElement).value)}
          onkeydown={handleNotesKeydown}
          onblur={(e) => void handleNotesBlur(undefined, e)}
        ></textarea>
      {/if}
    </div>

    {#if checklistSlot}
      <div
        bind:this={checklistSlotEl}
        class="te-card-checklist-slot"
        class:is-readonly={readOnly}
        data-testid="task-editor-checklist-slot"
      >
        {@render checklistSlot({
          task,
          items: checklistItems,
          readOnly: effectiveTextReadOnly,
          onFocusStep: handleChecklistFocus,
          onBlurStep: handleChecklistBlur,
        })}
      </div>
    {/if}

    <!-- Quiet 27px Bottom Whisper Token Row (v56) -->
    <div
      class="te-token-row"
      data-popover-anchor-scope
      data-testid="whisper-meta-row"
      role="group"
      aria-label="Task metadata and schedule"
    >
      <div class="te-token-left">
        <!-- When pill: active Today is the SOLE blue emphasis -->
        <button
          bind:this={whenBtnEl}
          type="button"
          class="te-pill"
          class:is-today-blue={whenDisplay.isActiveBlue}
          class:is-quiet={!whenDisplay.isActiveBlue}
          class:is-open={activePicker === 'when'}
          data-testid="pill-when"
          title="Schedule When (⌘S · ⌘T Today · ⌘E Evening)"
          aria-expanded={activePicker === 'when'}
          onclick={() => togglePicker('when')}
        >
          <Icon name={whenDisplay.icon} size={13} />
          <span>{whenDisplay.label}</span>
        </button>

        <!-- Deadline pill or ghost flag -->
        {#if deadlineBadge}
          <button
            bind:this={deadlineBtnEl}
            type="button"
            class="te-pill"
            class:is-danger={deadlineBadge.tone === 'overdue'}
            class:is-quiet={deadlineBadge.tone !== 'overdue'}
            class:is-open={activePicker === 'deadline'}
            data-testid="pill-deadline"
            title="Change deadline (⇧⌘D)"
            disabled={readOnly}
            aria-expanded={activePicker === 'deadline'}
            onclick={() => togglePicker('deadline')}
          >
            <Icon name="flag" size={13} />
            <span>{deadlineBadge.label}</span>
          </button>
        {:else if !readOnly}
          <button
            bind:this={deadlineBtnEl}
            type="button"
            class="te-ghost-btn"
            class:is-open={activePicker === 'deadline'}
            data-testid="pill-deadline"
            title="Set deadline (⇧⌘D)"
            aria-label="Set deadline"
            aria-expanded={activePicker === 'deadline'}
            onclick={() => togglePicker('deadline')}
          >
            <Icon name="flag" size={13.5} />
          </button>
        {/if}

        <!-- Move pill with .pill-move-cap truncation or ghost folder -->
        {#if moveBreadcrumb}
          <button
            bind:this={moveBtnEl}
            type="button"
            class="te-pill is-quiet pill-move-cap"
            class:is-open={activePicker === 'move'}
            data-testid="pill-move"
            disabled={readOnly}
            title={`${moveBreadcrumb} (⇧⌘M)`}
            aria-expanded={activePicker === 'move'}
            onclick={() => togglePicker('move')}
          >
            <Icon name="folder" size={13} />
            <span class="pill-move-text">{moveBreadcrumb}</span>
          </button>
        {:else if !readOnly}
          <button
            bind:this={moveBtnEl}
            type="button"
            class="te-ghost-btn"
            class:is-open={activePicker === 'move'}
            data-testid="pill-move"
            title="Move to project, heading, or area (⇧⌘M)"
            aria-label="Move to project, heading, or area"
            aria-expanded={activePicker === 'move'}
            onclick={() => togglePicker('move')}
          >
            <Icon name="folder" size={13.5} />
          </button>
        {/if}

        <!-- Optional @assignee whisper pill ONLY inside shared Areas/Projects -->
        <AssigneePicker
          {isShared}
          assigneeId={task.assignee_id}
          members={shareMembers}
          {readOnly}
          onSelectAssignee={onSelectAssignee
            ? (uid) => onSelectAssignee(task.id, uid)
            : undefined}
        />

        <!-- Direct #tag whisper tokens (with tokenPop animation) -->
        {#each splitTags.direct as tag (tag.id)}
          {@const clean = cleanTagName(tag.name)}
          <button
            type="button"
            class="whisper-token te-token-pop"
            class:is-fresh={poppedTagNames.includes(clean.toLowerCase())}
            data-testid={`ed-active-tag-${clean}`}
            disabled={readOnly}
            title={readOnly ? `#${clean}` : `Remove #${clean}`}
            onclick={() => {
              if (!readOnly) void onToggleTag(task.id, tag.id);
            }}
          >
            <span class="tok-lbl"><span class="tok-hash">#</span>{clean}</span>
            {#if !readOnly}
              <span class="tok-x" aria-hidden="true">×</span>
            {/if}
          </button>
        {/each}

        <!-- Active effort whisper token -->
        {#if task.effort_minutes}
          <button
            bind:this={effortBtnEl}
            type="button"
            class="whisper-token te-token-pop"
            class:is-fresh={effortPopped}
            data-testid="ed-active-effort"
            disabled={readOnly}
            title="Change estimated effort"
            aria-expanded={activePicker === 'effort'}
            onclick={() => togglePicker('effort')}
          >
            <Icon name="clock" size={12.5} />
            <span>{formatEffort(task.effort_minutes)}</span>
          </button>
        {/if}

        <!-- Active reminder / repeat whisper token -->
        {#if repeatReminderLabel}
          <button
            bind:this={repeatBtnEl}
            type="button"
            class="whisper-token"
            data-testid="ed-active-repeat"
            disabled={readOnly}
            title="Reminder & repeat"
            aria-expanded={activePicker === 'repeat'}
            onclick={() => togglePicker('repeat')}
          >
            <Icon name="repeat" size={12.5} />
            <span>{repeatReminderLabel}</span>
          </button>
        {/if}
      </div>

      <!-- Right-aligned ghost icon triggers + overflow menu (never orphaned wrap) -->
      {#if !readOnly}
        <div class="te-token-right">
          <button
            bind:this={tagsBtnEl}
            type="button"
            class="te-ghost-btn"
            class:is-open={activePicker === 'tags'}
            data-testid="ghost-btn-tags"
            title="Add or edit tags (⇧⌘T)"
            aria-label="Add or edit tags"
            aria-expanded={activePicker === 'tags'}
            onclick={() => togglePicker('tags')}
          >
            <Icon name="tag" size={13.5} />
          </button>

          {#if !task.effort_minutes}
            <button
              bind:this={effortBtnEl}
              type="button"
              class="te-ghost-btn"
              class:is-open={activePicker === 'effort'}
              data-popover-anchor-edge="right"
              data-testid="ghost-btn-effort"
              title="Estimate effort (⇧⌘E)"
              aria-label="Estimate effort"
              aria-expanded={activePicker === 'effort'}
              onclick={() => togglePicker('effort')}
            >
              <Icon name="clock" size={13.5} />
            </button>
          {/if}

          {#if !repeatReminderLabel}
            <button
              bind:this={repeatBtnEl}
              type="button"
              class="te-ghost-btn"
              class:is-open={activePicker === 'repeat'}
              data-popover-anchor-edge="right"
              data-testid="ghost-btn-repeat"
              title="Reminder & repeat (⇧⌘R)"
              aria-label="Reminder & repeat"
              aria-expanded={activePicker === 'repeat'}
              onclick={() => togglePicker('repeat')}
            >
              <Icon name="repeat" size={13.5} />
            </button>
          {/if}

          <button
            bind:this={overflowBtnEl}
            type="button"
            class="te-ghost-btn"
            class:is-open={overflowOpen}
            data-testid="editor-more-btn"
            title="More task actions"
            aria-label="More task actions"
            aria-expanded={overflowOpen}
            onclick={toggleOverflow}
          >
            <Icon name="more-dots" size={14} />
          </button>
        </div>
      {/if}
    </div>
  </div>

  <!-- 6 Anchored Floating Pickers (all wrapped in FloatingSurface) -->
  <WhenPicker
    open={activePicker === 'when'}
    anchor={whenBtnEl}
    {todayIso}
    currentStartDate={startDate}
    currentPlanning={plan?.planning}
    currentEvening={Boolean(plan?.evening_intent)}
    onSelectWhen={(planning, evening) => onSelectWhen(task.id, planning, evening)}
    onClearWhen={() => onClearWhen(task.id)}
    onClose={() => closePicker('when')}
  />

  <DeadlinePicker
    open={activePicker === 'deadline'}
    anchor={deadlineBtnEl}
    {todayIso}
    currentDeadline={task.deadline}
    onSelectDeadline={(iso) => onSelectDeadline(task.id, iso)}
    onClose={() => closePicker('deadline')}
  />

  <MovePicker
    open={activePicker === 'move'}
    anchor={moveBtnEl}
    {areas}
    {projects}
    {headings}
    currentParent={task.parent}
    onMove={(parent, processing) => {
      const capturedId = task.id;
      if (!hasDirtyContent()) return onMoveTask(capturedId, parent, processing);
      return flushContentNow().then((ok) => {
        if (ok) return onMoveTask(capturedId, parent, processing);
      });
    }}
    onCreateProjectAndMove={(title) => {
      const capturedId = task.id;
      if (!hasDirtyContent()) return onCreateProjectAndMove(capturedId, title);
      return flushContentNow().then((ok) => {
        if (ok) return onCreateProjectAndMove(capturedId, title);
      });
    }}
    onClose={() => closePicker('move')}
  />

  <TagPicker
    open={activePicker === 'tags'}
    anchor={tagsBtnEl}
    {allTags}
    directTagIds={task.tag_ids}
    {inheritedTagIds}
    onToggleTag={(tagId) => onToggleTag(task.id, tagId)}
    onCreateTag={(name) => onCreateAndAttachTag(task.id, name)}
    onClose={() => closePicker('tags')}
  />

  <EffortPicker
    open={activePicker === 'effort'}
    anchor={effortBtnEl}
    currentMinutes={task.effort_minutes}
    onSelectEffort={(mins) => onSetEffort(task.id, mins)}
    onClose={() => closePicker('effort')}
  />

  <RepeatReminderPicker
    open={activePicker === 'repeat'}
    anchor={repeatBtnEl}
    reminder={activeReminder}
    {repeatConfig}
    onSetReminder={(time) => onSetReminder(task.id, time)}
    onSaveRepeat={(cfg) => onSaveRepeat(task.id, cfg)}
    onPauseRepeat={onPauseRepeat ? (paused) => onPauseRepeat(task.id, paused) : undefined}
    onStopRepeat={onStopRepeat ? () => onStopRepeat(task.id) : undefined}
    onClose={() => closePicker('repeat')}
  />

  <!-- Overflow ••• menu -->
  <FloatingSurface
    bind:open={overflowOpen}
    anchor={overflowBtnEl}
    align="end"
    label="Task actions"
    mobileTitle="Task Actions"
    testId="editor-overflow-menu"
    onClose={markSurfaceClosed}
  >
    <div class="overflow-list">
      <button
        type="button"
        class="surface-action-row"
        data-testid="overflow-duplicate"
        onclick={async () => {
          const capturedId = task.id;
          overflowOpen = false;
          if (!(await flushContentNow())) return;
          await onDuplicate(capturedId);
        }}
      >
        <span class="surface-action-lead">
          <Icon name="plus" size={15} />
          <span>Duplicate</span>
        </span>
        <kbd class="overflow-kbd">⌘D</kbd>
      </button>

      <button
        type="button"
        class="surface-action-row"
        data-testid="overflow-convert-project"
        onclick={async () => {
          const capturedId = task.id;
          overflowOpen = false;
          if (!(await flushContentNow())) return;
          await onConvertToProject(capturedId);
          onClose();
        }}
      >
        <span class="surface-action-lead">
          <Icon name="folder" size={15} />
          <span>Convert to Project</span>
        </span>
      </button>

      <button
        type="button"
        class="surface-action-row"
        data-testid="overflow-mark-canceled"
        onclick={async () => {
          const capturedId = task.id;
          overflowOpen = false;
          if (!(await flushContentNow())) return;
          await onToggleCancel(capturedId);
        }}
      >
        <span class="surface-action-lead">
          <Icon name="check-circle" size={15} />
          <span>{isCanceled ? 'Reopen Task' : 'Mark Canceled'}</span>
        </span>
        <kbd class="overflow-kbd">⌥⌘K</kbd>
      </button>

      <button
        type="button"
        class="surface-action-row danger-row"
        data-testid="overflow-move-trash"
        onclick={async () => {
          const capturedId = task.id;
          overflowOpen = false;
          if (!(await flushContentNow())) return;
          await onTrash(capturedId);
          onClose();
        }}
      >
        <span class="surface-action-lead">
          <Icon name="trash" size={15} />
          <span>Move to Trash</span>
        </span>
        <kbd class="overflow-kbd">⇧⌘⌫</kbd>
      </button>
    </div>
  </FloatingSurface>
</li>

<style>
  .te-viewer-lock {
    margin: 4px 0 6px 32px;
    padding: 5px 9px;
    border-radius: 7px;
    background: var(--input);
    border: 1px solid var(--line);
    color: var(--muted);
    font-size: 11.8px;
    line-height: 1.35;
  }

  .te-presence-wrap {
    margin: 2px 0 4px 32px;
  }

  .overflow-kbd {
    font-family: inherit;
    font-size: 11px;
    color: var(--muted-faint);
    flex: none;
  }

  .te-card-checklist-slot.is-readonly {
    pointer-events: none;
    opacity: 0.72;
  }
  .te-card-li {
    list-style: none;
    margin: 6px -10px;
  }

  .te-editor-card {
    background: var(--card);
    border: 1px solid var(--card-border);
    border-radius: 13px;
    padding: 13px 14px 11px;
    box-shadow: var(--card-shadow);
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .te-card-head {
    --task-title-line-height: 20px;
    --task-title-padding: 2px;
    display: flex;
    align-items: flex-start;
    gap: 10px;
  }

  .te-card-title {
    font-size: 15px;
    font-weight: 560;
    color: var(--ink);
  }

  .te-card-notes-wrap {
    padding-left: var(--spine-col);
  }

  .te-card-notes {
    width: 100%;
    border: 1px solid transparent;
    background: transparent;
    border-radius: 8px;
    padding: 4px 6px;
    margin-left: -6px;
    font-size: 13.5px;
    line-height: 1.5;
    color: var(--ink-soft);
    min-height: 44px;
    resize: none;
    overflow: hidden;
  }

  .te-card-notes:hover {
    background: var(--row-hover);
  }

  .te-card-notes:focus {
    background: var(--input);
    border-color: var(--card-border);
    outline: none;
  }

  .te-card-checklist-slot {
    padding-left: var(--spine-col);
  }

  /* Quiet 27px token row (v56) */
  .te-token-row {
    margin-left: var(--spine-col);
    margin-top: 2px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    min-height: 27px;
    flex-wrap: nowrap;
  }

  .te-token-left {
    display: flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
    flex: 1;
    flex-wrap: nowrap;
    overflow-x: auto;
    scrollbar-width: none;
  }

  .te-token-left::-webkit-scrollbar {
    display: none;
  }

  .te-token-right {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    flex: none;
  }

  .te-pill,
  .whisper-token,
  .te-ghost-btn {
    height: 27px;
    min-height: 27px;
    max-height: 27px;
    box-sizing: border-box;
    display: inline-flex;
    align-items: center;
    gap: 5px;
    white-space: nowrap;
    flex-shrink: 0;
    line-height: 1;
  }

  .te-pill {
    padding: 0 10px;
    border-radius: 999px;
    font-size: 12px;
    font-weight: 540;
    border: 1px solid transparent;
    color: var(--ink-soft);
    background: var(--line-soft);
  }

  .te-pill:hover,
  .te-pill.is-open {
    border-color: var(--card-border);
    color: var(--ink);
  }

  /* Sole blue emphasis for active Today */
  .te-pill.is-today-blue {
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }

  .te-pill.is-today-blue:hover {
    border-color: var(--select-border);
    color: var(--accent);
  }

  .te-pill.is-danger {
    background: var(--danger-soft);
    color: var(--danger);
    font-weight: 600;
  }

  /* .pill-move-cap truncation prevents repeat/overflow icons from wrapping awkwardly */
  .pill-move-cap {
    max-width: 210px;
    min-width: 0;
    flex-shrink: 1;
  }

  .pill-move-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }

  @keyframes tokenPop {
    0% {
      transform: scale(0.92);
      background: var(--accent-soft);
    }
    100% {
      transform: scale(1);
    }
  }

  .whisper-token {
    padding: 0 9px;
    border-radius: 999px;
    font-size: 12px;
    font-weight: 500;
    color: var(--ink-soft);
    background: var(--line-soft);
    border: 1px solid transparent;
  }

  .whisper-token.te-token-pop {
    animation: tokenPop 0.18s ease;
  }

  .whisper-token:hover {
    border-color: var(--card-border);
    color: var(--ink);
  }

  .tok-hash {
    opacity: 0.52;
  }

  .tok-x {
    opacity: 0.45;
    font-size: 11px;
    margin-left: 1px;
  }

  .whisper-token:hover .tok-x {
    opacity: 0.95;
    color: var(--danger);
  }

  .te-ghost-btn {
    justify-content: center;
    padding: 0 7px;
    border-radius: 8px;
    color: var(--muted-faint);
    background: transparent;
    border: 1px solid transparent;
  }

  .te-ghost-btn:hover,
  .te-ghost-btn.is-open {
    color: var(--ink-soft);
    background: var(--line-soft);
    border-color: var(--line);
  }

  .overflow-list {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 196px;
  }

  .danger-row {
    color: var(--danger);
  }

  .danger-row:hover {
    background: var(--danger-soft);
    color: var(--danger);
  }

  @media (max-width: 780px) {
    .te-card-li {
      margin: 6px 0;
    }

    .te-card-notes-wrap,
    .te-card-checklist-slot,
    .te-token-row {
      margin-left: 0;
      padding-left: 0;
    }

    .te-token-row {
      flex-wrap: wrap;
    }

    .te-pill,
    .whisper-token,
    .te-ghost-btn {
      height: 34px;
      min-height: 34px;
      max-height: 34px;
    }
  }
</style>
