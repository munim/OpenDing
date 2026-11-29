<script lang="ts">
  import { onMount, tick } from 'svelte';
  import type { EngineClient, ViewSnapshot } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import { getSurfaceStackSize } from '../../lib/ui/surfaceStack';
  import { commitPasteBurstLines, commitSingleDraft, generateUuid } from './commit';
  import {
    formatEffortMinutes,
    formatHumanDate,
    formatSourceUrlLabel,
    sanitizeSourceUrl,
  } from './dateUtils';
  import { absorbCaptureTokens, splitPasteLines } from './parser';
  import DeadlinePicker from './pickers/DeadlinePicker.svelte';
  import DestinationPicker from './pickers/DestinationPicker.svelte';
  import EffortPicker from './pickers/EffortPicker.svelte';
  import LinkPicker from './pickers/LinkPicker.svelte';
  import TagPicker from './pickers/TagPicker.svelte';
  import WhenPicker from './pickers/WhenPicker.svelte';
  import type {
    ExtractedCaptureToken,
    QuickEntryChecklistStep,
    QuickEntryDefaultDest,
    QuickEntryDraft,
    QuickEntryHeadingOption,
    QuickEntryInitialContext,
    QuickEntryMode,
    QuickEntryPickerKind,
    QuickEntryTagOption,
    QuickEntryWhen,
  } from './types';

  interface Props {
    mode?: QuickEntryMode;
    engine: EngineClient;
    snapshot: ViewSnapshot;
    todayIso: string;
    headings?: QuickEntryHeadingOption[];
    tags?: QuickEntryTagOption[];
    initialContext?: QuickEntryInitialContext;
    onClose: () => void;
    onCommitted?: (count: number) => void;
    onPickerOpenChange?: (open: boolean) => void;
  }

  let {
    mode = 'modal',
    engine,
    snapshot,
    todayIso,
    headings = [],
    tags: initialKnownTags = [],
    initialContext,
    onClose,
    onCommitted,
    onPickerOpenChange,
  }: Props = $props();

  interface AbsorbedUndoRecord {
    restoredTitle: string;
    expectedTitle: string;
    prevDest: QuickEntryDefaultDest;
    prevWhen: QuickEntryWhen | null;
    prevDeadline: string | null;
    prevTags: string[];
    prevEffortMinutes: number | null;
  }

  function resolveInitialTitle(): string {
    return initialContext?.title ?? '';
  }

  function resolveInitialNotes(): string {
    return initialContext?.notes ?? '';
  }

  function resolveInitialDest(): QuickEntryDefaultDest {
    return initialContext?.defaultDest ?? 'inbox';
  }

  function resolveInitialUrl(): string | null {
    if (!initialContext?.sourceUrl) return null;
    const checked = sanitizeSourceUrl(initialContext.sourceUrl);
    return checked.ok ? checked.url : null;
  }

  let title = $state(resolveInitialTitle());
  let notes = $state(resolveInitialNotes());
  let dest = $state<QuickEntryDefaultDest>(resolveInitialDest());
  let when = $state<QuickEntryWhen | null>(null);
  let deadline = $state<string | null>(null);
  let selectedTags = $state<string[]>([]);
  let effortMinutes = $state<number | null>(null);
  let sourceUrl = $state<string | null>(resolveInitialUrl());
  let checklist = $state<QuickEntryChecklistStep[]>([]);

  let sessionCapturedCount = $state(0);
  let burstLines = $state<string[]>([]);
  let committing = $state(false);
  let commitError = $state<string | null>(null);
  let lastAbsorbUndo = $state<AbsorbedUndoRecord | null>(null);
  let localCreatedTags = $state<QuickEntryTagOption[]>([]);

  let openPicker = $state<QuickEntryPickerKind>(null);
  let activePickerAnchor = $state<HTMLElement | null>(null);
  let justClosedPicker = false;

  let titleInputEl = $state<HTMLInputElement | null>(null);
  let notesTextareaEl = $state<HTMLTextAreaElement | null>(null);
  let checklistContainerEl = $state<HTMLDivElement | null>(null);
  let cardEl = $state<HTMLDivElement | null>(null);

  $effect(() => {
    onPickerOpenChange?.(openPicker !== null);
  });

  const pickerForceMode = $derived<'auto' | 'popover' | 'sheet'>(
    mode === 'mobile-sheet' ? 'sheet' : 'auto',
  );

  const allKnownTags = $derived.by<QuickEntryTagOption[]>(() => {
    const merged: QuickEntryTagOption[] = [];
    for (const item of [...initialKnownTags, ...localCreatedTags]) {
      const key = item.name.toLowerCase();
      if (!merged.some((existing) => existing.name.toLowerCase() === key)) {
        merged.push(item);
      }
    }
    return merged;
  });

  const availableTagNames = $derived(allKnownTags.map((t) => t.name));

  const activeProjects = $derived(
    snapshot.projects.filter(
      (p) => p.lifecycle.status === 'open' && !p.trashed_at && !p.logged_at,
    ),
  );

  const projectMatchRefs = $derived(
    activeProjects.map((p) => ({ id: p.id, title: p.title })),
  );

  const areaMatchRefs = $derived(
    snapshot.areas.map((a) => ({ id: a.id, name: a.name })),
  );

  const destinationLabel = $derived.by(() => {
    const current = dest;
    if (current === 'inbox') return 'Inbox';
    if ('areaId' in current) {
      const areaId = current.areaId;
      return snapshot.areas.find((a) => a.id === areaId)?.name ?? 'Area';
    }
    const projectId = current.projectId;
    const headingId = current.headingId;
    const proj = snapshot.projects.find((p) => p.id === projectId);
    const projName = proj?.title ?? 'Project';
    if (headingId) {
      const heading = headings.find((h) => h.id === headingId);
      if (heading) return `${projName} › ${heading.title}`;
    }
    return projName;
  });

  const destinationIcon = $derived<'inbox' | 'folder' | 'layers'>(
    dest === 'inbox' ? 'inbox' : 'areaId' in dest ? 'layers' : 'folder',
  );

  const whenLabel = $derived.by(() => {
    if (!when) return 'When';
    if (when.evening_intent) return 'This Evening';
    if (when.planning === 'someday') return 'Someday';
    if (when.planning === 'active') return 'Anytime';
    return formatHumanDate(when.planning.scheduled, todayIso);
  });

  const whenIcon = $derived<'star' | 'moon' | 'calendar' | 'archive-box'>(
    !when
      ? 'star'
      : when.evening_intent
        ? 'moon'
        : when.planning === 'someday'
          ? 'archive-box'
          : typeof when.planning === 'object' && when.planning.scheduled !== todayIso
            ? 'calendar'
            : 'star',
  );

  const hasTitle = $derived(title.trim().length > 0);

  function autoGrowNotes(): void {
    if (!notesTextareaEl) return;
    notesTextareaEl.style.height = 'auto';
    const nextHeight = Math.max(28, Math.min(180, notesTextareaEl.scrollHeight));
    notesTextareaEl.style.height = `${nextHeight}px`;
  }

  onMount(() => {
    titleInputEl?.focus();
    autoGrowNotes();
  });

  function focusTitle(): void {
    void tick().then(() => titleInputEl?.focus());
  }

  function cloneDest(d: QuickEntryDefaultDest): QuickEntryDefaultDest {
    if (d === 'inbox') return 'inbox';
    if ('areaId' in d) return { areaId: d.areaId };
    return d.headingId ? { projectId: d.projectId, headingId: d.headingId } : { projectId: d.projectId };
  }

  function cloneWhen(w: QuickEntryWhen | null): QuickEntryWhen | null {
    if (!w) return null;
    return {
      planning:
        typeof w.planning === 'object' ? { scheduled: w.planning.scheduled } : w.planning,
      evening_intent: w.evening_intent,
    };
  }

  function togglePicker(kind: QuickEntryPickerKind, anchor: HTMLElement): void {
    if (openPicker === kind) {
      openPicker = null;
      activePickerAnchor = null;
      return;
    }
    activePickerAnchor = anchor;
    openPicker = kind;
  }

  function closePicker(refocusTitle = false): void {
    if (openPicker !== null) {
      justClosedPicker = true;
      queueMicrotask(() => {
        justClosedPicker = false;
      });
    }
    openPicker = null;
    activePickerAnchor = null;
    if (refocusTitle) {
      focusTitle();
    }
  }

  function mapCaretAfterAbsorption(
    raw: string,
    nextTitle: string,
    pos: number,
    tokens: ExtractedCaptureToken[],
  ): number {
    let removedBefore = 0;
    for (const tok of tokens) {
      if (tok.end <= pos) {
        const trailingSep = tok.end < raw.length && /\s/.test(raw[tok.end]) ? 1 : 0;
        removedBefore += tok.end - tok.start + trailingSep;
      } else if (tok.start < pos) {
        removedBefore += pos - tok.start;
      }
    }
    return Math.max(0, Math.min(nextTitle.length, pos - removedBefore));
  }

  function onTitleInput(event: Event): void {
    const inputEl = event.currentTarget as HTMLInputElement;
    const raw = inputEl.value;
    const prevSelStart = inputEl.selectionStart;
    const prevSelEnd = inputEl.selectionEnd;
    commitError = null;

    const absorbed = absorbCaptureTokens(raw, todayIso, projectMatchRefs, areaMatchRefs);

    if (absorbed.extractedTokens.length > 0) {
      const prevDest = cloneDest(dest);
      const prevWhen = cloneWhen(when);
      const prevDeadline = deadline;
      const prevTags = [...selectedTags];
      const prevEffortMinutes = effortMinutes;

      if (absorbed.dest !== null) {
        dest = absorbed.dest;
      }
      if (absorbed.when !== null) {
        when = absorbed.when;
      }
      if (absorbed.deadline !== null) {
        deadline = absorbed.deadline;
      }
      if (absorbed.effortMinutes !== null) {
        effortMinutes = absorbed.effortMinutes;
      }
      if (absorbed.tags.length > 0) {
        const nextTags = [...selectedTags];
        for (const tag of absorbed.tags) {
          if (!nextTags.some((t) => t.toLowerCase() === tag.toLowerCase())) {
            nextTags.push(tag);
          }
        }
        selectedTags = nextTags;
      }

      const trailingSpace = /\s$/.test(raw) && absorbed.cleanTitle.length > 0 ? ' ' : '';
      const nextTitle = `${absorbed.cleanTitle}${trailingSpace}`;

      lastAbsorbUndo = {
        restoredTitle: raw.replace(/\s+$/, ''),
        expectedTitle: nextTitle,
        prevDest,
        prevWhen,
        prevDeadline,
        prevTags,
        prevEffortMinutes,
      };

      title = nextTitle;
      // Sync DOM value synchronously so rapid keystrokes and tests observe updated input immediately
      inputEl.value = nextTitle;
      if (prevSelStart !== null && prevSelEnd !== null && prevSelEnd < raw.length) {
        const nextStart = mapCaretAfterAbsorption(
          raw,
          nextTitle,
          prevSelStart,
          absorbed.extractedTokens,
        );
        const nextEnd = mapCaretAfterAbsorption(
          raw,
          nextTitle,
          prevSelEnd,
          absorbed.extractedTokens,
        );
        inputEl.setSelectionRange(nextStart, nextEnd);
      }
      return;
    }

    if (lastAbsorbUndo && raw !== lastAbsorbUndo.expectedTitle) {
      lastAbsorbUndo = null;
    }
    title = raw;
  }

  function onTitleKeydown(event: KeyboardEvent): void {
    if (event.key === 'Backspace' && lastAbsorbUndo) {
      const inputEl = event.currentTarget as HTMLInputElement;
      const selStart = inputEl.selectionStart ?? title.length;
      const selEnd = inputEl.selectionEnd ?? title.length;
      const collapsedAtEnd = selStart === selEnd && selEnd === title.length;

      if (collapsedAtEnd && title === lastAbsorbUndo.expectedTitle) {
        event.preventDefault();
        const undo = lastAbsorbUndo;
        lastAbsorbUndo = null;

        dest = undo.prevDest;
        when = undo.prevWhen;
        deadline = undo.prevDeadline;
        selectedTags = undo.prevTags;
        effortMinutes = undo.prevEffortMinutes;
        title = undo.restoredTitle;
        inputEl.value = undo.restoredTitle;
        return;
      }
    }

    if (
      event.key === 'ArrowDown' &&
      !event.shiftKey &&
      !event.altKey &&
      !event.metaKey &&
      !event.ctrlKey
    ) {
      event.preventDefault();
      notesTextareaEl?.focus();
      return;
    }

    if (event.key === 'Enter' && !event.metaKey && !event.ctrlKey && !event.shiftKey) {
      event.preventDefault();
      void handleCommit(false);
    }
  }

  function onNotesKeydown(event: KeyboardEvent): void {
    if (
      event.key === 'ArrowUp' &&
      !event.shiftKey &&
      !event.altKey &&
      !event.metaKey &&
      !event.ctrlKey
    ) {
      const textarea = event.currentTarget as HTMLTextAreaElement;
      if (textarea.selectionStart === 0 && textarea.selectionEnd === 0) {
        event.preventDefault();
        titleInputEl?.focus();
      }
    }
  }

  function onTitlePaste(event: ClipboardEvent): void {
    const pastedText = event.clipboardData?.getData('text/plain') ?? '';
    if (!pastedText) return;
    const parsedLines = splitPasteLines(pastedText);
    if (parsedLines.length >= 2) {
      event.preventDefault();
      burstLines = parsedLines;
      title = parsedLines[0];
      lastAbsorbUndo = null;
      commitError = null;
    }
  }

  function onNotesInput(event: Event): void {
    notes = (event.currentTarget as HTMLTextAreaElement).value;
    autoGrowNotes();
  }

  async function addChecklistStep(afterIndex?: number): Promise<void> {
    const step: QuickEntryChecklistStep = { id: generateUuid(), text: '', done: false };
    const insertIdx =
      afterIndex === undefined ? checklist.length : Math.min(checklist.length, afterIndex + 1);
    checklist = [...checklist.slice(0, insertIdx), step, ...checklist.slice(insertIdx)];
    await tick();
    const inputs = checklistContainerEl?.querySelectorAll<HTMLInputElement>('.qe-cl-inp');
    inputs?.[insertIdx]?.focus();
  }

  async function removeChecklistStep(index: number, focusPrevious = false): Promise<void> {
    checklist = checklist.filter((_, idx) => idx !== index);
    if (!focusPrevious) return;
    await tick();
    const inputs = checklistContainerEl?.querySelectorAll<HTMLInputElement>('.qe-cl-inp');
    if (inputs && inputs.length > 0) {
      const targetIdx = Math.max(0, index - 1);
      inputs[targetIdx]?.focus();
    } else {
      titleInputEl?.focus();
    }
  }

  function onChecklistKeydown(event: KeyboardEvent, index: number): void {
    if (event.key === 'Enter' && !event.metaKey && !event.ctrlKey) {
      event.preventDefault();
      void addChecklistStep(index);
      return;
    }
    if (event.key === 'Backspace' && checklist[index]?.text === '') {
      event.preventDefault();
      void removeChecklistStep(index, true);
    }
  }

  function toggleTagName(name: string): void {
    const lower = name.toLowerCase();
    if (selectedTags.some((t) => t.toLowerCase() === lower)) {
      selectedTags = selectedTags.filter((t) => t.toLowerCase() !== lower);
    } else {
      selectedTags = [...selectedTags, name];
    }
  }

  function createAndSelectTag(name: string): void {
    const clean = name.trim();
    if (!clean) return;
    const lower = clean.toLowerCase();
    if (!selectedTags.some((t) => t.toLowerCase() === lower)) {
      selectedTags = [...selectedTags, clean];
    }
  }

  function removeTag(name: string): void {
    const lower = name.toLowerCase();
    selectedTags = selectedTags.filter((t) => t.toLowerCase() !== lower);
    if (selectedTags.length === 0 && openPicker === 'tags') {
      closePicker(false);
    }
  }

  function buildCurrentDraft(): QuickEntryDraft {
    return {
      title,
      notes,
      dest: cloneDest(dest),
      when: cloneWhen(when),
      deadline,
      tags: [...selectedTags],
      effortMinutes,
      sourceUrl,
      checklist: checklist.map((step) => ({ ...step })),
    };
  }

  function resetDraftForNextCapture(): void {
    title = '';
    notes = '';
    dest = resolveInitialDest();
    when = null;
    deadline = null;
    selectedTags = [];
    effortMinutes = null;
    sourceUrl = null;
    checklist = [];
    burstLines = [];
    lastAbsorbUndo = null;
    commitError = null;
    openPicker = null;
    activePickerAnchor = null;

    void tick().then(() => {
      autoGrowNotes();
      titleInputEl?.focus();
    });
  }

  async function handleCommit(keepOpen: boolean): Promise<void> {
    if (committing) return;
    const trimmed = title.trim();
    if (!trimmed) {
      if (!keepOpen) {
        onClose();
      }
      return;
    }

    committing = true;
    commitError = null;

    try {
      const result = await commitSingleDraft(buildCurrentDraft(), {
        engine,
        todayIso,
        projects: projectMatchRefs,
        areas: areaMatchRefs,
        knownTags: allKnownTags,
      });

      if (!result) return;

      if (result.createdTags.length > 0) {
        localCreatedTags = [...localCreatedTags, ...result.createdTags];
      }

      sessionCapturedCount += 1;
      onCommitted?.(1);

      if (keepOpen) {
        resetDraftForNextCapture();
      } else {
        onClose();
      }
    } catch (err) {
      commitError = err instanceof Error ? err.message : 'Unable to save to-do';
    } finally {
      committing = false;
    }
  }

  async function handleBurstCreateAll(): Promise<void> {
    if (committing || burstLines.length < 2) return;
    committing = true;
    commitError = null;

    try {
      const result = await commitPasteBurstLines(burstLines, buildCurrentDraft(), {
        engine,
        todayIso,
        projects: projectMatchRefs,
        areas: areaMatchRefs,
        knownTags: allKnownTags,
      });

      if (result.createdTags.length > 0) {
        localCreatedTags = [...localCreatedTags, ...result.createdTags];
      }

      sessionCapturedCount += result.count;
      burstLines = [];
      onCommitted?.(result.count);
      onClose();
    } catch (err) {
      commitError = err instanceof Error ? err.message : 'Unable to create pasted to-dos';
    } finally {
      committing = false;
    }
  }

  async function handleBurstAsChecklist(): Promise<void> {
    if (burstLines.length < 2) return;
    const [firstLine, ...restLines] = burstLines;
    title = firstLine;
    const newSteps: QuickEntryChecklistStep[] = restLines.map((text) => ({
      id: generateUuid(),
      text,
      done: false,
    }));
    checklist = [...checklist, ...newSteps];
    burstLines = [];
    await tick();
    titleInputEl?.focus();
  }

  function findAnchorForPicker(kind: Exclude<QuickEntryPickerKind, null>): HTMLElement | null {
    if (!cardEl) return null;
    const selectorByKind: Record<Exclude<QuickEntryPickerKind, null>, string> = {
      dest: '[data-testid="qe-dest-pill"]',
      when: '[data-testid="qe-when-pill"]',
      deadline: '[data-testid="qe-btn-dl"], [data-testid="qe-tok-dl"] .whisper-main',
      tags: '[data-testid="qe-btn-tags"], [data-testid^="qe-tok-tag-"] .whisper-main',
      effort: '[data-testid="qe-btn-effort"], [data-testid="qe-tok-mins"] .whisper-main',
      link: '[data-testid="qe-btn-link"], [data-testid="qe-tok-link"] .whisper-main',
    };
    return cardEl.querySelector<HTMLElement>(selectorByKind[kind]) ?? cardEl;
  }

  function togglePickerByKeyboard(kind: Exclude<QuickEntryPickerKind, null>): void {
    const anchor = findAnchorForPicker(kind);
    if (anchor) {
      togglePicker(kind, anchor);
    }
  }

  function onCardKeydown(event: KeyboardEvent): void {
    const mod = event.metaKey || event.ctrlKey;
    const key = event.key.toLowerCase();

    if (mod && !event.shiftKey && event.key === 'Enter') {
      event.preventDefault();
      event.stopPropagation();
      void handleCommit(true);
      return;
    }

    if (mod && event.shiftKey && key === 'c') {
      event.preventDefault();
      event.stopPropagation();
      void addChecklistStep();
      return;
    }

    if (mod && !event.shiftKey && !event.altKey) {
      if (key === 's') {
        event.preventDefault();
        event.stopPropagation();
        togglePickerByKeyboard('when');
        return;
      }
      if (key === 't') {
        event.preventDefault();
        event.stopPropagation();
        const isAlreadyToday =
          when !== null &&
          !when.evening_intent &&
          when.planning !== null &&
          typeof when.planning === 'object' &&
          when.planning.scheduled === todayIso;
        when = isAlreadyToday ? null : { planning: { scheduled: todayIso }, evening_intent: false };
        return;
      }
      if (key === 'e') {
        event.preventDefault();
        event.stopPropagation();
        const isAlreadyEvening =
          when !== null &&
          when.evening_intent &&
          when.planning !== null &&
          typeof when.planning === 'object' &&
          when.planning.scheduled === todayIso;
        when = isAlreadyEvening ? null : { planning: { scheduled: todayIso }, evening_intent: true };
        return;
      }
    }

    if (mod && event.shiftKey && !event.altKey) {
      if (key === 'm') {
        event.preventDefault();
        event.stopPropagation();
        togglePickerByKeyboard('dest');
        return;
      }
      if (key === 'd') {
        event.preventDefault();
        event.stopPropagation();
        togglePickerByKeyboard('deadline');
        return;
      }
      if (key === 't') {
        event.preventDefault();
        event.stopPropagation();
        togglePickerByKeyboard('tags');
        return;
      }
      if (key === 'e') {
        event.preventDefault();
        event.stopPropagation();
        togglePickerByKeyboard('effort');
        return;
      }
      if (key === 'l') {
        event.preventDefault();
        event.stopPropagation();
        togglePickerByKeyboard('link');
        return;
      }
    }
  }

  function onWindowKeydown(event: KeyboardEvent): void {
    if (event.key !== 'Escape') return;
    if (event.defaultPrevented) return;
    // FloatingSurface registers on surfaceStack and handles Escape in capture phase.
    // Only dismiss Quick Entry when no sub-picker surface is open.
    if (openPicker !== null || getSurfaceStackSize() > 0) return;
    event.preventDefault();
    onClose();
  }

  function onBackdropPointerdown(event: PointerEvent): void {
    if (justClosedPicker) return;
    if (event.target === event.currentTarget && openPicker === null) {
      onClose();
    }
  }
