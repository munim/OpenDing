<script lang="ts">
  import Icon from '../../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../../lib/ui/FloatingSurface.svelte';
  import { addDaysIso } from '../dateUtils';

  interface Props {
    open: boolean;
    anchor: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    todayIso: string;
    currentDeadline: string | null;
    onSelect: (deadline: string | null) => void;
    onClose: () => void;
  }

  let {
    open,
    anchor,
    forceMode = 'auto',
    todayIso,
    currentDeadline,
    onSelect,
    onClose,
  }: Props = $props();

  const tomorrowIso = $derived(addDaysIso(todayIso, 1) ?? todayIso);
  const plus3Iso = $derived(addDaysIso(todayIso, 3) ?? todayIso);
  const plus7Iso = $derived(addDaysIso(todayIso, 7) ?? todayIso);

  function choose(iso: string | null): void {
    onSelect(iso);
    onClose();
  }

  function onDateInput(event: Event): void {
    const target = event.currentTarget as HTMLInputElement;
    choose(target.value || null);
  }
</script>

<FloatingSurface
  {open}
  {anchor}
  align="start"
  label="Set deadline"
  mobileTitle="Deadline"
  {forceMode}
  testId="qe-pop-deadline"
  {onClose}
>
  <div class="dl-panel">
    <div class="dl-grid">
      <button
        type="button"
        class="dl-chip"
        class:is-active={currentDeadline === todayIso}
        data-testid="qe-dl-today"
        onclick={() => choose(todayIso)}
      >
        <Icon name="flag" size={13} />
        <span>Due Today</span>
      </button>

      <button
        type="button"
        class="dl-chip"
        class:is-active={currentDeadline === tomorrowIso}
        data-testid="qe-dl-tomorrow"
        onclick={() => choose(tomorrowIso)}
      >
        <Icon name="flag" size={13} />
        <span>Tomorrow</span>
      </button>

      <button
        type="button"
        class="dl-chip"
        class:is-active={currentDeadline === plus3Iso}
        data-testid="qe-dl-plus3"
        onclick={() => choose(plus3Iso)}
      >
        <Icon name="flag" size={13} />
        <span>+3 Days</span>
      </button>

      <button
        type="button"
        class="dl-chip"
        class:is-active={currentDeadline === plus7Iso}
        data-testid="qe-dl-plus7"
        onclick={() => choose(plus7Iso)}
      >
        <Icon name="flag" size={13} />
        <span>Next Week</span>
      </button>
    </div>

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
        <button
          type="button"
          class="dl-clear"
          data-testid="qe-dl-clear"
          onclick={() => choose(null)}
        >
          Clear ×
        </button>
      {/if}
    </div>
  </div>
</FloatingSurface>

<style>
  .dl-panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
    width: 248px;
  }

  .dl-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 5px;
  }

  .dl-chip {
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

  .dl-chip:hover {
    border-color: var(--card-border);
  }

  .dl-chip.is-active {
    background: var(--danger-soft);
    color: var(--danger);
    font-weight: 600;
  }

  .dl-custom-row {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .dl-date-input {
    flex: 1;
    min-width: 0;
    font-size: 12.5px;
    padding: 5px 8px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--popover-text);
  }

  .dl-clear {
    font-size: 12px;
    font-weight: 600;
    color: var(--danger);
    padding: 4px 7px;
    white-space: nowrap;
  }
</style>
