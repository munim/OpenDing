<script lang="ts">
  import { tick } from 'svelte';
  import Icon from '../../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../../lib/ui/FloatingSurface.svelte';
  import { offsetIsoDate } from '../../views/model';
  import { parseNaturalDate } from '../model';
  import MiniCalendar from './MiniCalendar.svelte';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    todayIso: string;
    currentDeadline: string | null;
    onSelectDeadline: (deadlineIso: string | null) => void | Promise<void>;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    todayIso,
    currentDeadline,
    onSelectDeadline,
    onClose,
  }: Props = $props();

  let nlInput = $state('');
  let nlInputEl = $state<HTMLInputElement | null>(null);
  const parsed = $derived(parseNaturalDate(nlInput, todayIso));

  const presets = $derived([
    { id: 'today', label: 'Today', iso: todayIso },
    { id: 'tomorrow', label: 'Tomorrow', iso: offsetIsoDate(todayIso, 1) },
    { id: '3d', label: '+3 Days', iso: offsetIsoDate(todayIso, 3) },
    { id: 'week', label: 'Next Week', iso: offsetIsoDate(todayIso, 7) },
  ]);

  $effect(() => {
    if (open) {
      void tick().then(() => nlInputEl?.focus());
    } else {
      nlInput = '';
    }
  });

  async function applyDeadline(iso: string | null): Promise<void> {
    await onSelectDeadline(iso);
    open = false;
    onClose?.();
  }

  async function handleSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!parsed) return;
    if (parsed.kind === 'clear') {
      await applyDeadline(null);
      return;
    }
    if (parsed.dateIso) {
      await applyDeadline(parsed.dateIso);
    }
  }
</script>

<FloatingSurface
  bind:open
  {anchor}
  label="Deadline"
  mobileTitle="Deadline"
  testId="picker-deadline"
  {onClose}
>
  <div class="picker-body">
    <form class="nl-form" onsubmit={handleSubmit}>
      <input
        bind:this={nlInputEl}
        type="text"
        class="picker-input"
        data-testid="deadline-nl-input"
        placeholder="fri, in 5d, dec 2, eom, clear…"
        bind:value={nlInput}
        autocomplete="off"
        aria-label="Natural language deadline"
      />
      {#if nlInput.trim()}
        <div
          class="nl-chip"
          class:valid={parsed !== null && (parsed.kind === 'clear' || Boolean(parsed.dateIso))}
          data-testid="deadline-nl-preview"
        >
          {#if parsed && (parsed.kind === 'clear' || parsed.dateIso)}
            <span>↵ {parsed.label}</span>
          {:else}
            <span>Unrecognized date</span>
          {/if}
        </div>
      {/if}
    </form>

    <div class="preset-grid">
      {#each presets as preset (preset.id)}
        <button
          type="button"
          class="preset-btn"
          class:is-active={currentDeadline === preset.iso}
          data-testid={`deadline-preset-${preset.id}`}
          onclick={() => void applyDeadline(preset.iso)}
        >
          <Icon name="flag" size={13.5} />
          <span>{preset.label}</span>
        </button>
      {/each}
    </div>

    <MiniCalendar
      {todayIso}
      selectedIso={currentDeadline}
      testIdPrefix="deadline-cal"
      onSelectDate={(iso) => void applyDeadline(iso)}
    />

    <div class="picker-foot">
      <button
        type="button"
        class="clear-btn"
        data-testid="deadline-clear-btn"
        onclick={() => void applyDeadline(null)}
      >
        Clear Deadline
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

  .picker-foot {
    display: flex;
    justify-content: flex-end;
    padding-top: 6px;
    border-top: 1px solid var(--line);
  }

  .clear-btn {
    font-size: 12px;
    font-weight: 600;
    color: var(--danger);
    padding: 4px 8px;
    border-radius: 7px;
  }

  .clear-btn:hover {
    background: var(--danger-soft);
  }
</style>
