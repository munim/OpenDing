<script module lang="ts">
  import type { PlanningBucket } from '../../lib/engine/client';

  export interface WhenSelection {
    planning: PlanningBucket;
    evening: boolean;
  }

  export interface WhenPreview {
    label: string;
    selection: WhenSelection | null;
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
    tomorrowIso: string;
    currentDateIso: string | null;
    currentPlanning?: PlanningBucket;
    currentEvening?: boolean;
    onSelect: (selection: WhenSelection | null) => void | Promise<void>;
    onClose?: () => void;
    parseInput: (input: string) => WhenPreview | null;
    calendar: Snippet<[onSelectDate: (iso: string) => void]>;
  }

  let {
    variant,
    open = $bindable(false),
    anchor = null,
    forceMode = 'auto',
    todayIso,
    tomorrowIso,
    currentDateIso,
    currentPlanning,
    currentEvening = false,
    onSelect,
    onClose,
    parseInput,
    calendar,
  }: Props = $props();

  let nlInput = $state('');
  let inputEl = $state<HTMLInputElement | null>(null);

  const isQuickEntry = $derived(variant === 'quick-entry');
  const parsed = $derived(nlInput.trim() ? parseInput(nlInput) : null);
  const presets = $derived([
    {
      key: 'today', label: 'Today', icon: 'star',
      dateIso: todayIso, evening: false,
      active: currentDateIso === todayIso && !currentEvening,
    },
    {
      key: 'evening', label: 'This Evening', icon: 'moon',
      dateIso: todayIso, evening: true,
      active: currentEvening && (isQuickEntry || currentDateIso === todayIso),
    },
    {
      key: 'tomorrow', label: 'Tomorrow', icon: isQuickEntry ? 'sun' : 'calendar',
      dateIso: tomorrowIso, evening: false,
      active: currentDateIso === tomorrowIso,
    },
    {
      key: 'someday', label: 'Someday', icon: 'archive-box',
      dateIso: null, evening: false,
      active: currentPlanning === 'someday',
    },
  ] as const);

  $effect(() => {
    if (open) {
      if (isQuickEntry) nlInput = '';
      void tick().then(() => inputEl?.focus());
    } else if (!isQuickEntry) {
      nlInput = '';
    }
  });

  function confirmInput(): void {
    if (parsed) void onSelect(parsed.selection);
  }

  function onNlSubmit(event: SubmitEvent): void {
    event.preventDefault();
    confirmInput();
  }

  function onNlKeydown(event: KeyboardEvent): void {
    if (event.key === 'Enter') {
      event.preventDefault();
      confirmInput();
    }
  }
</script>

