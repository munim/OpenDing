<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import {
    clearFieldDraftByKey,
    getDraftScope,
    loadFieldDraftWithMeta,
    makeDraftKey,
    resolveFieldDraftKey,
    saveFieldDraft,
  } from '../../lib/drafts';
  import { EditingPresenceBanner } from '../presence';

  interface Props {
    projectId?: string;
    notes?: string;
    expanded?: boolean;
    readOnly?: boolean;
    draftScope?: string;
    placeholder?: string;
    editingNotice?: string | null;
    onBeginEditing?: (projectId: string, field?: string) => void;
    onEndEditing?: (projectId: string) => void;
    onNotesChange?: (
      nextNotes: string,
      projectId?: string,
      originScope?: string,
    ) => boolean | void | Promise<boolean | void>;
    onExpandedChange?: (expanded: boolean) => void;
    onEditingChange?: (editing: boolean) => void;
  }

  let {
    projectId,
    notes = '',
    expanded = $bindable(false),
    readOnly = false,
    draftScope,
    placeholder = 'Write project description or notes…',
    editingNotice = null,
    onBeginEditing,
    onEndEditing,
    onNotesChange,
    onExpandedChange,
    onEditingChange,
  }: Props = $props();

  let textareaEl = $state<HTMLTextAreaElement | null>(null);
  let trackedProjectKey = $state<string | null>(null);
  let trackedDraftScope = '';
  let trackedProjectId: string | undefined = undefined;
  let trackedReadOnly = false;
  let trackedSoftLocked = false;
  let draftNotes = $state('');
  let lastCommittedNotes = $state('');
  let notesFocused = $state(false);
  let hasLiveSessionEdit = $state(false);
  let editAnywayOverride = $state(false);
  let activePresenceProjectId: string | null = null;
  let activePresenceTrackKey: string | null = null;
  let presenceLeaseGen = 0;
  let activeLeaseGen = 0;
  let notesDraftKey: string | null = null;
  let notesDraftToken: string | null = null;
  const pendingSavesByFieldKey: Record<string, number> = {};
  const pendingSavesByProject: Record<string, Promise<boolean>> = {};

  function projectSaveKey(scope: string, key: string): string {
    return `${scope}:${key}`;
  }

  function fieldPendingKey(scope: string, key: string): string {
    return `${scope}:${key}:notes`;
  }

  const hasUncommittedLocalEdit = $derived(
    !readOnly && hasLiveSessionEdit && draftNotes !== lastCommittedNotes,
  );
  const isLocallyEditing = $derived(notesFocused || hasUncommittedLocalEdit);
  const effectiveTextReadOnly = $derived(
    readOnly || (Boolean(editingNotice) && !editAnywayOverride && !isLocallyEditing),
  );
  const isSoftReadOnly = $derived(!readOnly && Boolean(editingNotice) && !isLocallyEditing);
  const isOverrideActive = $derived(
    !readOnly && Boolean(editingNotice) && (editAnywayOverride || isLocallyEditing),
  );

  function emitBeginEditing(): void {
    if (readOnly || effectiveTextReadOnly) return;
    const id = trackedProjectId ?? projectId;
    if (!id) return;
    const scope = trackedDraftScope || draftScope || getDraftScope();
    const trackKey = `${scope}:${id}`;
    if (activePresenceProjectId === id && activePresenceTrackKey === trackKey) return;
    activePresenceProjectId = id;
    activePresenceTrackKey = trackKey;
    presenceLeaseGen += 1;
    activeLeaseGen = presenceLeaseGen;
    onBeginEditing?.(id, 'notes');
  }

  function emitEndEditing(): void {
    if (activePresenceProjectId === null) return;
    const id = activePresenceProjectId;
    activePresenceProjectId = null;
    activePresenceTrackKey = null;
    activeLeaseGen = 0;
    onEndEditing?.(id);
  }

  function getPendingCount(scope: string, key: string): number {
    return pendingSavesByFieldKey[fieldPendingKey(scope, key)] ?? 0;
  }

  function adjustPendingCount(scope: string, key: string, delta: number): void {
    const k = fieldPendingKey(scope, key);
    const next = (pendingSavesByFieldKey[k] ?? 0) + delta;
    if (next <= 0) {
      delete pendingSavesByFieldKey[k];
    } else {
      pendingSavesByFieldKey[k] = next;
    }
  }

  function commitExplicitNotes(
    targetProjectKey: string,
    targetProjectId: string | undefined,
    nextNotes: string,
    prevBaseline: string,
    capturedKey: string | null,
    capturedToken: string | null,
    capturedScope: string,
  ): boolean | Promise<boolean> {
    adjustPendingCount(capturedScope, targetProjectKey, 1);
    const releasePending = (): void => {
      adjustPendingCount(capturedScope, targetProjectKey, -1);
    };
    const onSuccess = (): boolean => {
      releasePending();
      if (capturedKey && capturedToken) {
        clearFieldDraftByKey(capturedKey, capturedToken);
        if (trackedProjectKey === targetProjectKey && notesDraftToken === capturedToken) {
          notesDraftKey = null;
          notesDraftToken = null;
        }
      }
      if (trackedProjectKey === targetProjectKey && draftNotes === nextNotes) {
        hasLiveSessionEdit = false;
      }
      return true;
    };
    const onError = (): boolean => {
      releasePending();
      if (trackedProjectKey === targetProjectKey && lastCommittedNotes === nextNotes) {
        lastCommittedNotes = prevBaseline;
      }
      return false;
    };
    try {
      const result =
        draftScope !== undefined
          ? onNotesChange?.(nextNotes, targetProjectId, capturedScope)
          : onNotesChange?.(nextNotes, targetProjectId);
      if (result && typeof (result as PromiseLike<boolean | void>).then === 'function') {
        const saveKey = projectSaveKey(capturedScope, targetProjectKey);
        const prevForProj = pendingSavesByProject[saveKey];
        const savePromise = Promise.resolve(result).then(
          (ok) => (ok === false ? onError() : onSuccess()),
          () => onError(),
        );
        const tracked = (
          prevForProj
            ? prevForProj.then(
                (prevOk) => savePromise.then((currOk) => prevOk && currOk),
                () => savePromise.then(() => false),
              )
            : savePromise
        ).finally(() => {
          if (pendingSavesByProject[saveKey] === tracked) {
            delete pendingSavesByProject[saveKey];
          }
        });
        pendingSavesByProject[saveKey] = tracked;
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

  function flushNotesNow(allowWhenAuthorized = false): Promise<boolean> {
    const targetKey = trackedProjectKey ?? (projectId ?? '__anonymous__');
    const capturedScope = trackedDraftScope || draftScope || getDraftScope();
    const saveKey = projectSaveKey(capturedScope, targetKey);
    if (readOnly || (effectiveTextReadOnly && !allowWhenAuthorized)) {
      return pendingSavesByProject[saveKey] ?? Promise.resolve(true);
    }
    const targetProjectId = trackedProjectId;
    const nextNotes = draftNotes;
    const prevBaseline = lastCommittedNotes;
    if (nextNotes === prevBaseline) {
      return pendingSavesByProject[saveKey] ?? Promise.resolve(true);
    }
    const capturedKey = notesDraftKey;
    const capturedToken = notesDraftToken;
    lastCommittedNotes = nextNotes;
    const res = commitExplicitNotes(
      targetKey,
      targetProjectId,
      nextNotes,
      prevBaseline,
      capturedKey,
      capturedToken,
      capturedScope,
    );
    return Promise.resolve(res);
  }

  $effect(() => {
    const nextProjectId = projectId;
    const nextKey = nextProjectId ?? '__anonymous__';
    const incomingNotes = notes;
    const currentReadOnly = readOnly;
    const currentScope = draftScope ?? getDraftScope();

    const scopeChanged = trackedDraftScope !== '' && trackedDraftScope !== currentScope;
    if (trackedProjectKey !== nextKey || scopeChanged) {
      const prevKey = untrack(() => trackedProjectKey);
      const prevProjectId = trackedProjectId;
      const prevReadOnly = trackedReadOnly;
      const prevSoftLocked = trackedSoftLocked;
      const prevScope = trackedDraftScope || currentScope;
      if (prevKey !== null && !prevReadOnly && !prevSoftLocked && !scopeChanged) {
        const prevNotes = untrack(() => draftNotes);
        const prevBaseline = untrack(() => lastCommittedNotes);
        if (prevNotes !== prevBaseline) {
          void commitExplicitNotes(
            prevKey,
            prevProjectId,
            prevNotes,
            prevBaseline,
            notesDraftKey,
            notesDraftToken,
            prevScope,
          );
        }
      }

      emitEndEditing();
      trackedProjectKey = nextKey;
      trackedDraftScope = currentScope;
      trackedProjectId = nextProjectId;
      trackedReadOnly = currentReadOnly;
      editAnywayOverride = false;
      hasLiveSessionEdit = false;
      const incomingNotice = untrack(() => Boolean(editingNotice));
      const activeEl = typeof document !== 'undefined' ? document.activeElement : null;
      const reusedFocus =
        !currentReadOnly && !incomingNotice && Boolean(textareaEl && activeEl === textareaEl);
      notesFocused = reusedFocus;
      lastCommittedNotes = incomingNotes;

      const recovered =
        nextProjectId && !currentReadOnly
          ? loadFieldDraftWithMeta(
              makeDraftKey('project', nextProjectId, 'notes', currentScope),
              incomingNotes,
            )
          : null;
      draftNotes = recovered?.value ?? incomingNotes;
      notesDraftKey = recovered?.storageKey ?? null;
      notesDraftToken = recovered?.token ?? null;
      if (reusedFocus && nextProjectId) {
        emitBeginEditing();
      }
      return;
    }

    trackedReadOnly = currentReadOnly;
    if (currentReadOnly) {
      notesFocused = false;
      editAnywayOverride = false;
      hasLiveSessionEdit = false;
      emitEndEditing();
      draftNotes = incomingNotes;
      lastCommittedNotes = incomingNotes;
      notesDraftKey = null;
      notesDraftToken = null;
      return;
    }

    const isFocused = untrack(() => notesFocused);
    const curDraft = untrack(() => draftNotes);
    const curBaseline = untrack(() => lastCommittedNotes);
    if (!isFocused && curDraft === curBaseline && incomingNotes !== curBaseline) {
      draftNotes = incomingNotes;
      lastCommittedNotes = incomingNotes;
    }
  });

  $effect(() => {
    trackedSoftLocked = effectiveTextReadOnly;
  });

  $effect(() => {
    if (!editingNotice && !notesFocused) {
      editAnywayOverride = false;
    }
  });

  const presenceTrackKey = $derived(
    `${draftScope ?? getDraftScope()}:${projectId ?? '__anonymous__'}`,
  );

  $effect(() => {
    const trackKey = presenceTrackKey;
    return () => {
      if (activeLeaseGen > 0 && activePresenceTrackKey === trackKey) {
        emitEndEditing();
      }
    };
  });

  $effect(() => {
    if (!expanded) {
      onEditingChange?.(false);
      return;
    }
    return () => {
      onEditingChange?.(false);
    };
  });

  async function toggleExpanded(): Promise<void> {
    if (expanded) {
      await flushNotesNow();
    }
    expanded = !expanded;
    onExpandedChange?.(expanded);
    if (expanded) {
      await tick();
      if (!effectiveTextReadOnly) {
        textareaEl?.focus();
      }
    } else {
      notesFocused = false;
      onEditingChange?.(false);
      emitEndEditing();
    }
  }

  async function expandFromPreview(): Promise<void> {
    if (expanded) return;
    expanded = true;
    onExpandedChange?.(true);
    await tick();
    if (!effectiveTextReadOnly) {
      textareaEl?.focus();
    }
  }

  function handleInput(event: Event): void {
    if (effectiveTextReadOnly) return;
    hasLiveSessionEdit = true;
    const target = event.currentTarget as HTMLTextAreaElement;
    const nextValue = target.value;
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const activeKey = trackedProjectKey ?? (projectId ?? '__anonymous__');
    const pending = getPendingCount(activeScope, activeKey) > 0;
    if (nextValue === draftNotes && pending) return;
    draftNotes = nextValue;
    if (trackedProjectId) {
      const storageKey = resolveFieldDraftKey(
        makeDraftKey('project', trackedProjectId, 'notes', activeScope),
      );
      const base = pending ? notes : lastCommittedNotes;
      notesDraftToken = saveFieldDraft(storageKey, draftNotes, base, notesDraftToken);
      notesDraftKey = notesDraftToken ? storageKey : null;
    }
  }

  function handleFocus(): void {
    if (effectiveTextReadOnly) return;
    notesFocused = true;
    onEditingChange?.(true);
    emitBeginEditing();
  }

  async function handleBlur(): Promise<void> {
    const wasAllowedToEdit = !effectiveTextReadOnly;
    notesFocused = false;
    onEditingChange?.(false);
    emitEndEditing();
    if (!wasAllowedToEdit) return;
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const activeKey = trackedProjectKey ?? (projectId ?? '__anonymous__');
    if (draftNotes === lastCommittedNotes) {
      if (getPendingCount(activeScope, activeKey) > 0) return;
      // Clean blur: adopt latest remote notes and clear owned draft.
      hasLiveSessionEdit = false;
      draftNotes = notes;
      lastCommittedNotes = notes;
      if (notesDraftKey && notesDraftToken) {
        clearFieldDraftByKey(notesDraftKey, notesDraftToken);
      }
      notesDraftKey = null;
      notesDraftToken = null;
      return;
    }
    await flushNotesNow(wasAllowedToEdit);
  }

  onMount(() => {
    const reacquirePresenceIfFocused = (): void => {
      if (readOnly || effectiveTextReadOnly || !notesFocused) return;
      emitBeginEditing();
    };
    const onVisibilityChange = (): void => {
      if (document.visibilityState === 'hidden') {
        if (!effectiveTextReadOnly) {
          void flushNotesNow();
        }
        emitEndEditing();
      } else if (document.visibilityState === 'visible') {
        reacquirePresenceIfFocused();
      }
    };
    const onPageHide = (): void => {
      if (!effectiveTextReadOnly) {
        void flushNotesNow();
      }
      emitEndEditing();
    };
    const onPageShow = (): void => {
      reacquirePresenceIfFocused();
    };
    document.addEventListener('visibilitychange', onVisibilityChange);
    window.addEventListener('pagehide', onPageHide);
    window.addEventListener('pageshow', onPageShow);
    return () => {
      document.removeEventListener('visibilitychange', onVisibilityChange);
      window.removeEventListener('pagehide', onPageHide);
      window.removeEventListener('pageshow', onPageShow);
    };
  });
</script>

<div
  class="proj-desc-wrap"
  class:mob-desc-open={expanded}
  data-testid="mob-proj-notes-wrap"
>
  {#if editingNotice}
    <div class="mob-proj-presence-wrap">
      <EditingPresenceBanner
        notice={editingNotice}
        softReadOnly={isSoftReadOnly}
        overrideActive={isOverrideActive}
        onEditAnyway={readOnly
          ? undefined
          : () => {
              editAnywayOverride = true;
            }}
        testId="mob-proj-presence-banner"
      />
    </div>
  {/if}

  {#if expanded}
    <textarea
      bind:this={textareaEl}
      class="proj-notes-editor"
      data-testid="mob-proj-notes-editor"
      rows="4"
      value={draftNotes}
      readonly={effectiveTextReadOnly}
      disabled={effectiveTextReadOnly}
      {placeholder}
      aria-label="Project notes"
      oninput={handleInput}
      onfocus={handleFocus}
      onblur={() => void handleBlur()}
    ></textarea>
  {:else}
    <button
      type="button"
      class="proj-notes-preview"
      data-testid="mob-proj-notes-preview"
      aria-label="Expand project notes"
      onclick={() => void expandFromPreview()}
    >
      <span class="proj-notes-fade" class:is-empty={!draftNotes.trim()}>
        {draftNotes.trim() || placeholder}
      </span>
    </button>
  {/if}

  <button
    type="button"
    class="mob-desc-toggle"
    data-testid="mob-desc-toggle"
    aria-expanded={expanded}
    onclick={() => void toggleExpanded()}
  >
    {expanded ? '▴ Collapse notes' : '▾ Expand & edit notes'}
  </button>
</div>

<style>
  .proj-desc-wrap {
    position: relative;
    margin: 0 0 10px;
    padding: 8px 11px;
    border-radius: 10px;
    background: var(--line-soft);
    border: 1px solid var(--line);
    transition:
      background 0.14s ease,
      border-color 0.14s ease;
  }

  .proj-desc-wrap.mob-desc-open {
    background: var(--card);
    border-color: var(--select-border);
    padding: 10px 12px;
  }

  .mob-proj-presence-wrap {
    margin-bottom: 7px;
  }

  .proj-notes-preview {
    display: block;
    width: 100%;
    text-align: left;
    padding: 0;
    margin: 0;
    border: 0;
    background: transparent;
    color: var(--ink-soft);
    font-size: 13px;
    line-height: 1.42;
  }

  .proj-notes-fade {
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    max-height: 44px;
    overflow: hidden;
    mask-image: linear-gradient(180deg, #000 58%, transparent 100%);
    -webkit-mask-image: linear-gradient(180deg, #000 58%, transparent 100%);
    white-space: pre-wrap;
    word-break: break-word;
  }

  .proj-notes-fade.is-empty {
    color: var(--muted);
    mask-image: none;
    -webkit-mask-image: none;
  }

  .proj-notes-editor {
    width: 100%;
    min-height: 84px;
    border: 0;
    padding: 2px 0;
    margin: 0;
    resize: vertical;
    overflow-y: auto;
    background: transparent;
    color: var(--ink);
    font: inherit;
    font-size: 13.5px;
    line-height: 1.48;
  }

  .proj-notes-editor:focus {
    outline: none;
  }

  .mob-desc-toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    margin-top: 4px;
    font-size: 11.5px;
    font-weight: 620;
    color: var(--accent);
    padding: 2px 0;
  }
</style>
