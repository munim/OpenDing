<script lang="ts">
  import { tick } from 'svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';

  interface Props {
    variant: 'task-editor' | 'quick-entry';
    open?: boolean;
    anchor?: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    currentMinutes: number | null;
    stops: ReadonlyArray<{ minutes: number | null; label: string }>;
    formatMinutes: (minutes: number) => string;
    onSelectPreset: (minutes: number | null) => void | Promise<void>;
    onStep: (delta: number) => void | Promise<void>;
    onClear?: () => void | Promise<void>;
    onClose?: () => void;
  }

  let {
    variant,
    open = $bindable(false),
    anchor = null,
    forceMode = 'auto',
    currentMinutes,
    stops,
    formatMinutes,
    onSelectPreset,
    onStep,
    onClear,
    onClose,
  }: Props = $props();

  let segEl = $state<HTMLDivElement | null>(null);
  const isQuickEntry = $derived(variant === 'quick-entry');
  const activeMinutes = $derived(isQuickEntry && currentMinutes === 0 ? null : currentMinutes ?? null);

  $effect(() => {
    if (open && !isQuickEntry) {
      void tick().then(() => {
        const target =
          segEl?.querySelector<HTMLButtonElement>('.seg-btn.is-on') ??
          segEl?.querySelector<HTMLButtonElement>('.seg-btn');
        target?.focus();
      });
    }
  });
</script>

{#snippet pickerContent()}
  <div class={isQuickEntry ? 'effort-panel' : 'effort-body'}>
    <div class="effort-head">
      <span>Estimated effort</span>
      <strong data-testid={isQuickEntry ? 'qe-effort-readout' : 'effort-current-value'}>
        {currentMinutes ? formatMinutes(currentMinutes) : 'None'}
      </strong>
    </div>

    <div
      bind:this={segEl}
      class="effort-seg"
      role={isQuickEntry ? undefined : 'group'}
      aria-label={isQuickEntry ? undefined : 'Effort presets'}
    >
      {#each stops as stop (stop.minutes)}
        {@const active = activeMinutes === stop.minutes}
        <button
          type="button"
          class={isQuickEntry ? 'effort-opt' : 'seg-btn'}
          class:is-on={active}
          data-testid={`${isQuickEntry ? 'qe-effort-preset' : 'effort-stop'}-${stop.minutes ?? 0}`}
          aria-pressed={isQuickEntry ? undefined : active}
          onclick={() => void onSelectPreset(stop.minutes)}
        >
          {stop.label}
        </button>
      {/each}
    </div>

    <div class="effort-step-row">
      <button
        type="button"
        class={isQuickEntry ? 'effort-step-btn' : 'step-btn'}
        data-testid={isQuickEntry ? 'qe-effort-dec' : 'effort-minus-5'}
        onclick={() => void onStep(-5)}
      >
        {isQuickEntry ? '− 5m' : '-5m'}
      </button>
      <span class={isQuickEntry ? 'effort-fine' : 'step-label'}>Fine-tune</span>
      <button
        type="button"
        class={isQuickEntry ? 'effort-step-btn' : 'step-btn'}
        data-testid={isQuickEntry ? 'qe-effort-inc' : 'effort-plus-5'}
        onclick={() => void onStep(5)}
      >
        {isQuickEntry ? '+ 5m' : '+5m'}
      </button>
    </div>

    {#if onClear && currentMinutes !== null}
      <div class="effort-foot">
        <button type="button" class="clear-btn" data-testid="effort-clear-btn" onclick={() => void onClear?.()}>
          Clear
        </button>
      </div>
    {/if}
  </div>
{/snippet}

{#if isQuickEntry}
  <FloatingSurface
    {open}
    {anchor}
    align="end"
    label="Estimate effort"
    mobileTitle="Effort"
    {forceMode}
    testId="qe-pop-effort"
    {onClose}
    children={pickerContent}
  />
{:else}
  <FloatingSurface
    bind:open
    {anchor}
    align="end"
    label="Estimated Effort"
    mobileTitle="Effort"
    {forceMode}
    testId="picker-effort"
    {onClose}
    children={pickerContent}
  />
{/if}

<style>
  .effort-panel,
  .effort-body {
    display: flex;
    flex-direction: column;
    gap: 9px;
  }

  .effort-panel {
    width: 232px;
  }

  .effort-body {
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

  .effort-panel strong {
    font-variant-numeric: tabular-nums;
  }

  .effort-seg {
    display: grid;
  }

  .effort-panel .effort-seg {
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 5px;
  }

  .effort-body .effort-seg {
    grid-template-columns: repeat(6, 1fr);
    gap: 3px;
    padding: 3px;
    border-radius: 9px;
    background: var(--line-soft);
    border: 1px solid var(--line);
  }

  .effort-opt,
  .seg-btn {
    text-align: center;
  }

  .effort-opt {
    padding: 5px 6px;
    border-radius: 7px;
    font-size: 12px;
    font-weight: 540;
    background: var(--line-soft);
    color: var(--popover-text);
    border: 1px solid transparent;
  }

  .effort-opt:hover {
    border-color: var(--card-border);
  }

  .effort-opt.is-on {
    background: var(--accent-soft);
    border-color: var(--select-border);
    color: var(--accent);
    font-weight: 620;
  }

  .seg-btn {
    padding: 5px 2px;
    border-radius: 6px;
    font-size: 11px;
    font-weight: 600;
    color: var(--ink-soft);
  }

  .seg-btn:hover {
    color: var(--ink);
  }

  .seg-btn.is-on,
  .seg-btn.is-on:hover:not(:disabled) {
    background: var(--accent);
    color: var(--accent-ink);
  }

  .effort-step-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .effort-panel .effort-step-row {
    padding-top: 4px;
    border-top: 1px solid var(--line-soft);
  }

  .effort-step-btn,
  .step-btn {
    padding: 4px 10px;
    border-radius: 7px;
    font-size: 12px;
  }

  .effort-step-btn {
    font-weight: 600;
    background: var(--line-soft);
    color: var(--popover-text);
    border: 1px solid var(--line);
  }

  .step-btn {
    background: var(--input);
    border: 1px solid var(--card-border);
    font-weight: 650;
    color: var(--ink-soft);
  }

  .step-btn:hover {
    border-color: var(--accent);
    color: var(--accent);
  }

  .effort-fine,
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
