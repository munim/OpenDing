<script lang="ts">
  import { tick } from 'svelte';
  import FloatingSurface from '../../../lib/ui/FloatingSurface.svelte';
  import { formatEffort } from '../../views/model';
  import { EFFORT_STOPS } from '../model';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    currentMinutes: number | null;
    onSelectEffort: (minutes: number | null) => void | Promise<void>;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    currentMinutes,
    onSelectEffort,
    onClose,
  }: Props = $props();

  let segEl = $state<HTMLDivElement | null>(null);

  $effect(() => {
    if (open) {
      void tick().then(() => {
        const target =
          segEl?.querySelector<HTMLButtonElement>('.seg-btn.is-on') ??
          segEl?.querySelector<HTMLButtonElement>('.seg-btn');
        target?.focus();
      });
    }
  });

  async function applyMinutes(next: number | null): Promise<void> {
    await onSelectEffort(next);
  }

  async function step(delta: number): Promise<void> {
    const base = currentMinutes ?? 0;
    const next = base + delta;
    if (next <= 0) {
      await applyMinutes(null);
    } else {
      await applyMinutes(Math.min(1440, next));
    }
  }
</script>

<FloatingSurface
  bind:open
  {anchor}
  align="end"
  label="Estimated Effort"
  mobileTitle="Effort"
  testId="picker-effort"
  {onClose}
>
  <div class="effort-body">
    <div class="effort-head">
      <span>Estimated effort</span>
      <strong data-testid="effort-current-value">
        {currentMinutes ? formatEffort(currentMinutes) : 'None'}
      </strong>
    </div>

    <div bind:this={segEl} class="effort-seg" role="group" aria-label="Effort presets">
      {#each EFFORT_STOPS as stop (stop.label)}
        {@const active = (currentMinutes ?? null) === stop.minutes}
        <button
          type="button"
          class="seg-btn"
          class:is-on={active}
          data-testid={`effort-stop-${stop.minutes ?? 0}`}
          aria-pressed={active}
          onclick={() => void applyMinutes(stop.minutes)}
        >
          {stop.label}
        </button>
      {/each}
    </div>

    <div class="effort-step-row">
      <button
        type="button"
        class="step-btn"
        data-testid="effort-minus-5"
        onclick={() => void step(-5)}
      >
        -5m
      </button>
      <span class="step-label">Fine-tune</span>
      <button
        type="button"
        class="step-btn"
        data-testid="effort-plus-5"
        onclick={() => void step(5)}
      >
        +5m
      </button>
    </div>

    {#if currentMinutes !== null}
      <div class="effort-foot">
        <button
          type="button"
          class="clear-btn"
          data-testid="effort-clear-btn"
          onclick={async () => {
            await applyMinutes(null);
            open = false;
            onClose?.();
          }}
        >
          Clear
        </button>
      </div>
    {/if}
  </div>
</FloatingSurface>

<style>
  .effort-body {
    display: flex;
    flex-direction: column;
    gap: 9px;
    min-width: 248px;
  }

  .effort-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 12px;
    color: var(--popover-muted);
  }

  .effort-head strong {
    color: var(--popover-text);
  }

  .effort-seg {
    display: grid;
    grid-template-columns: repeat(6, 1fr);
    gap: 3px;
    padding: 3px;
    border-radius: 9px;
    background: var(--line-soft);
    border: 1px solid var(--line);
  }

  .seg-btn {
    padding: 5px 2px;
    border-radius: 6px;
    font-size: 11px;
    font-weight: 600;
    text-align: center;
    color: var(--ink-soft);
  }

  .seg-btn:hover {
    color: var(--ink);
  }

  .seg-btn.is-on {
    background: var(--accent);
    color: var(--accent-ink);
  }

  .effort-step-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .step-btn {
    padding: 4px 10px;
    border-radius: 7px;
    background: var(--input);
    border: 1px solid var(--card-border);
    font-size: 12px;
    font-weight: 650;
    color: var(--ink-soft);
  }

  .step-btn:hover {
    border-color: var(--accent);
    color: var(--accent);
  }

  .step-label {
    font-size: 11.5px;
    color: var(--popover-muted);
  }

  .effort-foot {
    display: flex;
    justify-content: flex-end;
    padding-top: 6px;
    border-top: 1px solid var(--line);
  }

  .clear-btn {
    font-size: 12px;
    font-weight: 600;
    color: var(--danger);
    padding: 3px 8px;
    border-radius: 6px;
  }

  .clear-btn:hover {
    background: var(--danger-soft);
  }
</style>
