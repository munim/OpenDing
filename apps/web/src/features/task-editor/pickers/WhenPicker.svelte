<script lang="ts">
  import { tick } from 'svelte';
  import type { PlanningBucket } from '../../../lib/engine/client';
  import Icon from '../../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../../lib/ui/FloatingSurface.svelte';
  import { offsetIsoDate } from '../../views/model';
  import { parseNaturalDate } from '../model';
  import MiniCalendar from './MiniCalendar.svelte';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    todayIso: string;
    currentStartDate: string | null;
    currentPlanning?: PlanningBucket;
    currentEvening?: boolean;
    onSelectWhen: (planning: PlanningBucket, evening: boolean) => void | Promise<void>;
    onClearWhen: () => void | Promise<void>;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    todayIso,
    currentStartDate,
    currentPlanning,
    currentEvening = false,
    onSelectWhen,
    onClearWhen,
    onClose,
  }: Props = $props();

  let nlInput = $state('');
  let nlInputEl = $state<HTMLInputElement | null>(null);
  const parsed = $derived(parseNaturalDate(nlInput, todayIso));
  const tomorrowIso = $derived(offsetIsoDate(todayIso, 1));

  const isTodayActive = $derived(
    currentStartDate === todayIso && !currentEvening,
  );
  const isEveningActive = $derived(
    currentStartDate === todayIso && currentEvening,
  );
  const isTomorrowActive = $derived(currentStartDate === tomorrowIso);
  const isSomedayActive = $derived(currentPlanning === 'someday');

  $effect(() => {
    if (open) {
      void tick().then(() => nlInputEl?.focus());
    } else {
      nlInput = '';
    }
  });

  async function applySelection(planning: PlanningBucket, evening: boolean): Promise<void> {
    await onSelectWhen(planning, evening);
    open = false;
    onClose?.();
  }

  async function handleClear(): Promise<void> {
    await onClearWhen();
    open = false;
    onClose?.();
  }

  async function handleSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!parsed) return;
    if (parsed.kind === 'clear' || parsed.kind === 'anytime') {
      await handleClear();
      return;
    }
    if (parsed.planning) {
      await applySelection(parsed.planning, Boolean(parsed.evening));
    }
  }
</script>

<FloatingSurface
  bind:open
  {anchor}
  label="When"
  mobileTitle="When"
  testId="picker-when"
  {onClose}
>
  <div class="picker-body">
    <form class="nl-form" onsubmit={handleSubmit}>
      <input
        bind:this={nlInputEl}
        type="text"
        class="picker-input"
        data-testid="when-nl-input"
        placeholder="today, tonight, next fri, +3d, nov 24…"
        bind:value={nlInput}
        autocomplete="off"
        aria-label="Natural language start date"
      />
      {#if nlInput.trim()}
        <div
          class="nl-chip"
          class:valid={parsed !== null}
          data-testid="when-nl-preview"
        >
          {#if parsed}
            <span>↵ {parsed.label}</span>
          {:else}
            <span>Unrecognized date</span>
          {/if}
        </div>
      {/if}
    </form>

    <div class="preset-grid">
      <button
        type="button"
        class="preset-btn"
        class:is-active={isTodayActive}
        data-testid="when-preset-today"
        onclick={() => void applySelection({ scheduled: todayIso }, false)}
      >
        <span class="ico-sun"><Icon name="star" size={14} /></span>
        <span>Today</span>
      </button>
      <button
        type="button"
        class="preset-btn"
        class:is-active={isEveningActive}
        data-testid="when-preset-evening"
        onclick={() => void applySelection({ scheduled: todayIso }, true)}
      >
        <span class="ico-moon"><Icon name="moon" size={14} /></span>
        <span>This Evening</span>
      </button>
      <button
        type="button"
        class="preset-btn"
        class:is-active={isTomorrowActive}
        data-testid="when-preset-tomorrow"
        onclick={() => void applySelection({ scheduled: tomorrowIso }, false)}
      >
        <Icon name="calendar" size={14} />
        <span>Tomorrow</span>
      </button>
      <button
        type="button"
        class="preset-btn"
        class:is-active={isSomedayActive}
        data-testid="when-preset-someday"
        onclick={() => void applySelection('someday', false)}
      >
        <Icon name="archive-box" size={14} />
        <span>Someday</span>
      </button>
    </div>

    <MiniCalendar
      {todayIso}
      selectedIso={currentStartDate}
      testIdPrefix="when-cal"
      onSelectDate={(iso) => void applySelection({ scheduled: iso }, false)}
    />

    <div class="picker-foot">
      <button
        type="button"
        class="clear-btn"
        data-testid="when-clear-btn"
        onclick={() => void handleClear()}
      >
        Clear (Anytime)
      </button>
    </div>
  </div>
</FloatingSurface>

<style>
  .picker-body {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 248px;
  }

  .nl-form {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .picker-input {
    width: 100%;
    font-size: 12.5px;
    padding: 6px 9px;
    border-radius: 8px;
    border: 1px solid var(--card-border);
    background: var(--input);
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

  .preset-grid {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 5px;
  }

  .preset-btn {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 9px;
    border-radius: 8px;
    font-size: 12.5px;
    font-weight: 520;
    color: var(--popover-text);
    background: var(--line-soft);
    border: 1px solid transparent;
  }

  .preset-btn:hover,
  .preset-btn.is-active {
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