{#snippet dateInput()}
  <input
    bind:this={inputEl}
    bind:value={nlInput}
    type="text"
    class={isQuickEntry ? 'nl-input' : 'picker-input'}
    data-testid={isQuickEntry ? 'qe-nl-when' : 'when-nl-input'}
    placeholder={isQuickEntry ? 'tonight, next fri, +3d, dec 2 ↵' : 'today, tonight, next fri, +3d, nov 24…'}
    autocomplete="off"
    aria-label={isQuickEntry ? undefined : 'Natural language start date'}
    onkeydown={isQuickEntry ? onNlKeydown : undefined}
  />
{/snippet}

{#snippet pickerContent()}
  <div class={isQuickEntry ? 'when-panel' : 'picker-body'}>
    {#if isQuickEntry}
      <div class="nl-row">
        {@render dateInput()}
        {#if parsed}
          <button type="button" class="nl-badge" data-testid="qe-nl-preview" onclick={confirmInput}>
            {parsed.label}
          </button>
        {/if}
      </div>
    {:else}
      <form class="nl-form" onsubmit={onNlSubmit}>
        {@render dateInput()}
        {#if nlInput.trim()}
          <div class="nl-chip" class:valid={parsed !== null} data-testid="when-nl-preview">
            {#if parsed}
              <span>↵ {parsed.label}</span>
            {:else}
              <span>Unrecognized date</span>
            {/if}
          </div>
        {/if}
      </form>
    {/if}

    <div class={isQuickEntry ? 'when-grid' : 'preset-grid'}>
      {#each presets as preset (preset.key)}
        <button
          type="button"
          class={isQuickEntry ? 'when-chip' : 'preset-btn'}
          class:is-active={preset.active}
          data-testid={`${isQuickEntry ? 'qe-when' : 'when-preset'}-${preset.key}`}
          onclick={() => void onSelect({
            planning: preset.dateIso === null ? 'someday' : { scheduled: preset.dateIso },
            evening: preset.evening,
          })}
        >
          {#if !isQuickEntry && preset.key === 'today'}
            <span class="ico-sun"><Icon name={preset.icon} size={14} /></span>
          {:else if !isQuickEntry && preset.key === 'evening'}
            <span class="ico-moon"><Icon name={preset.icon} size={14} /></span>
          {:else}
            <Icon name={preset.icon} size={isQuickEntry ? 13 : 14} />
          {/if}
          <span>{preset.label}</span>
        </button>
      {/each}

      {#if isQuickEntry}
        <button
          type="button"
          class="when-chip when-clear"
          class:is-active={currentPlanning === undefined}
          data-testid="qe-when-clear"
          onclick={() => void onSelect(null)}
        >
          <span>Unscheduled</span>
        </button>
      {/if}
    </div>

    {@render calendar((iso) => void onSelect({ planning: { scheduled: iso }, evening: false }))}

    {#if !isQuickEntry}
      <div class="picker-foot">
        <button type="button" class="clear-btn" data-testid="when-clear-btn" onclick={() => void onSelect(null)}>
          Clear (Anytime)
        </button>
      </div>
    {/if}
  </div>
{/snippet}

{#if isQuickEntry}
  <FloatingSurface
    {open}
    {anchor}
    label="Schedule task"
    mobileTitle="When"
    {forceMode}
    testId="qe-pop-when"
    {onClose}
    children={pickerContent}
  />
{:else}
  <FloatingSurface
    bind:open
    {anchor}
    label="When"
    mobileTitle="When"
    {forceMode}
    testId="picker-when"
    {onClose}
    children={pickerContent}
  />
{/if}

<style>
  .picker-body,
  .when-panel {
    display: flex;
    flex-direction: column;
  }

  .picker-body {
    gap: 8px;
    min-width: 248px;
  }

  .when-panel {
    gap: 10px;
    width: 264px;
  }

  .nl-form,
  .nl-row {
    display: flex;
  }

  .nl-form {
    flex-direction: column;
    gap: 5px;
  }

  .nl-row {
    align-items: center;
    gap: 6px;
  }

  .picker-input,
  .nl-input {
    font-size: 12.5px;
    padding: 6px 9px;
    border-radius: 8px;
    background: var(--input);
  }

  .picker-input {
    width: 100%;
    border: 1px solid var(--card-border);
    color: var(--ink);
  }

  .nl-input {
    flex: 1;
    min-width: 0;
    border: 1px solid var(--line);
    color: var(--popover-text);
  }

  .nl-chip,
  .nl-badge {
    border-radius: 999px;
    font-size: 11px;
    font-weight: 600;
  }

  .nl-chip {
    display: inline-flex;
    align-items: center;
    align-self: flex-start;
    padding: 2px 8px;
    background: var(--line-soft);
    color: var(--muted);
  }

  .nl-chip.valid,
  .nl-badge {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .nl-badge {
    padding: 3px 8px;
    white-space: nowrap;
    flex: none;
  }

  .preset-grid,
  .when-grid {
    display: grid;
    gap: 5px;
  }

  .preset-grid {
    grid-template-columns: 1fr 1fr;
  }

  .when-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .preset-btn,
  .when-chip {
    align-items: center;
    gap: 6px;
    padding: 6px 9px;
    border-radius: 8px;
    font-size: 12.5px;
    color: var(--popover-text);
    background: var(--line-soft);
    border: 1px solid transparent;
  }

  .preset-btn {
    display: flex;
    font-weight: 520;
  }

  .when-chip {
    display: inline-flex;
    font-weight: 540;
  }

  .when-chip:hover {
    border-color: var(--card-border);
  }

  .preset-btn:hover,
  .preset-btn.is-active,
  .when-chip.is-active {
    background: var(--accent-soft);
    border-color: var(--select-border);
    color: var(--accent);
    font-weight: 600;
  }

  .ico-sun {
    color: var(--sun);
    display: inline-flex;
  }

  .ico-moon {
    color: var(--moon);
    display: inline-flex;
  }

  .when-clear {
    grid-column: 1 / -1;
    justify-content: center;
    color: var(--popover-muted);
  }

  .picker-foot {
    display: flex;
    justify-content: flex-end;
    padding-top: 6px;
    border-top: 1px solid var(--line);
  }

  .clear-btn {
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
    padding: 4px 8px;
    border-radius: 7px;
  }

  .clear-btn:hover {
    color: var(--danger);
    background: var(--danger-soft);
  }
</style>
