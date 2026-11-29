<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import {
    clearFieldDraftByKey,
    getDraftScope,
    listFieldDraftsByPrefix,
    loadFieldDraftWithMeta,
    makeChecklistDraftKey,
    resolveFieldDraftKey,
    saveFieldDraft,
  } from '../../lib/drafts';
  import type { EngineClient, OrderEntry } from '../../lib/engine/client';
  import {
    buildOrderKeysBetween,
    buildSequenceOrderKeys,
    dispatchDeleteChecklistItem,
    dispatchReorderChecklistItem,
    dispatchToggleChecklistItem,
    dispatchUpsertChecklistItem,
    generateChecklistId,
    parsePastedChecklistLines,
    type ChecklistItemEntity,
  } from './model';

  interface DraftStep {
    id: string;
    task_id: string;
    text: string;
    completed: boolean;
    created_at: number;
    updated_at: number;
    persisted: boolean;
  }

  interface Props {
    taskId: string;
    items?: ChecklistItemEntity[];
    orderEntries?: readonly OrderEntry[];
    engineClient?: EngineClient | null;
    draftScope?: string;
    readOnly?: boolean;
    onFocusStep?: () => void;
    onBlurStep?: (event?: FocusEvent) => void;
    onMutated?: () => void | Promise<void>;
    onChange?: (items: ChecklistItemEntity[]) => void;
  }

  let {
    taskId,
    items = $bindable([]),
    orderEntries = [],
    engineClient = null,
    draftScope,
    readOnly = false,
    onFocusStep,
    onBlurStep,
    onMutated,
    onChange,
  }: Props = $props();

  let trackedTaskId = $state('');
  let trackedDraftScope = '';
  let trackedReadOnly = false;
  let steps = $state<DraftStep[]>([]);
  let newStepText = $state('');
  let focusedStepId = $state<string | null>(null);
  let focusedStepBaseline = '';
  let footerFocused = $state(false);
  let addInputEl = $state<HTMLInputElement | null>(null);
  let checklistPresenceFocused = false;
  let checklistBlurFn: ((event?: FocusEvent) => void) | null = null;
  let deferredItems: ChecklistItemEntity[] | null = null;
  let dragFromIndex = $state<number | null>(null);
  let dragOverIndex = $state<number | null>(null);
  const inputEls: Record<string, HTMLInputElement> = {};
  const lastSavedText: Record<string, string> = {};
  const committingIds: Record<string, boolean> = {};
  const stepDraftKeys: Record<string, string> = {};
  const stepDraftTokens: Record<string, string> = {};
  const liveEditedStepIds: Record<string, true> = {};
  let footerDraftKey: string | null = null;
  let footerDraftToken: string | null = null;
  let submittingFooterKey: string | null = null;

  function clearStepDraftMeta(stepId: string): void {
    delete stepDraftKeys[stepId];
    delete stepDraftTokens[stepId];
  }

  function clearAllStepDraftMeta(): void {
    for (const key of Object.keys(stepDraftKeys)) {
      delete stepDraftKeys[key];
    }
    for (const key of Object.keys(stepDraftTokens)) {
      delete stepDraftTokens[key];
    }
    for (const key of Object.keys(liveEditedStepIds)) {
      delete liveEditedStepIds[key];
    }
    footerDraftKey = null;
    footerDraftToken = null;
  }

  function toDrafts(
    source: readonly ChecklistItemEntity[],
    currentTaskId: string,
    scope: string,
    allowRecover: boolean,
  ): DraftStep[] {
    const serverIds: Record<string, true> = {};
    const result: DraftStep[] = source.map((item) => {
      serverIds[item.id] = true;
      lastSavedText[item.id] = item.text;
      if (allowRecover && currentTaskId) {
        const recovered = loadFieldDraftWithMeta(
          makeChecklistDraftKey(currentTaskId, item.id, scope),
          item.text,
        );
        if (recovered) {
          stepDraftKeys[item.id] = recovered.storageKey;
          stepDraftTokens[item.id] = recovered.token;
          return {
            ...item,
            text: recovered.value,
            persisted: true,
          };
        }
      }
      return {
        ...item,
        persisted: true,
      };
    });

    if (allowRecover && currentTaskId) {
      const prefix = makeChecklistDraftKey(currentTaskId, '', scope);
      const orphanDrafts = listFieldDraftsByPrefix(prefix);
      for (const draft of orphanDrafts) {
        if (
          !draft.suffix ||
          draft.suffix === '__new__' ||
          serverIds[draft.suffix] ||
          draft.baseValue !== '' ||
          draft.value.trim().length === 0
        ) {
          continue;
        }
        lastSavedText[draft.suffix] = '';
        stepDraftKeys[draft.suffix] = draft.storageKey;
        stepDraftTokens[draft.suffix] = draft.token;
        result.push({
          id: draft.suffix,
          task_id: currentTaskId,
          text: draft.value,
          completed: false,
          created_at: draft.updatedAt || Date.now(),
          updated_at: draft.updatedAt || Date.now(),
          persisted: false,
        });
      }
    }

    return result;
  }

  function toEntities(source: readonly DraftStep[]): ChecklistItemEntity[] {
    return source
      .filter((s) => s.text.trim().length > 0)
      .map(({ persisted: _persisted, ...rest }) => rest);
  }

  function adoptRemoteStepTextInPlace(
    stepId: string,
    remoteItems: readonly ChecklistItemEntity[],
  ): void {
    const remote = remoteItems.find((item) => item.id === stepId);
    const local = steps.find((s) => s.id === stepId);
    if (!remote || !local) return;
    local.text = remote.text;
    local.completed = remote.completed;
    lastSavedText[stepId] = remote.text;
  }

  function applyDeferredItems(justCommitted?: { id: string; text: string }): void {
    if (deferredItems === null) return;
    const pending = deferredItems;
    deferredItems = null;
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const incoming = toDrafts(pending, trackedTaskId || taskId, activeScope, !readOnly);
    if (justCommitted) {
      const target = incoming.find((s) => s.id === justCommitted.id);
      if (target) {
        target.text = justCommitted.text;
        lastSavedText[justCommitted.id] = justCommitted.text;
      }
    }
    const incomingIds = new Set(incoming.map((i) => i.id));
    const unsavedDrafts = steps.filter((s) => !s.persisted && !incomingIds.has(s.id));
    if (unsavedDrafts.length === 0) {
      steps = incoming;
    }
  }

  // Sync external items updates while protecting focused step value/caret/order and unsaved drafts.
  $effect(() => {
    const currentTaskId = taskId;
    const incomingItems = items;
    const currentReadOnly = readOnly;
    const currentScope = draftScope ?? getDraftScope();
    const scopeChanged = trackedDraftScope !== '' && trackedDraftScope !== currentScope;

    if (trackedTaskId !== currentTaskId || scopeChanged) {
      trackedTaskId = currentTaskId;
      trackedDraftScope = currentScope;
      trackedReadOnly = currentReadOnly;
      focusedStepId = null;
      focusedStepBaseline = '';
      deferredItems = null;
      clearAllStepDraftMeta();
      for (const key of Object.keys(lastSavedText)) {
        delete lastSavedText[key];
      }
      steps = toDrafts(incomingItems, currentTaskId, currentScope, !currentReadOnly);
      const recoveredFooter =
        currentTaskId && !currentReadOnly
          ? loadFieldDraftWithMeta(makeChecklistDraftKey(currentTaskId, '__new__', currentScope), '')
          : null;
      newStepText = recoveredFooter?.value ?? '';
      footerDraftKey = recoveredFooter?.storageKey ?? null;
      footerDraftToken = recoveredFooter?.token ?? null;
      return;
    }

    const prevReadOnly = trackedReadOnly;
    trackedReadOnly = currentReadOnly;
    if (currentReadOnly) {
      deferredItems = null;
      for (const key of Object.keys(liveEditedStepIds)) {
        delete liveEditedStepIds[key];
      }
      steps = toDrafts(incomingItems, currentTaskId, currentScope, false);
      return;
    }

    if (prevReadOnly && !currentReadOnly) {
      steps = toDrafts(incomingItems, currentTaskId, currentScope, true);
      if (!newStepText.trim() && currentTaskId) {
        const recoveredFooter = loadFieldDraftWithMeta(
          makeChecklistDraftKey(currentTaskId, '__new__', currentScope),
          '',
        );
        if (recoveredFooter) {
          newStepText = recoveredFooter.value;
          footerDraftKey = recoveredFooter.storageKey;
          footerDraftToken = recoveredFooter.token;
        }
      }
      return;
    }

    if (untrack(() => focusedStepId) !== null) {
      deferredItems = incomingItems;
      return;
    }

    deferredItems = null;
    const incoming = toDrafts(incomingItems, currentTaskId, currentScope, true);
    const incomingIds = new Set(incoming.map((i) => i.id));
    const unsavedDrafts = untrack(() => steps).filter(
      (s) => !s.persisted && !incomingIds.has(s.id),
    );
    if (unsavedDrafts.length === 0) {
      steps = incoming;
    }
  });

  const persistedCount = $derived(steps.filter((s) => s.text.trim().length > 0).length);
  const completedCount = $derived(
    steps.filter((s) => s.text.trim().length > 0 && s.completed).length,
  );
  const allChecked = $derived(persistedCount > 0 && completedCount === persistedCount);

  function registerInput(node: HTMLInputElement, id: string) {
    let currentId = id;
    inputEls[currentId] = node;
    return {
      update(nextId: string) {
        if (currentId !== nextId) {
          if (inputEls[currentId] === node) {
            delete inputEls[currentId];
          }
          currentId = nextId;
          inputEls[currentId] = node;
        }
      },
      destroy() {
        if (inputEls[currentId] === node) {
          delete inputEls[currentId];
        }
      },
    };
  }

  async function focusStep(stepId: string, toEnd = true): Promise<void> {
    await tick();
    const el = inputEls[stepId];
    if (!el) return;
    el.focus();
    if (toEnd) {
      const len = el.value.length;
      el.setSelectionRange(len, len);
    }
  }

  function emitLocal(): void {
    const next = toEntities(steps);
    items = next;
    onChange?.(next);
  }

  async function persistOrder(
    orderedSteps: readonly DraftStep[],
    capturedTaskId = taskId,
  ): Promise<boolean> {
    const persistable = orderedSteps.filter((s) => s.persisted && s.text.trim().length > 0);
    const keys = buildSequenceOrderKeys(persistable.length);
    let anyDispatched = false;
    for (let i = 0; i < persistable.length; i += 1) {
      const res = await dispatchReorderChecklistItem(engineClient, {
        taskId: capturedTaskId,
        itemId: persistable[i]!.id,
        position: keys[i]!,
      });
      if (res.dispatched) anyDispatched = true;
    }
    return anyDispatched;
  }

  function resolveLatestCompleted(step: DraftStep): boolean {
    const liveSource = deferredItems ?? items;
    const liveItem = liveSource.find((item) => item.id === step.id);
    return liveItem ? liveItem.completed : step.completed;
  }

  function buildMergedOrderForInsertion(
    anchorStepId: string | null,
    insertedSteps: readonly DraftStep[],
    liveBase: readonly ChecklistItemEntity[],
    insertAtStartWhenNoAnchor = false,
  ): DraftStep[] {
    const insertedById: Record<string, DraftStep> = {};
    for (const s of insertedSteps) {
      insertedById[s.id] = s;
    }
    const localById: Record<string, DraftStep> = {};
    for (const s of steps) {
      localById[s.id] = s;
    }
    const ordered: DraftStep[] = [];
    const seen: Record<string, true> = {};

    if (anchorStepId === null && insertAtStartWhenNoAnchor) {
      for (const ins of insertedSteps) {
        if (!seen[ins.id]) {
          ordered.push(ins);
          seen[ins.id] = true;
        }
      }
    }

    for (const remote of liveBase) {
      if (insertedById[remote.id]) continue;
      const local = localById[remote.id];
      ordered.push(
        local
          ? { ...local, completed: remote.completed, persisted: true }
          : { ...remote, persisted: true },
      );
      seen[remote.id] = true;
      if (anchorStepId !== null && remote.id === anchorStepId) {
        for (const ins of insertedSteps) {
          if (!seen[ins.id]) {
            ordered.push(ins);
            seen[ins.id] = true;
          }
        }
      }
    }

    for (const ins of insertedSteps) {
      if (!seen[ins.id]) {
        ordered.push(ins);
        seen[ins.id] = true;
      }
    }

    return ordered;
  }

  function findNearestPersistedBefore(source: readonly DraftStep[], idx: number): string | null {
    for (let i = idx - 1; i >= 0; i -= 1) {
      const candidate = source[i];
      if (candidate && candidate.persisted) {
        return candidate.id;
      }
    }
    return null;
  }

  function getChecklistOrderPositions(capturedTaskId: string): Record<string, string> {
    const posById: Record<string, string> = {};
    for (const entry of orderEntries) {
      if (
        typeof entry.context === 'object' &&
        entry.context !== null &&
        'checklist' in entry.context &&
        entry.context.checklist === capturedTaskId
      ) {
        posById[entry.item_id] = entry.position;
      }
    }
    return posById;
  }

  async function persistInsertedStepsOrder(
    insertedSteps: readonly DraftStep[],
    anchorStepId: string | null,
    insertAtStartWhenNoAnchor: boolean,
    liveBase: readonly ChecklistItemEntity[],
    capturedTaskId: string,
  ): Promise<boolean> {
    const persistableNew = insertedSteps.filter((s) => s.persisted && s.text.trim().length > 0);
    if (persistableNew.length === 0) return false;

    const insertedIdMap: Record<string, true> = {};
    for (const s of persistableNew) {
      insertedIdMap[s.id] = true;
    }
    const existingLive = liveBase.filter((item) => !insertedIdMap[item.id]);
    const posById = getChecklistOrderPositions(capturedTaskId);

    // Determine exact insertion index in `existingLive`.
    let insertPos = existingLive.length;
    if (anchorStepId !== null) {
      const anchorIdx = existingLive.findIndex((item) => item.id === anchorStepId);
      if (anchorIdx >= 0) {
        insertPos = anchorIdx + 1;
      }
    } else if (insertAtStartWhenNoAnchor) {
      insertPos = 0;
    }

    // Because `sortChecklistItems` places keyed rows before unkeyed rows, include any
    // unkeyed existing rows preceding `insertPos` so inserted steps remain below them.
    let startIdx = insertPos;
    while (startIdx > 0 && posById[existingLive[startIdx - 1]!.id] === undefined) {
      startIdx -= 1;
    }
    let endIdx = insertPos;

    let spanItems: Array<{ id: string }> = [];
    let keys: string[] = [];
    while (true) {
      const prevKey = startIdx > 0 ? (posById[existingLive[startIdx - 1]!.id] ?? null) : null;
      const nextKey = endIdx < existingLive.length ? (posById[existingLive[endIdx]!.id] ?? null) : null;
      spanItems = [
        ...existingLive.slice(startIdx, insertPos),
        ...persistableNew,
        ...existingLive.slice(insertPos, endIdx),
      ];
      const computed = buildOrderKeysBetween(prevKey, nextKey, spanItems.length);
      if (computed !== null) {
        keys = computed;
        break;
      }
      // Collided/tight bounds (e.g. "a" vs "a0"): expand affected span minimally.
      if (endIdx < existingLive.length && posById[existingLive[endIdx]!.id] !== undefined) {
        endIdx += 1;
      } else if (startIdx > 0) {
        startIdx -= 1;
      } else {
        keys = buildSequenceOrderKeys(spanItems.length);
        break;
      }
    }

    let anyDispatched = false;
    for (let i = 0; i < spanItems.length; i += 1) {
      const res = await dispatchReorderChecklistItem(engineClient, {
        taskId: capturedTaskId,
        itemId: spanItems[i]!.id,
        position: keys[i]!,
      });
      if (res.dispatched) anyDispatched = true;
    }
    return anyDispatched;
  }

  async function commitStepText(step: DraftStep, baselineOverride?: string): Promise<boolean> {
    if (readOnly) return false;
    const capturedTaskId = trackedTaskId || taskId;
    const capturedStepId = step.id;
    const capturedCompleted = resolveLatestCompleted(step);
    const capturedDraftKey = stepDraftKeys[capturedStepId] ?? null;
    const capturedDraftToken = stepDraftTokens[capturedStepId] ?? null;
    if (committingIds[capturedStepId]) return false;
    const trimmed = step.text.trim();
    if (!trimmed) {
      if (step.persisted) {
        return removeStep(capturedStepId, false);
      } else {
        if (capturedDraftKey && capturedDraftToken) {
          clearFieldDraftByKey(capturedDraftKey, capturedDraftToken);
        }
        clearStepDraftMeta(capturedStepId);
        delete liveEditedStepIds[capturedStepId];
        // Prune empty unpersisted drafts on blur so prop sync is never blocked
        steps = steps.filter((s) => s.id !== capturedStepId);
      }
      return true;
    }
    const baseline =
      baselineOverride !== undefined ? baselineOverride : (lastSavedText[capturedStepId] ?? '');
    if (step.persisted && trimmed === baseline) {
      step.text = trimmed;
      if (capturedDraftKey && capturedDraftToken) {
        clearFieldDraftByKey(capturedDraftKey, capturedDraftToken);
        if (stepDraftTokens[capturedStepId] === capturedDraftToken) {
          clearStepDraftMeta(capturedStepId);
        }
      }
      delete liveEditedStepIds[capturedStepId];
      return true;
    }

    committingIds[capturedStepId] = true;
    try {
      const stepIdx = steps.findIndex((s) => s.id === capturedStepId);
      const prevPersistedId = stepIdx >= 0 ? findNearestPersistedBefore(steps, stepIdx) : null;
      step.text = trimmed;
      step.completed = capturedCompleted;
      step.updated_at = Date.now();
      const wasNew = !step.persisted;
      const res = await dispatchUpsertChecklistItem(engineClient, {
        itemId: capturedStepId,
        taskId: capturedTaskId,
        text: trimmed,
        completed: capturedCompleted,
      });
      if (res.error) {
        return false;
      }
      step.persisted = true;
      lastSavedText[capturedStepId] = trimmed;
      if (capturedDraftKey && capturedDraftToken) {
        clearFieldDraftByKey(capturedDraftKey, capturedDraftToken);
        if (trackedTaskId === capturedTaskId && stepDraftTokens[capturedStepId] === capturedDraftToken) {
          clearStepDraftMeta(capturedStepId);
        }
      }
      if (trackedTaskId === capturedTaskId && step.text.trim() === trimmed) {
        delete liveEditedStepIds[capturedStepId];
      }
      if (focusedStepId === capturedStepId) {
        focusedStepBaseline = trimmed;
      }
      if (trackedTaskId === capturedTaskId) {
        const liveBaseForOrder = deferredItems;
        if (!liveBaseForOrder) {
          emitLocal();
        }
        if (res.dispatched) {
          if (wasNew) {
            await persistInsertedStepsOrder(
              [step],
              prevPersistedId,
              prevPersistedId === null,
              liveBaseForOrder ?? items,
              capturedTaskId,
            );
          }
          await onMutated?.();
        }
      } else if (res.dispatched) {
        await onMutated?.();
      }
      return true;
    } finally {
      delete committingIds[capturedStepId];
    }
  }

  function handleStepInput(step: DraftStep): void {
    if (readOnly) return;
    liveEditedStepIds[step.id] = true;
    const activeTaskId = trackedTaskId || taskId;
    if (!activeTaskId) return;
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const storageKey = resolveFieldDraftKey(
      makeChecklistDraftKey(activeTaskId, step.id, activeScope),
    );
    const base = lastSavedText[step.id] ?? '';
    const token = saveFieldDraft(storageKey, step.text, base, stepDraftTokens[step.id] ?? null);
    if (token) {
      stepDraftKeys[step.id] = storageKey;
      stepDraftTokens[step.id] = token;
    } else {
      clearStepDraftMeta(step.id);
    }
  }

  function handleFooterInput(): void {
    if (readOnly) return;
    const activeTaskId = trackedTaskId || taskId;
    if (!activeTaskId) return;
    const activeScope = trackedDraftScope || draftScope || getDraftScope();
    const storageKey = resolveFieldDraftKey(
      makeChecklistDraftKey(activeTaskId, '__new__', activeScope),
    );
    footerDraftToken = saveFieldDraft(storageKey, newStepText, '', footerDraftToken);
    footerDraftKey = footerDraftToken ? storageKey : null;
  }

  function flushDirtyStepsOnHide(): void {
    if (readOnly) return;
    const flushOne = (step: DraftStep): void => {
      if (!liveEditedStepIds[step.id]) return;
      const trimmed = step.text.trim();
      const baseline = lastSavedText[step.id] ?? '';
      if (!trimmed) {
        if (step.persisted) {
          void commitStepText(step, baseline);
        }
        return;
      }
      if (!step.persisted || trimmed !== baseline) {
        void commitStepText(step, baseline);
      }
    };

    const activeId = focusedStepId;
    if (activeId) {
      const activeStep = steps.find((s) => s.id === activeId);
      if (activeStep) {
        flushOne(activeStep);
      }
    }
    for (const step of [...steps]) {
      if (step.id === activeId) continue;
      flushOne(step);
    }
  }

  onMount(() => {
    const onVisibilityChange = (): void => {
      if (document.visibilityState === 'hidden') {
        flushDirtyStepsOnHide();
      }
    };
    const onPageHide = (): void => {
      flushDirtyStepsOnHide();
    };
    document.addEventListener('visibilitychange', onVisibilityChange);
    window.addEventListener('pagehide', onPageHide);
    return () => {
      document.removeEventListener('visibilitychange', onVisibilityChange);
      window.removeEventListener('pagehide', onPageHide);
    };
  });

  function emitChecklistFocus(): void {
    if (readOnly) return;
    checklistBlurFn = onBlurStep ?? null;
    if (!checklistPresenceFocused) {
      checklistPresenceFocused = true;
      onFocusStep?.();
    }
  }

  function emitChecklistBlur(event?: FocusEvent): void {
    if (!checklistPresenceFocused) return;
    const blurFn = checklistBlurFn ?? onBlurStep;
    checklistPresenceFocused = false;
    checklistBlurFn = null;
    blurFn?.(event);
  }

  const checklistTrackKey = $derived(taskId);

  $effect(() => {
    const id = checklistTrackKey;
    void id;
    return () => {
      if (checklistPresenceFocused) {
        emitChecklistBlur();
      }
    };
  });

  $effect(() => {
    if (readOnly && (focusedStepId !== null || footerFocused || checklistPresenceFocused)) {
      focusedStepId = null;
      focusedStepBaseline = '';
      footerFocused = false;
      emitChecklistBlur();
    }
  });

  function handleStepFocus(step: DraftStep): void {
    if (readOnly) return;
    focusedStepId = step.id;
    focusedStepBaseline = lastSavedText[step.id] ?? step.text;
    emitChecklistFocus();
  }

  async function handleStepBlur(step: DraftStep, event: FocusEvent): Promise<void> {
    const related = event.relatedTarget;
    const movingWithinChecklist =
      related instanceof HTMLInputElement &&
      (Object.values(inputEls).includes(related) || related === addInputEl);
    const wasFocused = focusedStepId === step.id;
    const baseline = wasFocused ? focusedStepBaseline : (lastSavedText[step.id] ?? '');

    if (wasFocused) {
      focusedStepId = null;
      focusedStepBaseline = '';
    }

    if (!movingWithinChecklist) {
      emitChecklistBlur(event);
    }

    const trimmed = step.text.trim();
    if (!trimmed) {
      await commitStepText(step, baseline);
      if (!movingWithinChecklist && focusedStepId === null && deferredItems !== null) {
        applyDeferredItems();
      }
      return;
    }

    if (step.persisted && trimmed === baseline) {
      // Clean blur: never upsert unchanged step; adopt remote text and deferred order.
      step.text = trimmed;
      if (stepDraftKeys[step.id] && stepDraftTokens[step.id]) {
        clearFieldDraftByKey(stepDraftKeys[step.id]!, stepDraftTokens[step.id]!);
        clearStepDraftMeta(step.id);
      }
      delete liveEditedStepIds[step.id];
      if (deferredItems !== null) {
        if (movingWithinChecklist) {
          adoptRemoteStepTextInPlace(step.id, deferredItems);
        } else if (focusedStepId === null) {
          applyDeferredItems();
        }
      }
      return;
    }

    const committedId = step.id;
    const committed = await commitStepText(step, baseline);
    if (!movingWithinChecklist && focusedStepId === null && deferredItems !== null) {
      applyDeferredItems(committed ? { id: committedId, text: trimmed } : undefined);
    }
  }

  async function toggleStep(step: DraftStep): Promise<void> {
    step.completed = !step.completed;
    step.updated_at = Date.now();
    emitLocal();
    if (!step.persisted || !step.text.trim()) return;
    const res = await dispatchToggleChecklistItem(engineClient, {
      itemId: step.id,
      completed: step.completed,
    });
    if (res.dispatched) {
      await onMutated?.();
    }
  }

  async function insertStepBelow(index: number): Promise<void> {
    const capturedTaskId = taskId;
    const current = steps[index];
    const now = Date.now();
    const created: DraftStep = {
      id: generateChecklistId(),
      task_id: capturedTaskId,
      text: '',
      completed: false,
      created_at: now,
      updated_at: now,
      persisted: false,
    };
    const next = [...steps];
    next.splice(index + 1, 0, created);
    steps = next;

    // Commit current step once (if modified or newly created) before moving focus,
    // so the subsequent blur triggered by `focusStep` becomes a clean no-op.
    if (
      current &&
      current.text.trim() &&
      (!current.persisted || lastSavedText[current.id] !== current.text.trim())
    ) {
      await commitStepText(current);
    }
    if (trackedTaskId === capturedTaskId) {
      await focusStep(created.id);
    }
  }

  async function removeStep(stepId: string, shouldFocusAdjacent = true): Promise<boolean> {
    const idx = steps.findIndex((s) => s.id === stepId);
    if (idx === -1) return false;
    const target = steps[idx]!;
    const capturedTaskId = trackedTaskId || taskId;
    const focusTargetId =
      idx > 0 ? steps[idx - 1]?.id : steps[idx + 1]?.id;

    const wasFocusedStep = focusedStepId === stepId;
    if (wasFocusedStep) {
      focusedStepId = null;
      focusedStepBaseline = '';
    }

    const capturedDraftKey = stepDraftKeys[stepId] ?? null;
    const capturedDraftToken = stepDraftTokens[stepId] ?? null;
    const wasLiveEdited = Boolean(liveEditedStepIds[stepId]);
    delete liveEditedStepIds[stepId];

    steps = steps.filter((s) => s.id !== stepId);
    emitLocal();

    if (shouldFocusAdjacent && focusTargetId && steps.some((s) => s.id === focusTargetId)) {
      await focusStep(focusTargetId);
    } else if (wasFocusedStep && !footerFocused) {
      emitChecklistBlur();
    }

    if (target.persisted) {
      const res = await dispatchDeleteChecklistItem(engineClient, stepId);
      if (res.error) {
        if (trackedTaskId === capturedTaskId && !steps.some((s) => s.id === stepId)) {
          const restored = [...steps];
          restored.splice(Math.min(idx, restored.length), 0, target);
          steps = restored;
          if (wasLiveEdited) {
            liveEditedStepIds[stepId] = true;
          }
          emitLocal();
        }
        return false;
      }
      if (capturedDraftKey && capturedDraftToken) {
        clearFieldDraftByKey(capturedDraftKey, capturedDraftToken);
        if (stepDraftTokens[stepId] === capturedDraftToken) {
          clearStepDraftMeta(stepId);
        }
      }
      if (res.dispatched) {
        await onMutated?.();
      }
      return true;
    }

    if (capturedDraftKey && capturedDraftToken) {
      clearFieldDraftByKey(capturedDraftKey, capturedDraftToken);
      if (stepDraftTokens[stepId] === capturedDraftToken) {
        clearStepDraftMeta(stepId);
      }
    }
    return true;
  }

  async function reorderSteps(fromIndex: number, toIndex: number): Promise<void> {
    const capturedTaskId = taskId;
    if (
      fromIndex === toIndex ||
      fromIndex < 0 ||
      toIndex < 0 ||
      fromIndex >= steps.length ||
      toIndex >= steps.length
    ) {
      return;
    }
    const next = [...steps];
    const [moved] = next.splice(fromIndex, 1);
    if (!moved) return;
    next.splice(toIndex, 0, moved);
    steps = next;
    emitLocal();

    const dispatched = await persistOrder(steps, capturedTaskId);
    if (dispatched) {
      await onMutated?.();
    }
  }

  async function insertPastedLinesAt(index: number, lines: string[]): Promise<void> {
    if (lines.length === 0) return;
    const capturedTaskId = trackedTaskId || taskId;
    const capturedScope = trackedDraftScope || draftScope || getDraftScope();
    const now = Date.now();
    const next = [...steps];
    const current = next[index];
    const anchorWasNew = Boolean(
      current && (!current.persisted || !items.some((item) => item.id === current.id)),
    );
    const prevPersistedId = findNearestPersistedBefore(next, index);
    const insertStart = index + 1;
    let remaining = lines;

    if (current && current.text.trim() === '') {
      current.text = lines[0]!;
      current.updated_at = now;
      remaining = lines.slice(1);
    }

    const created: DraftStep[] = remaining.map((text, offset) => ({
      id: generateChecklistId(),
      task_id: capturedTaskId,
      text,
      completed: false,
      created_at: now + offset + 1,
      updated_at: now + offset + 1,
      persisted: false,
    }));

    if (created.length > 0) {
      next.splice(insertStart, 0, ...created);
    }
    steps = next;

    const currentDirty = Boolean(
      current &&
        current.text.trim() &&
        (!current.persisted || lastSavedText[current.id] !== current.text.trim()),
    );
    const toPersist = [...(currentDirty && current ? [current] : []), ...created];
    if (capturedTaskId) {
      for (const step of toPersist) {
        const storageKey = resolveFieldDraftKey(
          makeChecklistDraftKey(capturedTaskId, step.id, capturedScope),
        );
        const base = lastSavedText[step.id] ?? '';
        const token = saveFieldDraft(storageKey, step.text, base, stepDraftTokens[step.id] ?? null);
        if (token) {
          stepDraftKeys[step.id] = storageKey;
          stepDraftTokens[step.id] = token;
        }
      }
    }
    let anyDispatched = false;
    const persistedSet: Record<string, true> = {};
    for (const step of toPersist) {
      const trimmed = step.text.trim();
      const latestCompleted = resolveLatestCompleted(step);
      const capturedDraftKey = stepDraftKeys[step.id] ?? null;
      const capturedDraftToken = stepDraftTokens[step.id] ?? null;
      step.completed = latestCompleted;
      const res = await dispatchUpsertChecklistItem(engineClient, {
        itemId: step.id,
        taskId: capturedTaskId,
        text: trimmed,
        completed: latestCompleted,
      });
      if (res.error) {
        continue;
      }
      step.persisted = true;
      persistedSet[step.id] = true;
      lastSavedText[step.id] = trimmed;
      if (capturedDraftKey && capturedDraftToken) {
        clearFieldDraftByKey(capturedDraftKey, capturedDraftToken);
        if (trackedTaskId === capturedTaskId && stepDraftTokens[step.id] === capturedDraftToken) {
          clearStepDraftMeta(step.id);
        }
      }
      delete liveEditedStepIds[step.id];
      if (focusedStepId === step.id) {
        focusedStepBaseline = trimmed;
      }
      if (res.dispatched) anyDispatched = true;
    }

    if (trackedTaskId === capturedTaskId) {
      // Read the CURRENT live items prop AFTER awaiting upserts; position ONLY newly inserted
      // steps (plus newly created anchor) using fractional midpoint keys without rewriting
      // existing untouched steps' order keys.
      const hadDeferred = deferredItems !== null;
      const liveBaseAfterAwait = deferredItems ?? items;
      const insertedSteps = (
        current && anchorWasNew && current.text.trim() ? [current, ...created] : created
      ).filter((s) => Boolean(persistedSet[s.id]));
      const anchorId = anchorWasNew ? prevPersistedId : (current?.id ?? null);
      const insertAtStart = anchorWasNew && prevPersistedId === null;

      if (hadDeferred) {
        const merged = buildMergedOrderForInsertion(
          anchorId,
          insertedSteps,
          liveBaseAfterAwait,
          insertAtStart,
        );
        deferredItems = toEntities(merged);
      } else if (insertedSteps.length > 0 || (current && persistedSet[current.id])) {
        const confirmed = toEntities(steps.filter((s) => s.persisted));
        items = confirmed;
        onChange?.(confirmed);
      }
      if (anyDispatched && insertedSteps.length > 0) {
        await persistInsertedStepsOrder(
          insertedSteps,
          anchorId,
          insertAtStart,
          liveBaseAfterAwait,
          capturedTaskId,
        );
        await onMutated?.();
      }
      const lastTarget = created[created.length - 1] ?? current;
      if (lastTarget) {
        await focusStep(lastTarget.id);
      }
    } else if (anyDispatched) {
      await onMutated?.();
    }
  }

  async function appendStepsFromFooter(lines: string[]): Promise<void> {
    const clean = lines.map((l) => l.trim()).filter(Boolean);
    if (clean.length === 0) return;
    const capturedTaskId = trackedTaskId || taskId;
    const capturedScope = trackedDraftScope || draftScope || getDraftScope();
    const capturedFooterKey = footerDraftKey;
    const capturedFooterToken = footerDraftToken;
    const capturedFooterText = newStepText;
    const submitKey = `${capturedScope}:${capturedTaskId}:${capturedFooterToken ?? clean.join('\n')}`;
    if (submittingFooterKey === submitKey) return;
    submittingFooterKey = submitKey;

    try {
      const now = Date.now();
      const created: DraftStep[] = clean.map((text, offset) => ({
        id: generateChecklistId(),
        task_id: capturedTaskId,
        text,
        completed: false,
        created_at: now + offset,
        updated_at: now + offset,
        persisted: false,
      }));

      steps = [...steps, ...created];

      let anyDispatched = false;
      let anyError = false;
      const persistedCreated: DraftStep[] = [];
      const failedIds: Record<string, true> = {};
      for (const step of created) {
        const res = await dispatchUpsertChecklistItem(engineClient, {
          itemId: step.id,
          taskId: capturedTaskId,
          text: step.text,
          completed: false,
        });
        if (res.error) {
          anyError = true;
          failedIds[step.id] = true;
          if (clean.length > 1 && capturedTaskId) {
            const stepKey = resolveFieldDraftKey(
              makeChecklistDraftKey(capturedTaskId, step.id, capturedScope),
            );
            const tok = saveFieldDraft(stepKey, step.text, '', stepDraftTokens[step.id] ?? null);
            if (tok) {
              stepDraftKeys[step.id] = stepKey;
              stepDraftTokens[step.id] = tok;
            }
          }
          continue;
        }
        step.persisted = true;
        lastSavedText[step.id] = step.text;
        persistedCreated.push(step);
        if (res.dispatched) anyDispatched = true;
      }

      if (anyError && clean.length === 1 && trackedTaskId === capturedTaskId) {
        steps = steps.filter((s) => !failedIds[s.id]);
      }

      if (!anyError) {
        if (capturedFooterKey && capturedFooterToken) {
          clearFieldDraftByKey(capturedFooterKey, capturedFooterToken);
          if (footerDraftToken === capturedFooterToken) {
            footerDraftKey = null;
            footerDraftToken = null;
          }
        }
        if (
          trackedTaskId === capturedTaskId &&
          (trackedDraftScope || draftScope || getDraftScope()) === capturedScope &&
          footerDraftToken === null &&
          newStepText === capturedFooterText
        ) {
          newStepText = '';
        }
      }

      if (trackedTaskId === capturedTaskId) {
        const hadDeferred = deferredItems !== null;
        const liveBaseAfterAwait = deferredItems ?? items;
        if (hadDeferred) {
          if (persistedCreated.length > 0) {
            const merged = buildMergedOrderForInsertion(null, persistedCreated, liveBaseAfterAwait);
            deferredItems = toEntities(merged);
          }
        } else if (persistedCreated.length > 0) {
          const confirmed = toEntities(steps.filter((s) => s.persisted));
          items = confirmed;
          onChange?.(confirmed);
        }
        if (anyDispatched && persistedCreated.length > 0) {
          await persistInsertedStepsOrder(
            persistedCreated,
            null,
            false,
            liveBaseAfterAwait,
            capturedTaskId,
          );
          await onMutated?.();
        }
      } else if (anyDispatched) {
        await onMutated?.();
      }
    } finally {
      if (submittingFooterKey === submitKey) {
        submittingFooterKey = null;
      }
    }
  }

  async function handleToggleAll(): Promise<void> {
    const targetCompleted = !allChecked;
    const changed: DraftStep[] = [];
    for (const step of steps) {
      if (step.text.trim().length > 0 && step.completed !== targetCompleted) {
        step.completed = targetCompleted;
        step.updated_at = Date.now();
        changed.push(step);
      }
    }
    if (changed.length === 0) return;
    emitLocal();

    let anyDispatched = false;
    for (const step of changed) {
      if (!step.persisted) continue;
      const res = await dispatchToggleChecklistItem(engineClient, {
        itemId: step.id,
        completed: targetCompleted,
      });
      if (res.dispatched) anyDispatched = true;
    }
    if (anyDispatched) {
      await onMutated?.();
    }
  }

  function handleStepKeyDown(index: number, step: DraftStep, event: KeyboardEvent): void {
    if (event.key === 'Enter') {
      event.preventDefault();
      void insertStepBelow(index);
      return;
    }
    if (event.key === 'Backspace' && step.text === '') {
      event.preventDefault();
      void removeStep(step.id, true);
      return;
    }
    if (event.altKey && event.key === 'ArrowUp') {
      event.preventDefault();
      if (index > 0) {
        void reorderSteps(index, index - 1).then(() => focusStep(step.id));
      }
      return;
    }
    if (event.altKey && event.key === 'ArrowDown') {
      event.preventDefault();
      if (index < steps.length - 1) {
        void reorderSteps(index, index + 1).then(() => focusStep(step.id));
      }
      return;
    }
    if (!event.altKey && event.key === 'ArrowUp' && index > 0) {
      event.preventDefault();
      const prev = steps[index - 1];
      if (prev) void focusStep(prev.id);
      return;
    }
    if (!event.altKey && event.key === 'ArrowDown' && index < steps.length - 1) {
      event.preventDefault();
      const next = steps[index + 1];
      if (next) void focusStep(next.id);
    }
  }

  function handleStepPaste(index: number, event: ClipboardEvent): void {
    const raw = event.clipboardData?.getData('text/plain') ?? '';
    if (!raw.includes('\n') && !raw.includes('\r')) return;
    const lines = parsePastedChecklistLines(raw);
    if (lines.length <= 1) return;
    event.preventDefault();
    void insertPastedLinesAt(index, lines);
  }

  function handleFooterFocus(): void {
    if (readOnly) return;
    footerFocused = true;
    emitChecklistFocus();
  }

  function handleFooterBlur(event: FocusEvent): void {
    footerFocused = false;
    const related = event.relatedTarget;
    const movingWithinChecklist =
      related instanceof HTMLInputElement && Object.values(inputEls).includes(related);
    if (!movingWithinChecklist) {
      emitChecklistBlur(event);
    }
  }

  function handleFooterKeyDown(event: KeyboardEvent): void {
    if (readOnly) return;
    if (event.key === 'Enter') {
      event.preventDefault();
      void appendStepsFromFooter([newStepText]);
    }
  }

  function handleFooterPaste(event: ClipboardEvent): void {
    if (readOnly) return;
    const raw = event.clipboardData?.getData('text/plain') ?? '';
    if (!raw.includes('\n') && !raw.includes('\r')) return;
    const lines = parsePastedChecklistLines(raw);
    if (lines.length <= 1) return;
    event.preventDefault();
    void appendStepsFromFooter(lines);
  }

  function handleDragStart(index: number, event: DragEvent): void {
    dragFromIndex = index;
    if (event.dataTransfer) {
      event.dataTransfer.effectAllowed = 'move';
      event.dataTransfer.setData('text/plain', String(index));
    }
  }

  function handleDragOver(index: number, event: DragEvent): void {
    event.preventDefault();
    dragOverIndex = index;
    if (event.dataTransfer) {
      event.dataTransfer.dropEffect = 'move';
    }
  }

  function handleDrop(index: number, event: DragEvent): void {
    event.preventDefault();
    const from = dragFromIndex;
    dragFromIndex = null;
    dragOverIndex = null;
    if (from !== null && from !== index) {
      void reorderSteps(from, index);
    }
  }

  function handleDragEnd(): void {
    dragFromIndex = null;
    dragOverIndex = null;
  }
