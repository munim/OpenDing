<script lang="ts">
  import type { EngineClient } from '../../lib/engine/client';
  import {
    buildSequenceOrderKeys,
    dispatchReorderChecklistItem,
    dispatchToggleChecklistItem,
    dispatchUpsertChecklistItem,
    generateChecklistId,
    parsePastedChecklistLines,
    type ChecklistItemEntity,
  } from './model';

  interface Props {
    taskId: string;
    items: readonly ChecklistItemEntity[];
    disabled?: boolean;
    engineClient?: EngineClient | null;
    onMutated?: () => void | Promise<void>;
    onLocalChange?: (items: ChecklistItemEntity[]) => void;
  }

  let {
    taskId,
    items,
    disabled = false,
    engineClient = null,
    onMutated,
    onLocalChange,
  }: Props = $props();

  let draftText = $state('');
  let busy = $state(false);
  let localOverride = $state<ChecklistItemEntity[] | null>(null);

  // Clear local fallback override whenever canonical items prop updates from engine
  $effect(() => {
    void items;
    localOverride = null;
  });

  const displayItems = $derived(localOverride ?? items);

  async function handleToggle(item: ChecklistItemEntity): Promise<void> {
    const nextCompleted = !item.completed;
    const outcome = await dispatchToggleChecklistItem(engineClient, {
      itemId: item.id,
      completed: nextCompleted,
    });

    if (outcome.dispatched) {
      await onMutated?.();
    } else {
      const updated = displayItems.map((entry) =>
        entry.id === item.id
          ? { ...entry, completed: nextCompleted, updated_at: Date.now() }
          : entry,
      );
      localOverride = updated;
      onLocalChange?.(updated);
    }
  }

  async function addSteps(texts: string[]): Promise<void> {
    const clean = texts.map((t) => t.trim()).filter(Boolean);
    if (clean.length === 0 || busy) return;
    busy = true;
    try {
      const now = Date.now();
      const created: ChecklistItemEntity[] = clean.map((text, idx) => ({
        id: generateChecklistId(),
        task_id: taskId,
        text,
        completed: false,
        created_at: now + idx,
        updated_at: now + idx,
      }));

      const combined = [...displayItems, ...created];
      const keys = buildSequenceOrderKeys(combined.length);
      let anyDispatched = false;

      for (let i = 0; i < created.length; i += 1) {
        const entry = created[i]!;
        const outcome = await dispatchUpsertChecklistItem(engineClient, {
          itemId: entry.id,
          taskId,
          text: entry.text,
          completed: false,
        });
        if (outcome.dispatched) {
          anyDispatched = true;
        }
      }

      if (anyDispatched) {
        // Re-index every item in `combined` so previously unordered items
        // receive consistent order keys ahead of newly appended steps.
        for (let i = 0; i < combined.length; i += 1) {
          await dispatchReorderChecklistItem(engineClient, {
            taskId,
            itemId: combined[i]!.id,
            position: keys[i]!,
          });
        }
      }

      draftText = '';
      if (anyDispatched) {
        await onMutated?.();
      } else {
        localOverride = combined;
        onLocalChange?.(combined);
      }
    } finally {
      busy = false;
    }
  }

  function handleKeyDown(event: KeyboardEvent): void {
    if (event.key === 'Enter') {
      event.preventDefault();
      void addSteps([draftText]);
    }
  }

  function handlePaste(event: ClipboardEvent): void {
    const raw = event.clipboardData?.getData('text/plain') ?? '';
    if (!raw.includes('\n') && !raw.includes('\r')) return;
    const lines = parsePastedChecklistLines(raw);
    if (lines.length <= 1) return;
    event.preventDefault();
    void addSteps(lines);
  }
</script>

<div
  class="inline-chk-drawer"
  data-testid={`inline-chk-peek-${taskId}`}
  role="region"
  aria-label="Checklist peek"
>
  {#if displayItems.length > 0}
    <div class="inline-chk-list">
      {#each displayItems as step (step.id)}
        <label
          class="inline-chk-row"
          class:done={step.completed}
          data-testid={`inline-chk-row-${step.id}`}
        >
          <input
            type="checkbox"
            checked={step.completed}
            data-testid={`inline-chk-toggle-${step.id}`}
            onchange={() => void handleToggle(step)}
          />
          <span class="inline-chk-text">{step.text}</span>
        </label>
      {/each}
    </div>
  {/if}

  {#if !disabled}
    <input
      type="text"
      class="inline-chk-add"
      data-testid={`inline-chk-add-${taskId}`}
      placeholder="+ Add step inline ↵"
      autocomplete="off"
      disabled={busy}
      bind:value={draftText}
      onkeydown={handleKeyDown}
      onpaste={handlePaste}
      aria-label="Add checklist step inline"
    />
  {/if}
</div>

<style>
  .inline-chk-drawer {
    margin: 2px 4px 8px var(--spine-col, 28px);
    padding: 8px 11px;
    border-radius: 10px;
    background: var(--line-soft);
    border: 1px solid var(--line);
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .inline-chk-list {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .inline-chk-row {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 12.5px;
    color: var(--ink-soft);
    cursor: pointer;
    line-height: 1.4;
  }

  .inline-chk-row input[type='checkbox'] {
    width: 14px;
    height: 14px;
    accent-color: var(--accent);
    margin: 0;
    cursor: pointer;
    flex: none;
  }

  .inline-chk-row.done .inline-chk-text {
    text-decoration: line-through;
    color: var(--muted);
  }

  .inline-chk-text {
    min-width: 0;
    word-break: break-word;
  }

  .inline-chk-add {
    border: 0;
    border-top: 1px dashed var(--line);
    border-radius: 0;
    padding: 5px 2px 1px;
    margin-top: 2px;
    background: transparent;
    font-size: 12px;
    color: var(--ink);
    width: 100%;
    outline: none;
  }

  .inline-chk-add:focus-visible {
    outline: none;
    border-top-color: var(--accent);
  }

  .inline-chk-add::placeholder {
    color: var(--muted-faint);
  }

  @media (max-width: 780px) {
    .inline-chk-row {
      min-height: 36px;
      font-size: 14px;
      gap: 10px;
    }

    .inline-chk-add {
      min-height: 36px;
      font-size: 13.5px;
    }
  }
</style>
