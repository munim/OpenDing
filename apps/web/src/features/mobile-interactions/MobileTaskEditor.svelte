<script lang="ts">
  import { onMount, untrack, type Snippet } from 'svelte';
  import {
    clearFieldDraft,
    loadFieldDraftWithMeta,
    makeDraftKey,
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
    onSaveContent: (
      taskId: string,
      patch: { title?: string; notes?: string },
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
    notesSlot,
    checklistSlot,
  }: Props = $props();

  let titleInputEl = $state<HTMLTextAreaElement | null>(null);
  let titleMirrorEl = $state<HTMLSpanElement | null>(null);
  let notesWrapEl = $state<HTMLDivElement | null>(null);
  let activePicker = $state<PickerKind>(null);
  let actionsSheetOpen = $state(false);

  let trackedTaskId = $state('');
  let trackedReadOnly = false;
  let lastCommittedTitle = $state('');
  let lastCommittedNotes = $state('');
  let draftTitle = $state('');
  let draftNotes = $state('');
  let titleFocused = $state(false);
  let notesFocused = $state(false);
  let titleDraftToken: string | null = null;
  let notesDraftToken: string | null = null;
  let inFlightSave: Promise<void> | null = null;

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

    if (trackedTaskId !== currentId) {
      const prevId = untrack(() => trackedTaskId);
      const prevReadOnly = trackedReadOnly;
      if (prevId && !prevReadOnly) {
        const prevTitle = untrack(() => draftTitle);
        const prevNotes = untrack(() => draftNotes);
        const prevCommittedTitle = untrack(() => lastCommittedTitle);
        const prevCommittedNotes = untrack(() => lastCommittedNotes);
        const switchPatch: { title?: string; notes?: string } = {};
        const trimmedPrevTitle = prevTitle.trim();
        if (trimmedPrevTitle && trimmedPrevTitle !== prevCommittedTitle) {
          switchPatch.title = trimmedPrevTitle;
        }
        if (prevNotes !== prevCommittedNotes) {
          switchPatch.notes = prevNotes;
        }
        if (switchPatch.title !== undefined || switchPatch.notes !== undefined) {
          void commitExplicitPatch(
            prevId,
            switchPatch,
            prevCommittedTitle,
            prevCommittedNotes,
            titleDraftToken,
            notesDraftToken,
          );
        }
      }

      trackedTaskId = currentId;
      trackedReadOnly = currentReadOnly;
      syncFocusFromDom(currentReadOnly);
      lastCommittedTitle = incomingTitle;
      lastCommittedNotes = incomingNotes;

      const recoveredTitle = currentReadOnly
        ? null
        : loadFieldDraftWithMeta(makeDraftKey('task', currentId, 'title'), incomingTitle);
      const recoveredNotes = currentReadOnly
        ? null
        : loadFieldDraftWithMeta(makeDraftKey('task', currentId, 'notes'), incomingNotes);

      draftTitle = recoveredTitle?.value ?? incomingTitle;
      draftNotes = recoveredNotes?.value ?? incomingNotes;
      titleDraftToken = recoveredTitle?.token ?? null;
      notesDraftToken = recoveredNotes?.token ?? null;
      return;
    }

    trackedReadOnly = currentReadOnly;
    if (currentReadOnly) {
      titleFocused = false;
      notesFocused = false;
      draftTitle = incomingTitle;
      draftNotes = incomingNotes;
      lastCommittedTitle = incomingTitle;
      lastCommittedNotes = incomingNotes;
      titleDraftToken = null;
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
    capturedTitleToken: string | null,
    capturedNotesToken: string | null,
  ): void | Promise<void> {
    const onSuccess = (): void => {
      if (patch.title !== undefined) {
        clearFieldDraft(makeDraftKey('task', targetTaskId, 'title'), {
          expectedToken: capturedTitleToken,
          expectedValue: patch.title,
        });
        if (trackedTaskId === targetTaskId && titleDraftToken === capturedTitleToken) {
          titleDraftToken = null;
        }
      }
      if (patch.notes !== undefined) {
        clearFieldDraft(makeDraftKey('task', targetTaskId, 'notes'), {
          expectedToken: capturedNotesToken,
          expectedValue: patch.notes,
        });
        if (trackedTaskId === targetTaskId && notesDraftToken === capturedNotesToken) {
          notesDraftToken = null;
        }
      }
    };
    const onError = (): void => {
      if (trackedTaskId === targetTaskId) {
        if (patch.title !== undefined && lastCommittedTitle === patch.title) {
          lastCommittedTitle = prevCommittedTitle;
        }
        if (patch.notes !== undefined && lastCommittedNotes === patch.notes) {
          lastCommittedNotes = prevCommittedNotes;
        }
      }
    };
    try {
      const result = onSaveContent(targetTaskId, patch);
      if (result && typeof (result as PromiseLike<boolean | void>).then === 'function') {
        const prevInFlight = inFlightSave;
        const savePromise = Promise.resolve(result).then(
          (ok) => {
            if (ok === false) {
              onError();
              return;
            }
            onSuccess();
          },
          () => {
            onError();
          },
        );
        const tracked = (
          prevInFlight ? prevInFlight.then(() => savePromise, () => savePromise) : savePromise
        ).finally(() => {
          if (inFlightSave === tracked) {
            inFlightSave = null;
          }
        });
        inFlightSave = tracked;
        return tracked;
      }
      if (result === false) {
        onError();
        return;
      }
      onSuccess();
    } catch {
      onError();
    }
  }

  function commitFields(fields: { title?: boolean; notes?: boolean }): void | Promise<void> {
    if (readOnly) return;
    const targetTaskId = trackedTaskId || task.id;
    const capturedRawTitle = draftTitle;
    const capturedRawNotes = draftNotes;
    const prevTitle = lastCommittedTitle;
    const prevNotes = lastCommittedNotes;
    const capturedTitleToken = titleDraftToken;
    const capturedNotesToken = notesDraftToken;
    const patch: { title?: string; notes?: string } = {};

    if (fields.title) {
      const nextTitle = capturedRawTitle.trim() || prevTitle || task.title;
      if (nextTitle !== prevTitle) {
        patch.title = nextTitle;
        lastCommittedTitle = nextTitle;
      }
    }

    if (fields.notes) {
      if (capturedRawNotes !== prevNotes) {
        patch.notes = capturedRawNotes;
        lastCommittedNotes = capturedRawNotes;
      }
    }

    if (patch.title === undefined && patch.notes === undefined) return;
    return commitExplicitPatch(
      targetTaskId,
      patch,
      prevTitle,
      prevNotes,
      capturedTitleToken,
      capturedNotesToken,
    );
  }

  function hasDirtyContent(): boolean {
    if (inFlightSave !== null) return true;
    if (readOnly) return false;
    const nextTitle = draftTitle.trim() || lastCommittedTitle || task.title;
    return nextTitle !== lastCommittedTitle || draftNotes !== lastCommittedNotes;
  }

  function flushSave(): Promise<void> {
    const next = commitFields({ title: true, notes: true });
    if (next) return Promise.resolve(next);
    if (inFlightSave) return inFlightSave;
    return Promise.resolve();
  }

  function handleTitleFocus(): void {
    if (notesFocused) {
      notesFocused = false;
      void commitFields({ notes: true });
    }
    titleFocused = true;
  }

  async function handleTitleBlur(): Promise<void> {
    titleFocused = false;
    if (readOnly) return;
    const targetTaskId = trackedTaskId || task.id;
    const trimmed = draftTitle.trim();
    if (!trimmed || trimmed === lastCommittedTitle) {
      draftTitle = task.title;
      lastCommittedTitle = task.title;
      clearFieldDraft(makeDraftKey('task', targetTaskId, 'title'), {
        expectedToken: titleDraftToken,
        expectedValue: task.title,
      });
      titleDraftToken = null;
      return;
    }
    await commitFields({ title: true });
  }

  function handleNotesFocus(): void {
    if (titleFocused) {
      titleFocused = false;
      void commitFields({ title: true });
    }
    notesFocused = true;
  }

  function handleNotesFocusIn(event: FocusEvent): void {
    if (
      event.target instanceof HTMLTextAreaElement ||
      event.target instanceof HTMLInputElement
    ) {
      handleNotesFocus();
    }
  }

  async function handleNotesBlur(): Promise<void> {
    notesFocused = false;
    if (readOnly) return;
    const targetTaskId = trackedTaskId || task.id;
    if (draftNotes === lastCommittedNotes) {
      draftNotes = task.notes;
      lastCommittedNotes = task.notes;
      clearFieldDraft(makeDraftKey('task', targetTaskId, 'notes'), {
        expectedToken: notesDraftToken,
        expectedValue: task.notes,
      });
      notesDraftToken = null;
      return;
    }
    await commitFields({ notes: true });
  }

  function handleNotesInput(value: string): void {
    if (readOnly) return;
    draftNotes = value;
    notesDraftToken = saveFieldDraft(
      makeDraftKey('task', trackedTaskId || task.id, 'notes'),
      draftNotes,
      lastCommittedNotes,
    );
  }

  async function handleDone(): Promise<void> {
    await flushSave();
    onClose();
  }

  function handleCancel(): void {
    const targetTaskId = trackedTaskId || task.id;
    if (titleDraftToken !== null || draftTitle !== lastCommittedTitle) {
      clearFieldDraft(makeDraftKey('task', targetTaskId, 'title'), {
        expectedToken: titleDraftToken,
        expectedValue: draftTitle,
      });
    }
    if (notesDraftToken !== null || draftNotes !== lastCommittedNotes) {
      clearFieldDraft(makeDraftKey('task', targetTaskId, 'notes'), {
        expectedToken: notesDraftToken,
        expectedValue: draftNotes,
      });
    }
    titleDraftToken = null;
    notesDraftToken = null;
    titleFocused = false;
    notesFocused = false;
    draftTitle = task.title;
    draftNotes = task.notes;
    lastCommittedTitle = task.title;
    lastCommittedNotes = task.notes;
    onClose();
  }

  onMount(() => {
    titleInputEl?.focus();

    const onVisibilityChange = (): void => {
      if (document.visibilityState === 'hidden' && !readOnly) {
        void flushSave();
      }
    };

    const onPageHide = (): void => {
      if (!readOnly) {
        void flushSave();
      }
    };

    document.addEventListener('visibilitychange', onVisibilityChange);
    window.addEventListener('pagehide', onPageHide);
    return () => {
      document.removeEventListener('visibilitychange', onVisibilityChange);
      window.removeEventListener('pagehide', onPageHide);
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
            void flushSave().then(() => onToggleComplete(capturedId));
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
          readonly={readOnly}
          disabled={readOnly}
          onfocus={handleTitleFocus}
          oninput={(event) => {
            if (readOnly) return;
            draftTitle = readTitleField(event.currentTarget);
            titleDraftToken = saveFieldDraft(
              makeDraftKey('task', trackedTaskId || task.id, 'title'),
              draftTitle,
              lastCommittedTitle,
            );
          }}
          onblur={() => void handleTitleBlur()}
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

    <div
      class="mob-ed-notes"
      bind:this={notesWrapEl}
      onfocusin={handleNotesFocusIn}
    >
      {#if notesSlot}
        {#key task.id}
          {@render notesSlot({
            task,
            notes: draftNotes,
            readOnly,
            onFocusNotes: handleNotesFocus,
            onChangeNotes: handleNotesInput,
            onBlurNotes: () => void handleNotesBlur(),
          })}
        {/key}
      {:else}
        <textarea
          class="mob-ed-notes-area"
          rows="2"
          placeholder="Notes"
          aria-label="Task notes"
          value={draftNotes}
          readonly={readOnly}
          disabled={readOnly}
          onfocus={handleNotesFocus}
          oninput={(event) => handleNotesInput((event.currentTarget as HTMLTextAreaElement).value)}
          onblur={() => void handleNotesBlur()}
        ></textarea>
      {/if}
    </div>

    {#if checklistSlot}
      <div class="mob-ed-checklist">
        {@render checklistSlot({ task, items: checklistItems })}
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

      <button
        type="button"
        class="mob-ed-pill mob-ed-more"
        data-testid="mob-task-actions-trigger"
        aria-label="Task actions"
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
      return flushSave().then(() => onMoveTask(capturedId, parent, processing));
    }}
    onCreateProjectAndMove={(title) => {
      const capturedId = task.id;
      if (!hasDirtyContent()) return onCreateProjectAndMove(capturedId, title);
      return flushSave().then(() => onCreateProjectAndMove(capturedId, title));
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
          await flushSave();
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
          await flushSave();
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
          await flushSave();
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
          await flushSave();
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
          await flushSave();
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
    border: solid #ffffff;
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
    color: #ffffff;
    font-size: 13.5px;
    font-weight: 650;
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
