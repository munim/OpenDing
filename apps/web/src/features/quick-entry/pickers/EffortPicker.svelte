<script lang="ts">
  import FloatingSurface from '../../../lib/ui/FloatingSurface.svelte';
  import { formatEffortMinutes } from '../dateUtils';

  interface Props {
    open: boolean;
    anchor: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    currentMinutes: number | null;
    onChange: (minutes: number | null) => void;
    onClose: () => void;
  }

  let {
    open,
    anchor,
    forceMode = 'auto',
    currentMinutes,
    onChange,
    onClose,
  }: Props = $props();

  const PRESETS = [0, 15, 30, 45, 60, 90] as const;

  function choosePreset(mins: number): void {
    onChange(mins > 0 ? mins : null);
    onClose();
  }

  function stepBy(delta: number): void {
    const next = Math.max(0, (currentMinutes ?? 0) + delta);
    onChange(next > 0 ? next : null);
  }
</script>

<FloatingSurface
  {open}
  {anchor}
  align="end"
  label="Estimate effort"
  mobileTitle="Effort"
  {forceMode}
  testId="qe-pop-effort"
  {onClose}
>
  <div class="effort-panel">
    <div class="effort-head">
      <span>Estimated effort</span>
      <strong data-testid="qe-effort-readout">
        {currentMinutes ? formatEffortMinutes(currentMinutes) : 'None'}
      </strong>
    </div>

    <div class="effort-seg">
      {#each PRESETS as mins (mins)}
        <button
          type="button"
          class="effort-opt"
          class:is-on={(currentMinutes ?? 0) === mins}
          data-testid={`qe-effort-preset-${mins}`}
          onclick={() => choosePreset(mins)}
        >
          {mins === 0 ? 'Off' : formatEffortMinutes(mins)}
        </button>
      {/each}
    </div>

    <div class="effort-step-row">
      <button
        type="button"
        class="effort-step-btn"
        data-testid="qe-effort-dec"
        onclick={() => stepBy(-5)}
      >
        − 5m
      </button>
      <span class="effort-fine">Fine-tune</span>
      <button
        type="button"
        class="effort-step-btn"
        data-testid="qe-effort-inc"
        onclick={() => stepBy(5)}
      >
        + 5m
      </button>
    </div>
  </div>
</FloatingSurface>

<style>
  .effort-panel {
    display: flex;
    flex-direction: column;
    gap: 9px;
    width: 232px;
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
    font-variant-numeric: tabular-nums;
  }

  .effort-seg {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 5px;
  }

  .effort-opt {
    padding: 5px 6px;
    border-radius: 7px;
    font-size: 12px;
    font-weight: 540;
    text-align: center;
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

  .effort-step-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding-top: 4px;
    border-top: 1px solid var(--line-soft);
  }

  .effort-step-btn {
    padding: 4px 10px;
    border-radius: 7px;
    font-size: 12px;
    font-weight: 600;
    background: var(--line-soft);
    color: var(--popover-text);
    border: 1px solid var(--line);
  }

  .effort-fine {
    font-size: 11.5px;
    color: var(--popover-muted);
  }
</style>