</script>

<div class="checklist-editor" data-testid={`checklist-editor-${taskId}`}>
  {#if persistedCount > 0}
    <div class="checklist-head">
      <span class="checklist-count" data-testid="checklist-progress-count">
        Checklist · {completedCount}/{persistedCount}
      </span>
      <button
        type="button"
        class="checklist-toggle-all"
        data-testid="checklist-toggle-all"
        onclick={() => void handleToggleAll()}
      >
        {allChecked ? 'Uncheck all' : 'Check all'}
      </button>
    </div>
  {/if}

  <ul class="steps-list" role="list">
    {#each steps as step, index (step.id)}
      <li
        class="step-row"
        class:done={step.completed}
        class:drag-over={dragOverIndex === index && dragFromIndex !== index}
        data-testid={`checklist-step-${step.id}`}
        draggable="true"
        ondragstart={(e) => handleDragStart(index, e)}
        ondragover={(e) => handleDragOver(index, e)}
        ondrop={(e) => handleDrop(index, e)}
        ondragend={handleDragEnd}
      >
        <span class="step-grip" aria-hidden="true" title="Drag or Alt+Up/Down to reorder">⋮⋮</span>

        <input
          type="checkbox"
          class="step-checkbox"
          checked={step.completed}
          data-testid={`checklist-step-check-${step.id}`}
          aria-label={step.completed ? `Uncheck "${step.text}"` : `Check "${step.text}"`}
          onchange={() => void toggleStep(step)}
        />

        <input
          use:registerInput={step.id}
          type="text"
          class="step-input"
          data-testid={`checklist-step-input-${step.id}`}
          placeholder="Step…"
          aria-label={`Checklist step ${index + 1}`}
          readonly={readOnly}
          disabled={readOnly}
          bind:value={step.text}
          oninput={() => handleStepInput(step)}
          onfocus={() => handleStepFocus(step)}
          onblur={(e) => void handleStepBlur(step, e)}
          onkeydown={(e) => {
            if (readOnly) return;
            handleStepKeyDown(index, step, e);
          }}
          onpaste={(e) => {
            if (readOnly) return;
            handleStepPaste(index, e);
          }}
        />

        <div class="step-actions">
          <button
            type="button"
            class="step-act-btn"
            data-testid={`checklist-step-up-${step.id}`}
            disabled={index === 0}
            aria-label={`Move step ${index + 1} up`}
            onclick={() => void reorderSteps(index, index - 1)}
          >
            ↑
          </button>
          <button
            type="button"
            class="step-act-btn"
            data-testid={`checklist-step-down-${step.id}`}
            disabled={index === steps.length - 1}
            aria-label={`Move step ${index + 1} down`}
            onclick={() => void reorderSteps(index, index + 1)}
          >
            ↓
          </button>
          <button
            type="button"
            class="step-act-btn step-del-btn"
            data-testid={`checklist-step-delete-${step.id}`}
            aria-label={`Delete step "${step.text}"`}
            onclick={() => void removeStep(step.id, false)}
          >
            ×
          </button>
        </div>
      </li>
    {/each}
  </ul>

  <div class="step-add-row">
    <input
      bind:this={addInputEl}
      type="text"
      class="step-add-input"
      data-testid="checklist-add-input"
      placeholder="+ Add checklist step…"
      autocomplete="off"
      readonly={readOnly}
      disabled={readOnly}
      bind:value={newStepText}
      oninput={handleFooterInput}
      onfocus={handleFooterFocus}
      onblur={handleFooterBlur}
      onkeydown={handleFooterKeyDown}
      onpaste={handleFooterPaste}
      aria-label="Add new checklist step"
    />
  </div>
</div>

<style>
  .checklist-editor {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 4px 0 6px;
  }

  .checklist-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-bottom: 2px;
  }

  .checklist-count {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }

  .checklist-toggle-all {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--accent);
    padding: 2px 6px;
    border-radius: 5px;
  }

  .checklist-toggle-all:hover {
    background: var(--accent-soft);
  }

  .steps-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .step-row {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 2px 4px;
    border-radius: 6px;
    border: 1px solid transparent;
  }

  .step-row.drag-over {
    border-top-color: var(--accent);
    background: var(--accent-soft);
  }

  .step-grip {
    font-size: 11px;
    color: var(--muted-faint);
    cursor: grab;
    user-select: none;
    letter-spacing: -1px;
    opacity: 0.55;
  }

  .step-row:hover .step-grip {
    opacity: 1;
  }

  .step-checkbox {
    width: 14px;
    height: 14px;
    accent-color: var(--accent);
    margin: 0;
    cursor: pointer;
    flex: none;
  }

  .step-input {
    flex: 1;
    min-width: 0;
    border: 0;
    border-bottom: 1px solid var(--line-soft);
    border-radius: 0;
    background: transparent;
    padding: 3px 2px;
    font-size: 13px;
    color: var(--ink-soft);
  }

  .step-input:focus {
    outline: none;
    border-bottom-color: var(--accent);
  }

  .step-row.done .step-input {
    color: var(--muted);
    text-decoration: line-through;
  }

  .step-actions {
    display: inline-flex;
    align-items: center;
    gap: 1px;
    opacity: 0.35;
    transition: opacity 0.12s ease;
  }

  .step-row:hover .step-actions,
  .step-row:focus-within .step-actions {
    opacity: 1;
  }

  .step-act-btn {
    padding: 2px 5px;
    font-size: 11.5px;
    color: var(--muted);
    border-radius: 4px;
    line-height: 1;
  }

  .step-act-btn:hover:not(:disabled) {
    color: var(--ink);
    background: var(--line-soft);
  }

  .step-del-btn:hover:not(:disabled) {
    color: var(--danger);
    background: var(--danger-soft);
  }

  .step-add-row {
    padding: 2px 4px 0 22px;
  }

  .step-add-input {
    width: 100%;
    border: 0;
    border-radius: 0;
    background: transparent;
    padding: 4px 2px;
    font-size: 12.5px;
    color: var(--ink);
  }

  .step-add-input:focus {
    outline: none;
    border-bottom: 1px solid var(--accent);
  }

  .step-add-input::placeholder {
    color: var(--muted-faint);
  }
</style>
