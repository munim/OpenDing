<script lang="ts">
  import { tick } from 'svelte';
  import Icon from '../../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../../lib/ui/FloatingSurface.svelte';
  import { addDaysIso, buildMiniCalendarMonth, formatHumanDate } from '../dateUtils';
  import { parseNaturalDate } from '../parser';
  import type { QuickEntryWhen } from '../types';

  interface Props {
    open: boolean;
    anchor: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    todayIso: string;
    currentWhen: QuickEntryWhen | null;
    onSelect: (when: QuickEntryWhen | null) => void;
    onClose: () => void;
  }

  let {
    open,
    anchor,
    forceMode = 'auto',
    todayIso,
    currentWhen,
    onSelect,
    onClose,
  }: Props = $props();

  let nlInput = $state('');
  let monthOffset = $state(0);
  let inputEl = $state<HTMLInputElement | null>(null);

  $effect(() => {
    if (open) {
      nlInput = '';
      monthOffset = 0;
      void tick().then(() => inputEl?.focus());
    }
  });

  const tomorrowIso = $derived(addDaysIso(todayIso, 1) ?? todayIso);

  const selectedDateIso = $derived(
    currentWhen && typeof currentWhen.planning === 'object' && 'scheduled' in currentWhen.planning
      ? currentWhen.planning.scheduled
      : null,
  );

  const parsedPreview = $derived(nlInput.trim() ? parseNaturalDate(nlInput, todayIso) : null);

  const previewLabel = $derived.by(() => {
    if (!parsedPreview) return '';
    if (parsedPreview.evening_intent) return 'This Evening';
    if (parsedPreview.planning === 'someday') return 'Someday';
    if (parsedPreview.planning === 'active') return 'Anytime';
    return formatHumanDate(parsedPreview.planning.scheduled, todayIso);
  });

  const calendarMonth = $derived(buildMiniCalendarMonth(todayIso, monthOffset, selectedDateIso));

  const isTodayActive = $derived(
    selectedDateIso === todayIso && Boolean(currentWhen && !currentWhen.evening_intent),
  );
  const isEveningActive = $derived(Boolean(currentWhen?.evening_intent));
  const isTomorrowActive = $derived(selectedDateIso === tomorrowIso);
  const isSomedayActive = $derived(currentWhen?.planning === 'someday');
  const isUnscheduled = $derived(currentWhen === null);

  function choose(next: QuickEntryWhen | null): void {
    onSelect(next);
    onClose();
  }

  function onNlKeydown(event: KeyboardEvent): void {
    if (event.key === 'Enter') {
      event.preventDefault();
      if (parsedPreview) {
        choose(parsedPreview);
      }
    }
  }
</script>

<FloatingSurface
  {open}
  {anchor}
  align="start"
  label="Schedule task"
  mobileTitle="When"
  {forceMode}
  testId="qe-pop-when"
  {onClose}