</script>

<svelte:window onkeydown={onWindowKeydown} />

{#snippet cardBody()}
  <div
    bind:this={cardEl}
    class="qe-card"
    class:qe-mode-standalone={mode === 'standalone-hud'}
    class:qe-mode-sheet={mode === 'mobile-sheet'}
    role="dialog"
    aria-label="Quick Entry"
    aria-modal={mode === 'modal' || mode === 'mobile-sheet' ? 'true' : undefined}
    data-testid="qe-card"
    data-qe-mode={mode}
    tabindex="-1"
    onkeydown={onCardKeydown}
  >
    {#if mode === 'mobile-sheet'}
      <div class="qe-sheet-handle" aria-hidden="true">
        <span></span>
      </div>
    {/if}

    <form
      class="qe-form"
      onsubmit={(event) => {
        event.preventDefault();
        void handleCommit(false);
      }}
    >
      <div class="qe-canvas">
        <div class="qe-row-top">
          <span class="qe-chk-ring" aria-hidden="true"></span>
          <input
            bind:this={titleInputEl}
            value={title}
            type="text"
            class="qe-title"
            data-testid="qe-title"
            placeholder="New To-Do"
            autocomplete="off"
            oninput={onTitleInput}
            onkeydown={onTitleKeydown}
            onpaste={onTitlePaste}
          />
        </div>

        <textarea
          bind:this={notesTextareaEl}
          value={notes}
          rows="1"
          class="qe-notes"
          data-testid="qe-notes"
          placeholder="Notes"
          oninput={onNotesInput}
          onkeydown={onNotesKeydown}
        ></textarea>

        {#if checklist.length > 0}
          <div
            bind:this={checklistContainerEl}
            class="qe-cl-list"
            data-testid="qe-checklist-wrap"
          >
            {#each checklist as step, idx (step.id)}
              <div class="qe-cl-row" data-testid={`qe-cl-row-${idx}`}>
                <span class="qe-cl-dot" aria-hidden="true"></span>
                <input
                  type="text"
                  class="qe-cl-inp"
                  data-testid={`qe-cl-input-${idx}`}
                  value={step.text}
                  placeholder="Checklist step…"
                  autocomplete="off"
                  oninput={(event) => {
                    checklist[idx].text = (event.currentTarget as HTMLInputElement).value;
                  }}
                  onkeydown={(event) => onChecklistKeydown(event, idx)}
                />
                <button
                  type="button"
                  class="qe-cl-rm"
                  data-testid={`qe-cl-rm-${idx}`}
                  aria-label="Remove checklist step"
                  onclick={() => void removeChecklistStep(idx, false)}
                >
                  ×
                </button>
              </div>
            {/each}
          </div>
        {/if}

        {#if burstLines.length >= 2}
          <div class="qe-burst-bar" data-testid="qe-burst-bar" role="region" aria-label="Pasted items">
            <span class="qe-burst-label" data-testid="qe-burst-label">
              ✦ Pasted {burstLines.length} items
            </span>
            <div class="qe-burst-acts">
              <button
                type="button"
                class="qe-burst-primary"
                data-testid="qe-burst-create"
                disabled={committing}
                onclick={() => void handleBurstCreateAll()}
              >
                Create {burstLines.length} to-dos
              </button>
              <button
                type="button"
                class="qe-burst-secondary"
                data-testid="qe-burst-checklist"
                disabled={committing}
                onclick={() => void handleBurstAsChecklist()}
              >
                As checklist
              </button>
              <button
                type="button"
                class="qe-burst-dismiss"
                data-testid="qe-burst-dismiss"
                aria-label="Dismiss paste options"
                onclick={() => (burstLines = [])}
              >
                ×
              </button>
            </div>
          </div>
        {/if}

        {#if commitError}
          <p class="qe-error" role="alert" data-testid="qe-error">{commitError}</p>
        {/if}
      </div>

      <div class="qe-foot" data-testid="qe-foot">
        <div class="qe-pill-bar" data-testid="qe-pill-bar">
          <!-- Quiet monochrome Inbox/destination pill (v58: never blue so Schedule owns blue emphasis) -->
          <button
            type="button"
            class="qe-pill-btn qe-dest-quiet"
            class:is-open={openPicker === 'dest'}
            data-testid="qe-dest-pill"
            title="Move to list (⇧⌘M)"
            aria-expanded={openPicker === 'dest'}
            onclick={(event) => togglePicker('dest', event.currentTarget as HTMLElement)}
          >
            <Icon name={destinationIcon} size={13} />
            <span>{destinationLabel}</span>
          </button>

          <!-- Schedule pill owns primary blue emphasis when active -->
          <button
            type="button"
            class="qe-pill-btn"
            class:filled={when !== null}
            class:is-open={openPicker === 'when'}
            data-testid="qe-when-pill"
            title="Schedule When (⌘S · ⌘T Today · ⌘E Evening)"
            aria-expanded={openPicker === 'when'}
            onclick={(event) => togglePicker('when', event.currentTarget as HTMLElement)}
          >
            <Icon name={whenIcon} size={13} />
            <span>{whenLabel}</span>
          </button>

          <!-- Active Deadline whisper token -->
          {#if deadline}
            <span class="whisper-token" data-testid="qe-tok-dl">
              <button
                type="button"
                class="whisper-main"
                title="Change deadline"
                onclick={(event) => togglePicker('deadline', event.currentTarget as HTMLElement)}
              >
                <Icon name="flag" size={12} />
                <span>{formatHumanDate(deadline, todayIso)}</span>
              </button>
              <button
                type="button"
                class="whisper-x"
                data-testid="qe-clear-dl"
                aria-label="Clear deadline"
                onclick={() => {
                  deadline = null;
                  if (openPicker === 'deadline') closePicker(false);
                }}
              >
                ×
              </button>
            </span>
          {/if}

          <!-- Active Tag whisper tokens -->
          {#each selectedTags as tag (tag)}
            <span class="whisper-token" data-testid={`qe-tok-tag-${tag.toLowerCase()}`}>
              <button
                type="button"
                class="whisper-main"
                title={`Edit tags (#${tag})`}
                onclick={(event) => togglePicker('tags', event.currentTarget as HTMLElement)}
              >
                <span class="whisper-hash">#</span><span>{tag}</span>
              </button>
              <button
                type="button"
                class="whisper-x"
                data-testid={`qe-rm-tag-${tag.toLowerCase()}`}
                aria-label={`Remove #${tag}`}
                onclick={() => removeTag(tag)}
              >
                ×
              </button>
            </span>
          {/each}

          <!-- Active Effort whisper token -->
          {#if effortMinutes}
            <span class="whisper-token" data-testid="qe-tok-mins">
              <button
                type="button"
                class="whisper-main"
                title="Change effort estimate"
                onclick={(event) => togglePicker('effort', event.currentTarget as HTMLElement)}
              >
                <Icon name="clock" size={12} />
                <span>{formatEffortMinutes(effortMinutes)}</span>
              </button>
              <button
                type="button"
                class="whisper-x"
                data-testid="qe-clear-mins"
                aria-label="Clear effort"
                onclick={() => {
                  effortMinutes = null;
                  if (openPicker === 'effort') closePicker(false);
                }}
              >
                ×
              </button>
            </span>
          {/if}

          <!-- Active Link whisper token -->
          {#if sourceUrl}
            <span class="whisper-token" data-testid="qe-tok-link" title={sourceUrl}>
              <button
                type="button"
                class="whisper-main"
                onclick={(event) => togglePicker('link', event.currentTarget as HTMLElement)}
              >
                <Icon name="paperclip" size={12} />
                <span>{formatSourceUrlLabel(sourceUrl)}</span>
              </button>
              <button
                type="button"
                class="whisper-x"
                data-testid="qe-clear-link"
                aria-label="Remove source link"
                onclick={() => {
                  sourceUrl = null;
                  if (openPicker === 'link') closePicker(false);
                }}
              >
                ×
              </button>
            </span>
          {/if}

          <span class="qe-pill-spacer" aria-hidden="true"></span>

          <!-- Subtle ghost triggers (v58: deduplicate Deadline/Tag/Effort/Link automatically once set) -->
          {#if !deadline}
            <button
              type="button"
              class="ghost-meta-btn"
              class:is-open={openPicker === 'deadline'}
              data-testid="qe-btn-dl"
              title="Set deadline (⇧⌘D)"
              aria-label="Set deadline"
              onclick={(event) => togglePicker('deadline', event.currentTarget as HTMLElement)}
            >
              <Icon name="flag" size={14} />
            </button>
          {/if}

          <button
            type="button"
            class="ghost-meta-btn"
            class:is-open={checklist.length > 0}
            data-testid="qe-btn-checklist"
            title="Add checklist step (⇧⌘C)"
            aria-label="Add checklist step"
            onclick={() => void addChecklistStep()}
          >
            <Icon name="checklist" size={14} />
          </button>

          {#if selectedTags.length === 0}
            <button
              type="button"
              class="ghost-meta-btn"
              class:is-open={openPicker === 'tags'}
              data-testid="qe-btn-tags"
              title="Add tags (⇧⌘T)"
              aria-label="Add tags"
              onclick={(event) => togglePicker('tags', event.currentTarget as HTMLElement)}
            >
              <Icon name="tag" size={14} />
            </button>
          {/if}

          {#if !effortMinutes}
            <button
              type="button"
              class="ghost-meta-btn"
              class:is-open={openPicker === 'effort'}
              data-testid="qe-btn-effort"
              title="Estimate effort (⇧⌘E)"
              aria-label="Estimate effort"
              onclick={(event) => togglePicker('effort', event.currentTarget as HTMLElement)}
            >
              <Icon name="clock" size={14} />
            </button>
          {/if}

          {#if !sourceUrl}
            <button
              type="button"
              class="ghost-meta-btn"
              class:is-open={openPicker === 'link'}
              data-testid="qe-btn-link"
              title="Attach source link (⇧⌘L)"
              aria-label="Attach source link"
              onclick={(event) => togglePicker('link', event.currentTarget as HTMLElement)}
            >
              <Icon name="paperclip" size={14} />
            </button>
          {/if}
        </div>

        <div class="qe-foot-acts">
          <span class="qe-kbd-hint">⌘S when · ⇧⌘M list · ⌘↵ next · ↵ save</span>

          {#if sessionCapturedCount > 0}
            <span class="qe-session-chip" data-testid="qe-session-chip" role="status" aria-live="polite">
              ✓ {sessionCapturedCount} captured
            </span>
          {/if}

          <button
            type="button"
            class="qe-next-btn"
            data-testid="qe-save-next"
            title="Save & capture another (⌘↵)"
            disabled={committing || !hasTitle}
            onclick={() => void handleCommit(true)}
          >
            + Next
          </button>

          <button
            type="submit"
            class="qe-save-btn"
            data-testid="qe-save"
            disabled={committing || !hasTitle}
          >
            Save
          </button>
        </div>
      </div>
    </form>
  </div>

  <!-- Anchored sub-pickers wrapped in FloatingSurface so Quick Entry card never stretches -->
  <DestinationPicker
    open={openPicker === 'dest'}
    anchor={activePickerAnchor}
    forceMode={pickerForceMode}
    currentDest={dest}
    projects={snapshot.projects}
    areas={snapshot.areas}
    {headings}
    onSelect={(nextDest) => {
      dest = nextDest;
    }}
    onClose={() => closePicker(true)}
  />

  <WhenPicker
    open={openPicker === 'when'}
    anchor={activePickerAnchor}
    forceMode={pickerForceMode}
    {todayIso}
    currentWhen={when}
    onSelect={(nextWhen) => {
      when = nextWhen;
    }}
    onClose={() => closePicker(true)}
  />

  <DeadlinePicker
    open={openPicker === 'deadline'}
    anchor={activePickerAnchor}
    forceMode={pickerForceMode}
    {todayIso}
    currentDeadline={deadline}
    onSelect={(nextDl) => {
      deadline = nextDl;
    }}
    onClose={() => closePicker(true)}
  />

  <TagPicker
    open={openPicker === 'tags'}
    anchor={activePickerAnchor}
    forceMode={pickerForceMode}
    availableTags={availableTagNames}
    {selectedTags}
    onToggleTag={toggleTagName}
    onCreateTag={createAndSelectTag}
    onClose={() => closePicker(true)}
  />

  <EffortPicker
    open={openPicker === 'effort'}
    anchor={activePickerAnchor}
    forceMode={pickerForceMode}
    currentMinutes={effortMinutes}
    onChange={(nextMins) => {
      effortMinutes = nextMins;
    }}
    onClose={() => closePicker(true)}
  />

  <LinkPicker
    open={openPicker === 'link'}
    anchor={activePickerAnchor}
    forceMode={pickerForceMode}
    currentUrl={sourceUrl}
    onApply={(nextUrl) => {
      sourceUrl = nextUrl;
    }}
    onClose={() => closePicker(true)}
  />
{/snippet}

{#if mode === 'modal'}
  <div
    class="qe-backdrop"
    data-testid="qe-backdrop"
    role="presentation"
    onpointerdown={onBackdropPointerdown}
  >
    {@render cardBody()}
  </div>
{:else if mode === 'mobile-sheet'}
  <div
    class="qe-sheet-backdrop"
    data-testid="qe-backdrop"
    role="presentation"
    onpointerdown={onBackdropPointerdown}
  >
    {@render cardBody()}
  </div>
{:else}
  {@render cardBody()}
{/if}

<style>
  .qe-backdrop {
    position: fixed;
    inset: 0;
    z-index: 40;
    display: grid;
    place-items: center;
    padding: 20px;
    background: var(--scrim);
    backdrop-filter: blur(3px);
    -webkit-backdrop-filter: blur(3px);
  }

  .qe-sheet-backdrop {
    position: fixed;
    inset: 0;
    z-index: 40;
    display: flex;
    align-items: flex-end;
    justify-content: center;
    background: var(--scrim);
    backdrop-filter: blur(3px);
    -webkit-backdrop-filter: blur(3px);
  }

  .qe-card {
    width: min(548px, calc(100vw - 24px));
    background: var(--card);
    color: var(--ink);
    border: 1px solid var(--popover-border);
    border-radius: 15px;
    box-shadow:
      0 26px 64px -14px rgba(15, 23, 42, 0.28),
      0 2px 10px rgba(15, 23, 42, 0.07);
    overflow: visible;
    outline: none;
  }

  .qe-card.qe-mode-standalone {
    width: 100%;
    box-shadow:
      0 6px 18px -4px rgba(0, 0, 0, 0.36),
      0 1px 3px rgba(0, 0, 0, 0.22);
  }

  .qe-card.qe-mode-sheet {
    width: 100%;
    max-width: 100%;
    border-radius: 22px 22px 0 0;
    border-left: 0;
    border-right: 0;
    border-bottom: 0;
    padding-bottom: env(safe-area-inset-bottom, 0px);
  }

  .qe-sheet-handle {
    display: flex;
    justify-content: center;
    padding: 8px 0 2px;
  }

  .qe-sheet-handle span {
    width: 36px;
    height: 4px;
    border-radius: 999px;
    background: var(--track);
  }

  .qe-form {
    display: flex;
    flex-direction: column;
  }

  .qe-canvas {
    padding: 18px 20px 12px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .qe-row-top {
    display: flex;
    align-items: center;
    gap: 11px;
  }

  .qe-chk-ring {
    width: 17px;
    height: 17px;
    border-radius: 5px;
    border: 1.6px solid var(--muted-faint);
    flex: none;
    margin-top: 1px;
    opacity: 0.78;
  }

  .qe-title {
    flex: 1;
    min-width: 0;
    font-size: 16.5px;
    font-weight: 600;
    letter-spacing: -0.01em;
    border: 0;
    outline: none;
    background: transparent;
    color: var(--ink);
    padding: 2px 0;
    margin: 0;
  }

  .qe-title:focus-visible {
    outline: none;
  }

  .qe-title::placeholder {
    color: var(--muted-faint);
    font-weight: 500;
  }

  .qe-notes {
    margin: 2px 0 4px 28px;
    width: calc(100% - 28px);
    padding: 2px 0;
    min-height: 28px;
    border: 0;
    outline: none;
    background: transparent;
    font-size: 14px;
    line-height: 1.5;
    color: var(--ink-soft);
    resize: none;
    overflow-y: auto;
  }

  .qe-notes:focus-visible {
    outline: none;
  }

  .qe-notes::placeholder {
    color: var(--muted-faint);
  }

  .qe-cl-list {
    margin: 2px 0 6px 28px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .qe-cl-row {
    display: flex;
    align-items: center;
    gap: 7px;
  }

  .qe-cl-dot {
    width: 12px;
    height: 12px;
    border-radius: 50%;
    border: 1.4px solid var(--muted-faint);
    flex: none;
  }

  .qe-cl-inp {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: none;
    background: transparent;
    font-size: 13px;
    color: var(--ink);
    padding: 2px 0;
    margin: 0;
  }

  .qe-cl-inp:focus-visible {
    outline: none;
  }

  .qe-cl-rm {
    font-size: 13px;
    line-height: 1;
    color: var(--muted-faint);
    padding: 2px 5px;
    border-radius: 5px;
  }

  .qe-cl-rm:hover {
    color: var(--danger);
  }

  .qe-burst-bar {
    margin: 4px 0 2px 28px;
    padding: 6px 10px;
    border-radius: 9px;
    background: var(--accent-soft);
    border: 1px solid var(--line);
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
    font-size: 12px;
    color: var(--ink);
  }

  .qe-burst-label {
    font-weight: 560;
    white-space: nowrap;
  }

  .qe-burst-acts {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }

  .qe-burst-primary {
    padding: 3px 9px;
    border-radius: 6px;
    font-size: 11.5px;
    font-weight: 620;
    background: var(--accent);
    color: #ffffff;
    white-space: nowrap;
  }

  .qe-burst-secondary {
    padding: 3px 9px;
    border-radius: 6px;
    font-size: 11.5px;
    font-weight: 560;
    background: var(--card);
    color: var(--ink);
    border: 1px solid var(--card-border);
    white-space: nowrap;
  }

  .qe-burst-dismiss {
    padding: 2px 5px;
    font-size: 13px;
    color: var(--muted);
    line-height: 1;
  }

  .qe-error {
    margin: 4px 0 0 28px;
    font-size: 12px;
    font-weight: 540;
    color: var(--danger);
  }

  .qe-foot {
    padding: 10px 18px 12px;
    border-top: 1px solid var(--line-soft);
    background: transparent;
    display: flex;
    flex-direction: column;
    gap: 10px;
    position: relative;
  }

  .qe-pill-bar {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }

  .qe-pill-spacer {
    flex: 1;
    min-width: 4px;
  }

  .qe-pill-btn {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 27px;
    padding: 0 10px;
    border-radius: 999px;
    font-size: 12px;
    font-weight: 540;
    color: var(--muted);
    background: var(--line-soft);
    border: 1px solid transparent;
    white-space: nowrap;
  }

  .qe-pill-btn:hover {
    border-color: var(--card-border);
    color: var(--ink);
  }

  .qe-pill-btn.qe-dest-quiet {
    background: var(--line-soft);
    color: var(--ink-soft);
    font-weight: 540;
  }

  .qe-pill-btn.filled {
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 580;
  }

  .qe-pill-btn.is-open {
    border-color: var(--card-border);
  }

  .whisper-token {
    display: inline-flex;
    align-items: center;
    height: 26px;
    border-radius: 999px;
    background: var(--line-soft);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    font-size: 11.5px;
    font-weight: 540;
    overflow: hidden;
  }

  .whisper-main {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 100%;
    padding: 0 4px 0 8px;
    border-radius: 0;
    color: inherit;
    font-size: inherit;
    font-weight: inherit;
    white-space: nowrap;
  }

  .whisper-main:hover {
    background: transparent;
    color: var(--ink);
  }

  .whisper-hash {
    opacity: 0.55;
  }

  .whisper-x {
    display: inline-grid;
    place-items: center;
    height: 100%;
    padding: 0 7px 0 3px;
    border-radius: 0;
    font-size: 12px;
    line-height: 1;
    color: var(--muted-faint);
  }

  .whisper-x:hover {
    background: transparent;
    color: var(--danger);
  }

  .ghost-meta-btn {
    width: 27px;
    height: 27px;
    padding: 0;
    display: inline-grid;
    place-items: center;
    border-radius: 7px;
    color: var(--muted);
    background: transparent;
    border: 1px solid transparent;
    flex: none;
  }

  .ghost-meta-btn:hover {
    color: var(--ink);
    background: var(--row-hover);
  }

  .ghost-meta-btn.is-open {
    color: var(--accent);
    background: var(--accent-soft);
  }

  .qe-foot-acts {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    width: 100%;
  }

  .qe-kbd-hint {
    font-size: 11px;
    color: var(--muted-faint);
    margin-right: auto;
    letter-spacing: 0.01em;
    white-space: nowrap;
  }

  .qe-session-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 620;
    background: rgba(16, 185, 129, 0.14);
    color: var(--mint);
    white-space: nowrap;
  }

  .qe-next-btn {
    height: 30px;
    padding: 0 11px;
    border-radius: 8px;
    font-size: 12px;
    font-weight: 560;
    color: var(--ink-soft);
    background: var(--line-soft);
    border: 1px solid var(--line);
    white-space: nowrap;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .qe-next-btn:hover:not(:disabled) {
    border-color: var(--card-border);
    color: var(--ink);
  }

  .qe-save-btn {
    height: 30px;
    padding: 0 16px;
    border-radius: 8px;
    font-size: 12.5px;
    font-weight: 620;
    background: var(--accent);
    color: #ffffff;
    white-space: nowrap;
    box-shadow: 0 1px 2px rgba(15, 23, 42, 0.1);
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .qe-save-btn:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 88%, #000000);
  }

  @media (max-width: 780px) {
    .qe-card.qe-mode-sheet .qe-pill-btn {
      min-height: 34px;
      padding: 0 12px;
      font-size: 13px;
    }

    .qe-card.qe-mode-sheet .ghost-meta-btn {
      width: 34px;
      height: 34px;
    }

    .qe-card.qe-mode-sheet .qe-next-btn,
    .qe-card.qe-mode-sheet .qe-save-btn {
      min-height: 38px;
      padding: 0 14px;
      font-size: 13px;
    }

    .qe-kbd-hint {
      display: none;
    }
  }
</style>
