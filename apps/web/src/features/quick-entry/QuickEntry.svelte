<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import type { EngineClient, ViewSnapshot } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import { getSurfaceStackSize, registerSurfaceLayer } from '../../lib/ui/surfaceStack';
  import { commitPasteBurstLines, commitSingleDraft, generateUuid } from './commit';
  import {
    cloneQuickEntryDest,
    cloneQuickEntryWhen,
    resolveInitialContextDest,
    resolveInitialContextTags,
    resolveInitialContextWhen,
    sanitizeSingleLineTitle,
  } from './context';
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

  const TITLE_MAX_HEIGHT = 180;

  function resolveInitialTitle(): string {
    return sanitizeSingleLineTitle(initialContext?.title ?? '');
  }

  function resolveInitialNotes(): string {
    return initialContext?.notes ?? '';
  }

  function resolveInitialDest(): QuickEntryDefaultDest {
    return resolveInitialContextDest(initialContext);
  }

  function resolveInitialWhen(): QuickEntryWhen | null {
    return resolveInitialContextWhen(initialContext, todayIso);
  }

  function resolveInitialTags(): string[] {
    return resolveInitialContextTags(initialContext, initialKnownTags);
  }

  function resolveInitialUrl(): string | null {
    if (!initialContext?.sourceUrl) return null;
    const checked = sanitizeSourceUrl(initialContext.sourceUrl);
    return checked.ok ? checked.url : null;
  }

  function computeInitialContextKey(): string {
    return JSON.stringify({
      title: initialContext?.title ?? null,
      notes: initialContext?.notes ?? null,
      sourceUrl: initialContext?.sourceUrl ?? null,
      defaultDest: initialContext?.defaultDest ?? null,
      projectId: initialContext?.projectId ?? null,
      headingId: initialContext?.headingId ?? null,
      areaId: initialContext?.areaId ?? null,
      when: initialContext?.when ?? null,
      inToday: initialContext?.inToday ?? null,
      evening: initialContext?.evening ?? null,
      tagIds: initialContext?.tagIds ?? null,
      tags: initialContext?.tags ?? null,
    });
  }

  let title = $state(resolveInitialTitle());
  let notes = $state(resolveInitialNotes());
  let dest = $state<QuickEntryDefaultDest>(resolveInitialDest());
  let when = $state<QuickEntryWhen | null>(resolveInitialWhen());
  let deadline = $state<string | null>(null);
  let selectedTags = $state<string[]>(resolveInitialTags());
  let effortMinutes = $state<number | null>(null);
  let sourceUrl = $state<string | null>(resolveInitialUrl());
  let checklist = $state<QuickEntryChecklistStep[]>([]);
  let lastAppliedContextKey = computeInitialContextKey();

  let sessionCapturedCount = $state(0);
  let burstLines = $state<string[]>([]);
  let committing = $state(false);
  let commitError = $state<string | null>(null);
  let lastAbsorbUndo = $state<AbsorbedUndoRecord | null>(null);
  let localCreatedTags = $state<QuickEntryTagOption[]>([]);

  let openPicker = $state<QuickEntryPickerKind>(null);
  let activePickerAnchor = $state<HTMLElement | null>(null);
  let justClosedPicker = false;

  let titleInputEl = $state<HTMLTextAreaElement | null>(null);
  let notesTextareaEl = $state<HTMLTextAreaElement | null>(null);
  let checklistContainerEl = $state<HTMLDivElement | null>(null);
  let cardEl = $state<HTMLDivElement | null>(null);

  const initialPreviouslyFocused =
    typeof document !== 'undefined' && document.activeElement instanceof HTMLElement
      ? document.activeElement
      : null;
  let modalLayerDepth = $state<number | null>(null);
  const modalZIndex = $derived(modalLayerDepth === null ? 40 : 44 + modalLayerDepth * 2);

  $effect(() => {
    onPickerOpenChange?.(openPicker !== null);
  });

  $effect(() => {
    if (mode !== 'modal' || typeof window === 'undefined') return;

    const registration = registerSurfaceLayer({
      id: Symbol('QuickEntryModal'),
      close: () => {
        if (justClosedPicker || openPicker !== null) return;
        onClose();
      },
      onEscape: () => {
        if (openPicker !== null) return;
        onClose();
      },
      containsTarget: (target) =>
        target instanceof Node && cardEl !== null && cardEl.contains(target),
      containsAnchor: () => false,
    });
    modalLayerDepth = registration.getDepth();

    return () => {
      registration.unregister();
      modalLayerDepth = null;
      if (
        initialPreviouslyFocused &&
        typeof document !== 'undefined' &&
        document.contains(initialPreviouslyFocused)
      ) {
        const active = document.activeElement;
        if (active === null || active === document.body || cardEl?.contains(active)) {
          initialPreviouslyFocused.focus();
        }
      }
    };
  });

  $effect(() => {
    const nextContextKey = computeInitialContextKey();
    if (nextContextKey === lastAppliedContextKey) return;
    lastAppliedContextKey = nextContextKey;

    untrack(() => {
      title = resolveInitialTitle();
      notes = resolveInitialNotes();
      dest = resolveInitialDest();
      when = resolveInitialWhen();
      deadline = null;
      selectedTags = resolveInitialTags();
      effortMinutes = null;
      sourceUrl = resolveInitialUrl();
      checklist = [];
      burstLines = [];
      lastAbsorbUndo = null;
      commitError = null;
      openPicker = null;
      activePickerAnchor = null;

      void tick().then(() => {
        autoGrowTitle();
        autoGrowNotes();
      });
    });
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

  function autoGrowTitle(): void {
    if (!titleInputEl) return;
    titleInputEl.style.height = 'auto';
    if (!titleInputEl.value) {
      titleInputEl.style.height = '';
      titleInputEl.style.overflowY = 'hidden';
      return;
    }
    const scrollHeight = titleInputEl.scrollHeight;
    if (scrollHeight > 0) {
      const nextHeight = Math.min(TITLE_MAX_HEIGHT, scrollHeight);
      titleInputEl.style.height = `${nextHeight}px`;
      titleInputEl.style.overflowY = scrollHeight > TITLE_MAX_HEIGHT ? 'auto' : 'hidden';
    } else {
      titleInputEl.style.height = '';
      titleInputEl.style.overflowY = 'hidden';
    }
  }

  function autoGrowNotes(): void {
    if (!notesTextareaEl) return;
    notesTextareaEl.style.height = 'auto';
    const nextHeight = Math.max(28, Math.min(180, notesTextareaEl.scrollHeight));
    notesTextareaEl.style.height = `${nextHeight}px`;
  }

  onMount(() => {
    titleInputEl?.focus();
    autoGrowTitle();
    autoGrowNotes();

    let rafId: number | null = null;
    if (typeof requestAnimationFrame === 'function') {
      rafId = requestAnimationFrame(() => {
        rafId = null;
        autoGrowTitle();
      });
    }

    let titleResizeObserver: ResizeObserver | null = null;
    if (titleInputEl && typeof ResizeObserver !== 'undefined') {
      titleResizeObserver = new ResizeObserver(() => {
        autoGrowTitle();
      });
      titleResizeObserver.observe(titleInputEl);
    }

    return () => {
      if (rafId !== null && typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(rafId);
      }
      titleResizeObserver?.disconnect();
      titleResizeObserver = null;
    };
  });

  function focusTitle(): void {
    void tick().then(() => titleInputEl?.focus());
  }

  function cloneDest(d: QuickEntryDefaultDest): QuickEntryDefaultDest {
    return cloneQuickEntryDest(d);
  }

  function cloneWhen(w: QuickEntryWhen | null): QuickEntryWhen | null {
    return cloneQuickEntryWhen(w);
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
    const inputEl = event.currentTarget as HTMLTextAreaElement;
    const rawInput = inputEl.value;
    const hadNewlines = /[\r\n]/.test(rawInput);
    const raw = hadNewlines ? sanitizeSingleLineTitle(rawInput) : rawInput;
    const prevSelStart = inputEl.selectionStart;
    const prevSelEnd = inputEl.selectionEnd;
    commitError = null;

    if (hadNewlines) {
      inputEl.value = raw;
      if (prevSelStart !== null && prevSelEnd !== null) {
        const clampedStart = Math.min(raw.length, prevSelStart);
        const clampedEnd = Math.min(raw.length, prevSelEnd);
        inputEl.setSelectionRange(clampedStart, clampedEnd);
      }
    }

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
      autoGrowTitle();
      return;
    }

    if (lastAbsorbUndo && raw !== lastAbsorbUndo.expectedTitle) {
      lastAbsorbUndo = null;
    }
    title = raw;
    autoGrowTitle();
  }

  function onTitleKeydown(event: KeyboardEvent): void {
    const inputEl = event.currentTarget as HTMLTextAreaElement;

    if (event.key === 'Backspace' && lastAbsorbUndo) {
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
        autoGrowTitle();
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
      const selStart = inputEl.selectionStart ?? title.length;
      const selEnd = inputEl.selectionEnd ?? title.length;
      const isAtEnd = selStart === selEnd && selEnd === title.length;
      const isSingleLine = !inputEl.scrollHeight || inputEl.scrollHeight <= 36;
      if (isAtEnd || isSingleLine) {
        event.preventDefault();
        notesTextareaEl?.focus();
        return;
      }
    }

    if (event.key === 'Enter') {
      if (event.isComposing || event.keyCode === 229) {
        return;
      }
      event.preventDefault();
      if (event.metaKey || event.ctrlKey) {
        return;
      }
      if (event.shiftKey && !event.altKey) {
        notesTextareaEl?.focus();
        return;
      }
      if (!event.shiftKey && !event.altKey && openPicker === null) {
        void handleCommit(false);
      }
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
    const inputEl = event.currentTarget as HTMLTextAreaElement;
    const parsedLines = splitPasteLines(pastedText);

    if (parsedLines.length >= 2) {
      event.preventDefault();
      burstLines = parsedLines;
      title = parsedLines[0];
      inputEl.value = parsedLines[0];
      autoGrowTitle();
      lastAbsorbUndo = null;
      commitError = null;
      return;
    }

    if (/[\r\n]/.test(pastedText)) {
      event.preventDefault();
      const selStart = inputEl.selectionStart ?? title.length;
      const selEnd = inputEl.selectionEnd ?? title.length;
      const normalized = sanitizeSingleLineTitle(pastedText);
      const nextRaw = `${title.slice(0, selStart)}${normalized}${title.slice(selEnd)}`;
      const nextCaret = selStart + normalized.length;
      title = nextRaw;
      inputEl.value = nextRaw;
      inputEl.setSelectionRange(nextCaret, nextCaret);
      lastAbsorbUndo = null;
      commitError = null;
      autoGrowTitle();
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
    when = resolveInitialWhen();
    deadline = null;
    selectedTags = resolveInitialContextTags(initialContext, allKnownTags);
    effortMinutes = null;
    sourceUrl = null;
    checklist = [];
    burstLines = [];
    lastAbsorbUndo = null;
    commitError = null;
    openPicker = null;
    activePickerAnchor = null;

    if (titleInputEl) {
      titleInputEl.value = '';
      autoGrowTitle();
    }

    void tick().then(() => {
      autoGrowTitle();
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
    autoGrowTitle();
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
    if (event.isComposing || event.keyCode === 229) return;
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
    // Only dismiss Quick Entry when no sub-picker surface is open above it.
    const maxAllowedStackSize = modalLayerDepth === null ? 0 : modalLayerDepth + 1;
    if (openPicker !== null || getSurfaceStackSize() > maxAllowedStackSize) return;
    event.preventDefault();
    onClose();
  }

  function onBackdropPointerdown(event: PointerEvent): void {
    if (modalLayerDepth !== null) return;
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
          <textarea
            bind:this={titleInputEl}
            value={title}
            rows="1"
            class="qe-title"
            data-testid="qe-title"
            placeholder="New To-Do"
            autocomplete="off"
            oninput={onTitleInput}
            onkeydown={onTitleKeydown}
            onpaste={onTitlePaste}
          ></textarea>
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
              <Icon name="layers" size={12} />
              <span>Pasted {burstLines.length} items</span>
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
            class:has-dest={dest !== 'inbox'}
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
            class:evening={Boolean(when?.evening_intent)}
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
            <span>+ Next</span>
            <span class="qe-btn-kbd" aria-hidden="true">⌘↵</span>
          </button>

          <button
            type="submit"
            class="qe-save-btn"
            data-testid="qe-save"
            title="Save task (↵)"
            disabled={committing || !hasTitle}
          >
            <span>Save</span>
            <span class="qe-btn-kbd qe-btn-kbd-primary" aria-hidden="true">↵</span>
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
    style:z-index={modalZIndex}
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
  @keyframes qe-fade-in {
    from {
      opacity: 0;
    }
    to {
      opacity: 1;
    }
  }

  @keyframes qe-card-in {
    from {
      opacity: 0;
      transform: translateY(6px) scale(0.985);
    }
    to {
      opacity: 1;
      transform: translateY(0) scale(1);
    }
  }

  @keyframes qe-sheet-in {
    from {
      transform: translateY(16px);
      opacity: 0.94;
    }
    to {
      transform: translateY(0);
      opacity: 1;
    }
  }

  .qe-backdrop {
    position: fixed;
    inset: 0;
    z-index: 40;
    display: grid;
    place-items: center;
    padding: 20px 16px 10vh;
    background: var(--scrim);
    backdrop-filter: blur(4px);
    -webkit-backdrop-filter: blur(4px);
    animation: qe-fade-in 120ms ease-out;
  }

  .qe-sheet-backdrop {
    position: fixed;
    inset: 0;
    z-index: 40;
    display: flex;
    align-items: flex-end;
    justify-content: center;
    background: var(--scrim);
    backdrop-filter: blur(4px);
    -webkit-backdrop-filter: blur(4px);
    animation: qe-fade-in 140ms ease-out;
  }

  .qe-card {
    width: min(560px, calc(100vw - 32px));
    background: var(--card);
    color: var(--ink);
    border: 1px solid var(--popover-border);
    border-radius: 16px;
    box-shadow: var(--popover-shadow);
    overflow: visible;
    outline: none;
    animation: qe-card-in 150ms cubic-bezier(0.2, 0.8, 0.2, 1);
  }

  .qe-card.qe-mode-standalone {
    width: 100%;
    max-width: 560px;
    border-radius: 16px;
    box-shadow: var(--card-shadow);
    animation: none;
  }

  .qe-card.qe-mode-sheet {
    width: 100%;
    max-width: 100%;
    border-radius: 22px 22px 0 0;
    border-left: 0;
    border-right: 0;
    border-bottom: 0;
    padding-bottom: env(safe-area-inset-bottom, 0px);
    animation: qe-sheet-in 180ms cubic-bezier(0.2, 0.8, 0.2, 1);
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
    padding: 20px 20px 14px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .qe-row-top {
    display: flex;
    align-items: flex-start;
    gap: 11px;
  }

  .qe-chk-ring {
    width: 17px;
    height: 17px;
    border-radius: 5px;
    border: 1.6px solid var(--check);
    flex: none;
    margin-top: 5px;
    opacity: 0.88;
    transition:
      border-color 140ms ease,
      opacity 140ms ease;
  }

  .qe-row-top:focus-within .qe-chk-ring {
    border-color: var(--accent);
    opacity: 1;
  }

  .qe-title {
    display: block;
    flex: 1;
    min-width: 0;
    width: 100%;
    font-family: inherit;
    font-size: 16.5px;
    font-weight: 600;
    line-height: 1.42;
    letter-spacing: -0.012em;
    border: 0;
    outline: none;
    background: transparent;
    color: var(--ink);
    padding: 2px 0;
    margin: 0;
    resize: none;
    overflow-x: hidden;
    overflow-y: hidden;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    word-break: break-word;
    min-height: 27px;
    max-height: 180px;
  }

  .qe-title:focus-visible {
    outline: none;
  }

  .qe-title::placeholder {
    color: var(--muted-faint);
    font-weight: 500;
  }

  .qe-notes {
    margin: 0 0 2px 28px;
    width: calc(100% - 28px);
    padding: 2px 0;
    min-height: 28px;
    border: 0;
    outline: none;
    background: transparent;
    font-family: inherit;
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
    margin: 2px 0 4px 28px;
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .qe-cl-row {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .qe-cl-dot {
    width: 12px;
    height: 12px;
    border-radius: 50%;
    border: 1.4px solid var(--check);
    flex: none;
  }

  .qe-cl-inp {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: none;
    background: transparent;
    font-family: inherit;
    font-size: 13.5px;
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
    padding: 2px 6px;
    border-radius: 5px;
    transition:
      color 120ms ease,
      background-color 120ms ease;
  }

  .qe-cl-rm:hover {
    color: var(--danger);
    background: var(--danger-soft);
  }

  .qe-cl-rm:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }

  .qe-burst-bar {
    margin: 4px 0 2px 28px;
    padding: 7px 10px;
    border-radius: 10px;
    background: var(--accent-soft);
    border: 1px solid color-mix(in srgb, var(--accent) 22%, var(--line));
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
    font-size: 12px;
    color: var(--ink);
  }

  .qe-burst-label {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-weight: 560;
    white-space: nowrap;
  }

  .qe-burst-acts {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }

  .qe-burst-primary {
    padding: 4px 10px;
    border-radius: 7px;
    font-size: 11.5px;
    font-weight: 620;
    background: var(--accent);
    color: #ffffff;
    white-space: nowrap;
  }

  .qe-burst-primary:hover:not(:disabled) {
    background: var(--accent);
    filter: brightness(0.94);
  }

  .qe-burst-secondary {
    padding: 4px 10px;
    border-radius: 7px;
    font-size: 11.5px;
    font-weight: 560;
    background: var(--card);
    color: var(--ink);
    border: 1px solid var(--card-border);
    white-space: nowrap;
  }

  .qe-burst-dismiss {
    padding: 2px 6px;
    font-size: 13px;
    color: var(--muted);
    line-height: 1;
    border-radius: 5px;
  }

  .qe-burst-dismiss:hover {
    color: var(--ink);
    background: var(--row-hover);
  }

  .qe-error {
    margin: 4px 0 0 28px;
    font-size: 12px;
    font-weight: 540;
    color: var(--danger);
  }

  .qe-foot {
    padding: 11px 18px 13px;
    border-top: 1px solid var(--line);
    background: color-mix(in srgb, var(--rail) 46%, var(--card));
    border-radius: 0 0 15px 15px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    position: relative;
  }

  .qe-card.qe-mode-sheet .qe-foot {
    border-radius: 0;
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
    height: 28px;
    padding: 0 10px;
    border-radius: 999px;
    font-size: 12px;
    font-weight: 540;
    color: var(--muted);
    background: var(--card);
    border: 1px solid var(--line);
    white-space: nowrap;
    transition:
      border-color 120ms ease,
      color 120ms ease,
      background-color 120ms ease;
  }

  .qe-pill-btn:hover {
    border-color: var(--card-border);
    color: var(--ink);
    background: var(--line-soft);
  }

  .qe-pill-btn:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }

  .qe-pill-btn.qe-dest-quiet {
    background: var(--card);
    color: var(--ink-soft);
    font-weight: 540;
  }

  .qe-pill-btn.qe-dest-quiet.has-dest {
    background: var(--line-soft);
    border-color: var(--card-border);
    color: var(--ink);
    font-weight: 560;
  }

  .qe-pill-btn.filled {
    background: var(--accent-soft);
    border-color: color-mix(in srgb, var(--accent) 28%, transparent);
    color: var(--accent);
    font-weight: 580;
  }

  .qe-pill-btn.filled:hover {
    background: color-mix(in srgb, var(--accent) 16%, transparent);
    border-color: color-mix(in srgb, var(--accent) 42%, transparent);
    color: var(--accent);
  }

  .qe-pill-btn.filled.evening {
    background: var(--twilight-glow);
    border-color: var(--twilight-border);
    color: var(--moon);
  }

  .qe-pill-btn.is-open {
    border-color: var(--focus);
  }

  .whisper-token {
    display: inline-flex;
    align-items: center;
    height: 28px;
    border-radius: 999px;
    background: var(--card);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    font-size: 11.5px;
    font-weight: 540;
    overflow: hidden;
    transition: border-color 120ms ease;
  }

  .whisper-token:hover {
    border-color: var(--card-border);
  }

  .whisper-main {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 100%;
    padding: 0 4px 0 9px;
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

  .whisper-main:focus-visible,
  .whisper-x:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: -2px;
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
    transition: color 120ms ease;
  }

  .whisper-x:hover {
    background: transparent;
    color: var(--danger);
  }

  .ghost-meta-btn {
    width: 28px;
    height: 28px;
    padding: 0;
    display: inline-grid;
    place-items: center;
    border-radius: 8px;
    color: var(--muted);
    background: transparent;
    border: 1px solid transparent;
    flex: none;
    transition:
      color 120ms ease,
      background-color 120ms ease,
      border-color 120ms ease;
  }

  .ghost-meta-btn:hover {
    color: var(--ink);
    background: var(--row-hover);
  }

  .ghost-meta-btn:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }

  .ghost-meta-btn.is-open {
    color: var(--accent);
    background: var(--accent-soft);
    border-color: color-mix(in srgb, var(--accent) 24%, transparent);
  }

  .qe-foot-acts {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    width: 100%;
  }

  .qe-session-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 620;
    background: var(--mint-soft);
    color: var(--mint);
    margin-right: auto;
    white-space: nowrap;
  }

  .qe-next-btn {
    height: 31px;
    padding: 0 9px 0 12px;
    border-radius: 8px;
    font-size: 12px;
    font-weight: 560;
    color: var(--ink-soft);
    background: var(--card);
    border: 1px solid var(--card-border);
    white-space: nowrap;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    transition:
      border-color 120ms ease,
      color 120ms ease,
      background-color 120ms ease,
      opacity 120ms ease;
  }

  .qe-next-btn:hover:not(:disabled) {
    border-color: var(--muted-faint);
    color: var(--ink);
    background: var(--line-soft);
  }

  .qe-next-btn:focus-visible,
  .qe-save-btn:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 2px;
  }

  .qe-next-btn:disabled,
  .qe-save-btn:disabled {
    opacity: 0.46;
    cursor: not-allowed;
  }

  .qe-save-btn {
    height: 31px;
    padding: 0 11px 0 15px;
    border-radius: 8px;
    font-size: 12.5px;
    font-weight: 620;
    background: var(--accent);
    color: #ffffff;
    white-space: nowrap;
    box-shadow: 0 1px 2px rgba(15, 23, 42, 0.14);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    transition:
      background-color 120ms ease,
      opacity 120ms ease;
  }

  .qe-save-btn:hover:not(:disabled) {
    background: var(--accent);
    filter: brightness(0.94);
  }

  :global([data-theme='graphite']) .qe-save-btn,
  :global([data-theme='graphite']) .qe-burst-primary {
    color: #0b1220;
  }

  .qe-btn-kbd {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    font-family: inherit;
    font-size: 10.5px;
    font-weight: 520;
    line-height: 1;
    letter-spacing: 0.02em;
    padding: 2px 4px;
    border-radius: 4px;
    color: color-mix(in srgb, var(--muted) 86%, transparent);
    background: color-mix(in srgb, var(--line) 50%, transparent);
    border: 1px solid color-mix(in srgb, var(--card-border) 75%, transparent);
    pointer-events: none;
  }

  .qe-btn-kbd-primary {
    color: color-mix(in srgb, currentColor 80%, transparent);
    background: color-mix(in srgb, currentColor 14%, transparent);
    border-color: color-mix(in srgb, currentColor 22%, transparent);
  }

  .qe-card.qe-mode-sheet .qe-btn-kbd {
    display: none;
  }

  @media (prefers-reduced-motion: reduce) {
    .qe-backdrop,
    .qe-sheet-backdrop,
    .qe-card,
    .qe-card.qe-mode-sheet {
      animation: none;
    }
  }

  @media (max-width: 780px) {
    .qe-next-btn {
      padding: 0 12px;
    }

    .qe-save-btn {
      padding: 0 16px;
    }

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

    .qe-btn-kbd {
      display: none;
    }
  }
</style>