>
  <div class="when-panel">
    <div class="nl-row">
      <input
        bind:this={inputEl}
        bind:value={nlInput}
        type="text"
        class="nl-input"
        data-testid="qe-nl-when"
        placeholder="tonight, next fri, +3d, dec 2 ↵"
        autocomplete="off"
        onkeydown={onNlKeydown}
      />
      {#if previewLabel}
        <button
          type="button"
          class="nl-badge"
          data-testid="qe-nl-preview"
          onclick={() => parsedPreview && choose(parsedPreview)}
        >
          {previewLabel}
        </button>
      {/if}
    </div>

    <div class="when-grid">
      <button
        type="button"
        class="when-chip"
        class:is-active={isTodayActive}
        data-testid="qe-when-today"
        onclick={() => choose({ planning: { scheduled: todayIso }, evening_intent: false })}
      >
        <Icon name="star" size={13} />
        <span>Today</span>
      </button>

      <button
        type="button"
        class="when-chip"
        class:is-active={isEveningActive}
        data-testid="qe-when-evening"
        onclick={() => choose({ planning: { scheduled: todayIso }, evening_intent: true })}
      >
        <Icon name="moon" size={13} />
        <span>This Evening</span>
      </button>

      <button
        type="button"
        class="when-chip"
        class:is-active={isTomorrowActive}
        data-testid="qe-when-tomorrow"
        onclick={() => choose({ planning: { scheduled: tomorrowIso }, evening_intent: false })}
      >
        <Icon name="sun" size={13} />
        <span>Tomorrow</span>
      </button>

      <button
        type="button"
        class="when-chip"
        class:is-active={isSomedayActive}
        data-testid="qe-when-someday"
        onclick={() => choose({ planning: 'someday', evening_intent: false })}
      >
        <Icon name="archive-box" size={13} />
        <span>Someday</span>
      </button>

      <button
        type="button"
        class="when-chip when-clear"
        class:is-active={isUnscheduled}
        data-testid="qe-when-clear"
        onclick={() => choose(null)}
      >
        <span>Unscheduled</span>
      </button>
    </div>

    <div class="mini-cal" data-testid="qe-mini-cal">
      <div class="mini-cal-head">
        <button
          type="button"
          class="mini-cal-nav"
          aria-label="Previous month"
          data-testid="qe-cal-prev"
          onclick={() => (monthOffset -= 1)}
        >
          ‹
        </button>
        <span class="mini-cal-title">{calendarMonth.label}</span>
        <button
          type="button"
          class="mini-cal-nav"
          aria-label="Next month"
          data-testid="qe-cal-next"
          onclick={() => (monthOffset += 1)}
        >
          ›
        </button>
      </div>

      <div class="mini-cal-dows" aria-hidden="true">
        <span>Mo</span>
        <span>Tu</span>
        <span>We</span>
        <span>Th</span>
        <span>Fr</span>
        <span>Sa</span>
        <span>Su</span>
      </div>

      <div class="mini-cal-grid">
        {#each calendarMonth.cells as cell (cell.iso)}
          <button
            type="button"
            class="mini-cal-day"
            class:is-muted={!cell.inMonth}
            class:is-today={cell.isToday}
            class:is-selected={cell.isSelected}
            data-testid={`qe-cal-day-${cell.iso}`}
            onclick={() => choose({ planning: { scheduled: cell.iso }, evening_intent: false })}
          >
            {cell.day}
          </button>
        {/each}
      </div>
    </div>
  </div>
</FloatingSurface>

<style>
  .when-panel {
    display: flex;
    flex-direction: column;
    gap: 10px;
    width: 264px;
  }

  .nl-row {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .nl-input {
    flex: 1;
    min-width: 0;
    font-size: 12.5px;
    padding: 6px 9px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--popover-text);
  }

  .nl-badge {
    font-size: 11px;
    font-weight: 600;
    color: var(--accent);
    background: var(--accent-soft);
    border-radius: 999px;
    padding: 3px 8px;
    white-space: nowrap;
    flex: none;
  }

  .when-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 5px;
  }

  .when-chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 6px 9px;
    border-radius: 8px;
    font-size: 12.5px;
    font-weight: 540;
    color: var(--popover-text);
    background: var(--line-soft);
    border: 1px solid transparent;
  }

  .when-chip:hover {
    border-color: var(--card-border);
  }

  .when-chip.is-active {
    background: var(--accent-soft);
    border-color: var(--select-border);
    color: var(--accent);
    font-weight: 600;
  }

  .when-clear {
    grid-column: 1 / -1;
    justify-content: center;
    color: var(--popover-muted);
  }

  .mini-cal {
    border-top: 1px solid var(--line-soft);
    padding-top: 8px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .mini-cal-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .mini-cal-title {
    font-size: 12px;
    font-weight: 620;
    color: var(--popover-text);
  }

  .mini-cal-nav {
    width: 24px;
    height: 24px;
    padding: 0;
    display: grid;
    place-items: center;
    border-radius: 6px;
    color: var(--popover-muted);
    font-size: 15px;
    line-height: 1;
  }

  .mini-cal-dows,
  .mini-cal-grid {
    display: grid;
    grid-template-columns: repeat(7, minmax(0, 1fr));
    gap: 2px;
    text-align: center;
  }

  .mini-cal-dows span {
    font-size: 10.5px;
    font-weight: 600;
    color: var(--muted-faint);
    padding: 2px 0;
  }

  .mini-cal-day {
    height: 28px;
    padding: 0;
    border-radius: 7px;
    font-size: 12px;
    font-variant-numeric: tabular-nums;
    display: grid;
    place-items: center;
    color: var(--popover-text);
  }

  .mini-cal-day.is-muted {
    color: var(--muted-faint);
    opacity: 0.6;
  }

  .mini-cal-day.is-today {
    color: var(--accent);
    font-weight: 700;
    box-shadow: inset 0 0 0 1px var(--select-border);
  }

  .mini-cal-day.is-selected {
    background: var(--accent);
    color: #ffffff;
    font-weight: 650;
  }
</style>
