<script lang="ts">
  interface Props {
    buildMonth: (monthOffset: number) => {
      label: string;
      cells: readonly {
        iso: string;
        day: number;
        inMonth: boolean;
        isToday: boolean;
        isSelected: boolean;
      }[];
    };
    onSelectDate: (iso: string) => void;
    testIdPrefix?: string;
    variant?: 'task-editor' | 'quick-entry';
  }

  let {
    buildMonth,
    onSelectDate,
    testIdPrefix = 'mini-cal',
    variant = 'task-editor',
  }: Props = $props();

  let monthOffset = $state(0);
  const month = $derived(buildMonth(monthOffset));
  const isQuickEntry = $derived(variant === 'quick-entry');
  const weekdays = $derived(isQuickEntry
    ? ['Mo', 'Tu', 'We', 'Th', 'Fr', 'Sa', 'Su']
    : ['S', 'M', 'T', 'W', 'T', 'F', 'S']);
</script>

{#snippet weekdayHeadings()}
  {#each weekdays as day, index (index)}
    <span class={isQuickEntry ? 'mini-cal-dow' : 'mc-dow'} aria-hidden="true">{day}</span>
  {/each}
{/snippet}

<div class="mini-cal" class:qe-calendar={isQuickEntry} data-testid={testIdPrefix}>
  <div class={isQuickEntry ? 'mini-cal-head' : 'mc-head'}>
    <button
      type="button"
      class={isQuickEntry ? 'mini-cal-nav' : 'mc-nav'}
      aria-label="Previous month"
      data-testid={isQuickEntry ? 'qe-cal-prev' : undefined}
      onclick={() => (monthOffset -= 1)}
    >
      ‹
    </button>
    <span class={isQuickEntry ? 'mini-cal-title' : 'mc-title'}>{month.label}</span>
    <button
      type="button"
      class={isQuickEntry ? 'mini-cal-nav' : 'mc-nav'}
      aria-label="Next month"
      data-testid={isQuickEntry ? 'qe-cal-next' : undefined}
      onclick={() => (monthOffset += 1)}
    >
      ›
    </button>
  </div>
  {#if isQuickEntry}
    <div class="mini-cal-dows" aria-hidden="true">
      {@render weekdayHeadings()}
    </div>
  {/if}
  <div
    class={isQuickEntry ? 'mini-cal-grid' : 'mc-grid'}
    role={isQuickEntry ? undefined : 'grid'}
    aria-label={isQuickEntry ? undefined : month.label}
  >
    {#if !isQuickEntry}
      {@render weekdayHeadings()}
    {/if}
    {#each month.cells as cell (cell.iso)}
      <button
        type="button"
        class={isQuickEntry ? 'mini-cal-day' : 'mc-day'}
        class:muted-m={!isQuickEntry && !cell.inMonth}
        class:is-muted={isQuickEntry && !cell.inMonth}
        class:is-today={cell.isToday}
        class:is-picked={!isQuickEntry && cell.isSelected}
        class:is-selected={isQuickEntry && cell.isSelected}
        data-testid={`${isQuickEntry ? 'qe-cal' : testIdPrefix}-day-${cell.iso}`}
        aria-label={isQuickEntry ? undefined : cell.iso}
        aria-pressed={isQuickEntry ? undefined : cell.isSelected}
        onclick={() => onSelectDate(cell.iso)}
      >
        {cell.day}
      </button>
    {/each}
  </div>
</div>

<style>
  .mini-cal {
    margin-top: 8px;
    padding-top: 8px;
    border-top: 1px solid var(--line);
  }

  .mini-cal.qe-calendar {
    margin-top: 0;
    border-color: var(--line-soft);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .mc-head,
  .mini-cal-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .mc-head {
    margin-bottom: 5px;
  }

  .mc-title,
  .mini-cal-title {
    font-size: 12px;
    color: var(--popover-text);
  }

  .mc-title {
    font-weight: 650;
  }

  .mini-cal-title {
    font-weight: 620;
  }

  .mc-nav,
  .mini-cal-nav {
    color: var(--popover-muted);
    border-radius: 6px;
  }

  .mc-nav {
    padding: 2px 7px;
    font-size: 13px;
  }

  .mc-nav:hover {
    color: var(--popover-text);
    background: var(--row-hover);
  }

  .mini-cal-nav {
    width: 24px;
    height: 24px;
    padding: 0;
    display: grid;
    place-items: center;
    font-size: 15px;
    line-height: 1;
  }

  .mc-grid,
  .mini-cal-dows,
  .mini-cal-grid {
    display: grid;
    gap: 2px;
    text-align: center;
  }

  .mc-grid {
    grid-template-columns: repeat(7, 1fr);
  }

  .mini-cal-dows,
  .mini-cal-grid {
    grid-template-columns: repeat(7, minmax(0, 1fr));
  }

  .mc-dow,
  .mini-cal-dow {
    font-weight: 600;
    padding: 2px 0;
  }

  .mc-dow {
    font-size: 10px;
    color: var(--popover-muted);
  }

  .mini-cal-dow {
    font-size: 10.5px;
    color: var(--muted-faint);
  }

  .mc-day,
  .mini-cal-day {
    color: var(--popover-text);
    font-variant-numeric: tabular-nums;
  }

  .mc-day {
    padding: 4px 0;
    font-size: 11.5px;
    border-radius: 6px;
    text-align: center;
  }

  .mini-cal-day {
    height: 28px;
    padding: 0;
    border-radius: 7px;
    font-size: 12px;
    display: grid;
    place-items: center;
  }

  .mc-day:hover {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .mc-day.muted-m {
    opacity: 0.36;
  }

  .mini-cal-day.is-muted {
    color: var(--muted-faint);
    opacity: 0.6;
  }

  .mc-day.is-today,
  .mini-cal-day.is-today {
    color: var(--accent);
  }

  .mc-day.is-today {
    outline: 1.5px solid var(--accent);
    font-weight: 650;
  }

  .mini-cal-day.is-today {
    font-weight: 700;
    box-shadow: inset 0 0 0 1px var(--select-border);
  }

  .mc-day.is-picked,
  .mini-cal-day.is-selected {
    background: var(--accent);
    color: var(--accent-ink);
    font-weight: 650;
  }
</style>
