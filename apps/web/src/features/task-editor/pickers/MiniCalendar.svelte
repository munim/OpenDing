<script lang="ts">
  import { parseIsoDate } from '../../views/model';
  import { buildMiniCalendar } from '../model';

  interface Props {
    todayIso: string;
    selectedIso: string | null;
    onSelectDate: (iso: string) => void;
    testIdPrefix?: string;
  }

  let {
    todayIso,
    selectedIso,
    onSelectDate,
    testIdPrefix = 'mini-cal',
  }: Props = $props();

  const initialDate = $derived(parseIsoDate(selectedIso ?? todayIso));
  let monthOffset = $state(0);

  const viewDate = $derived.by(() => {
    const base = initialDate;
    return new Date(base.getFullYear(), base.getMonth() + monthOffset, 1, 12, 0, 0, 0);
  });

  const monthTitle = $derived(
    viewDate.toLocaleDateString(undefined, { month: 'long', year: 'numeric' }),
  );

  const cells = $derived(
    buildMiniCalendar(
      viewDate.getFullYear(),
      viewDate.getMonth(),
      todayIso,
      selectedIso,
    ),
  );

  const DOW = ['S', 'M', 'T', 'W', 'T', 'F', 'S'];
</script>

<div class="mini-cal" data-testid={testIdPrefix}>
  <div class="mc-head">
    <button
      type="button"
      class="mc-nav"
      aria-label="Previous month"
      onclick={() => (monthOffset -= 1)}
    >
      ‹
    </button>
    <span class="mc-title">{monthTitle}</span>
    <button
      type="button"
      class="mc-nav"
      aria-label="Next month"
      onclick={() => (monthOffset += 1)}
    >
      ›
    </button>
  </div>
  <div class="mc-grid" role="grid" aria-label={monthTitle}>
    {#each DOW as d, idx (idx)}
      <span class="mc-dow" aria-hidden="true">{d}</span>
    {/each}
    {#each cells as cell (cell.iso)}
      <button
        type="button"
        class="mc-day"
        class:muted-m={!cell.inMonth}
        class:is-today={cell.isToday}
        class:is-picked={cell.isSelected}
        data-testid={`${testIdPrefix}-day-${cell.iso}`}
        aria-label={cell.iso}
        aria-pressed={cell.isSelected}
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

  .mc-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 12px;
    font-weight: 650;
    color: var(--popover-text);
    margin-bottom: 5px;
  }

  .mc-nav {
    color: var(--popover-muted);
    padding: 2px 7px;
    font-size: 13px;
    border-radius: 6px;
  }

  .mc-nav:hover {
    color: var(--popover-text);
    background: var(--row-hover);
  }

  .mc-grid {
    display: grid;
    grid-template-columns: repeat(7, 1fr);
    gap: 2px;
    text-align: center;
  }

  .mc-dow {
    font-size: 10px;
    color: var(--popover-muted);
    font-weight: 600;
    padding: 2px 0;
  }

  .mc-day {
    padding: 4px 0;
    font-size: 11.5px;
    border-radius: 6px;
    color: var(--popover-text);
    text-align: center;
    font-variant-numeric: tabular-nums;
  }

  .mc-day:hover {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .mc-day.is-today {
    outline: 1.5px solid var(--accent);
    color: var(--accent);
    font-weight: 650;
  }

  .mc-day.is-picked {
    background: var(--accent);
    color: #ffffff;
    font-weight: 650;
  }

  .mc-day.muted-m {
    opacity: 0.36;
  }
</style>
