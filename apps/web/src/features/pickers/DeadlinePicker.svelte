<script module lang="ts">
  export interface DeadlinePreview {
    label: string;
    deadlineIso: string | null;
  }
</script>

<script lang="ts">
  import { tick, type Snippet } from 'svelte';
  import Icon from '../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';

  interface Props {
    variant: 'task-editor' | 'quick-entry';
    open?: boolean;
    anchor?: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    todayIso: string;
    currentDeadline: string | null;
    offsetDate: (days: number) => string;
    onSelect: (deadlineIso: string | null) => void | Promise<void>;
    onClose?: () => void;
    parseInput?: (input: string) => DeadlinePreview | null;
    calendar?: Snippet<[onSelectDate: (iso: string) => void]>;
  }

  let {
    variant,
    open = $bindable(false),
    anchor = null,
    forceMode = 'auto',
    todayIso,
    currentDeadline,
    offsetDate,
    onSelect,
    onClose,
    parseInput,
    calendar,
  }: Props = $props();

  let nlInput = $state('');
  let inputEl = $state<HTMLInputElement | null>(null);

  const isQuickEntry = $derived(variant === 'quick-entry');
  const parsed = $derived(parseInput?.(nlInput) ?? null);
  const presets = $derived([
    { iso: todayIso, label: isQuickEntry ? 'Due Today' : 'Today', id: 'today' },
    { iso: offsetDate(1), label: 'Tomorrow', id: 'tomorrow' },
    { iso: offsetDate(3), label: '+3 Days', id: isQuickEntry ? 'plus3' : '3d' },
    { iso: offsetDate(7), label: 'Next Week', id: isQuickEntry ? 'plus7' : 'week' },
  ]);

  $effect(() => {
    if (isQuickEntry) return;
    if (open) {
      void tick().then(() => inputEl?.focus());
    } else {
      nlInput = '';
    }
  });

  function onDateInput(event: Event): void {
    const target = event.currentTarget as HTMLInputElement;
    void onSelect(target.value || null);
  }

  async function onNlSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (parsed) await onSelect(parsed.deadlineIso);
  }
</script>

{#snippet pickerContent()}
  <div class={isQuickEntry ? 'dl-panel' : 'picker-body'}>
    {#if !isQuickEntry}
      <form class="nl-form" onsubmit={onNlSubmit}>
        <input
          bind:this={inputEl}
          type="text"
          class="picker-input"
          data-testid="deadline-nl-input"
          placeholder="fri, in 5d, dec 2, eom, clear…"
          bind:value={nlInput}
          autocomplete="off"
          aria-label="Natural language deadline"
        />
        {#if nlInput.trim()}
          <div class="nl-chip" class:valid={parsed !== null} data-testid="deadline-nl-preview">
            {#if parsed}
              <span>↵ {parsed.label}</span>
            {:else}
              <span>Unrecognized date</span>
            {/if}
          </div>
        {/if}
      </form>
    {/if}

    <div class={isQuickEntry ? 'dl-grid' : 'preset-grid'}>
      {#each presets as preset (preset.id)}
        <button
          type="button"
          class={isQuickEntry ? 'dl-chip' : 'preset-btn'}
          class:is-active={currentDeadline === preset.iso}
          data-testid={`${isQuickEntry ? 'qe-dl' : 'deadline-preset'}-${preset.id}`}
          onclick={() => void onSelect(preset.iso)}
        >
          <Icon name="flag" size={isQuickEntry ? 13 : 13.5} />
          <span>{preset.label}</span>
        </button>
      {/each}
    </div>

    {#if isQuickEntry}
      <div class="dl-custom-row">
        <input
          type="date"
          class="dl-date-input"
          data-testid="qe-dl-date"
          aria-label="Custom deadline date"
          value={currentDeadline ?? ''}
          onchange={onDateInput}
        />
        {#if currentDeadline}
          <button type="button" class="dl-clear" data-testid="qe-dl-clear" onclick={() => void onSelect(null)}>
            Clear ×
          </button>
        {/if}
      </div>
    {:else}
      {@render calendar?.((iso) => void onSelect(iso))}

      <div class="picker-foot">
        <button type="button" class="clear-btn" data-testid="deadline-clear-btn" onclick={() => void onSelect(null)}>
          Clear Deadline
        </button>
      </div>
    {/if}
  </div>
{/snippet}

{#if isQuickEntry}
  <FloatingSurface
    {open}
    {anchor}
    label="Set deadline"
    mobileTitle="Deadline"
    {forceMode}
    testId="qe-pop-deadline"
    {onClose}
    children={pickerContent}
  />
{:else}
  <FloatingSurface
    bind:open
    {anchor}
    label="Deadline"
    mobileTitle="Deadline"
    {forceMode}
    testId="picker-deadline"
    {onClose}
    children={pickerContent}
  />
{/if}

<style>
  .dl-panel,
  .picker-body {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .dl-panel {
    width: 248px;
  }

  .picker-body {
    min-width: 248px;
  }

  .dl-grid,
  .preset-grid {
    display: grid;
    gap: 5px;
  }

  .dl-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .preset-grid {
    grid-template-columns: 1fr 1fr;
  }

  .dl-chip,
  .preset-btn {
    align-items: center;
    gap: 6px;
    padding: 6px 9px;
    border-radius: 8px;
    font-size: 12.5px;
    color: var(--popover-text);
    background: var(--line-soft);
    border: 1px solid transparent;
  }

  .dl-chip {
    display: inline-flex;
    font-weight: 540;
  }

  .preset-btn {
    display: flex;
    font-weight: 520;
  }

  .dl-chip:hover {
    border-color: var(--card-border);
  }

  .dl-chip.is-active {
    background: var(--danger-soft);
    color: var(--danger);
    font-weight: 600;
  }

  .preset-btn:hover,
  .preset-btn.is-active {
    background: var(--accent-soft);
    border-color: var(--select-border);
    color: var(--accent);
    font-weight: 600;
  }

  .dl-custom-row {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .nl-form {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .dl-date-input,
  .picker-input {
    font-size: 12.5px;
    border-radius: 8px;
    background: var(--input);
  }

  .dl-date-input {
    flex: 1;
    min-width: 0;
    padding: 5px 8px;
    border: 1px solid var(--line);
    color: var(--popover-text);
  }

  .picker-input {
    width: 100%;
    padding: 6px 9px;
    border: 1px solid var(--card-border);
    color: var(--ink);
  }

  .nl-chip {
    display: inline-flex;
    align-items: center;
    align-self: flex-start;
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 600;
    background: var(--line-soft);
    color: var(--muted);
  }

  .nl-chip.valid {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .picker-foot {
    display: flex;
    justify-content: flex-end;
    padding-top: 6px;
    border-top: 1px solid var(--line);
  }

  .dl-clear,
  .clear-btn {
    font-size: 12px;
    font-weight: 600;
    color: var(--danger);
  }

  .dl-clear {
    padding: 4px 7px;
    white-space: nowrap;
  }

  .clear-btn {
    padding: 4px 8px;
    border-radius: 7px;
  }

  .clear-btn:hover {
    background: var(--danger-soft);
  }
</style>
