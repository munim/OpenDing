<script lang="ts">
  import { tick } from 'svelte';
  import Icon from '../../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../../lib/ui/FloatingSurface.svelte';
  import type {
    ReminderEntity,
    RepeatCadencePreset,
    RepeatConfig,
    RepeatModeOption,
  } from '../model';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    reminder?: ReminderEntity;
    repeatConfig: RepeatConfig;
    onSetReminder: (time: string | null) => void | Promise<void>;
    onSaveRepeat: (config: {
      cadence: RepeatCadencePreset;
      interval: number;
      mode: RepeatModeOption;
    }) => void | Promise<void>;
    onPauseRepeat?: (paused: boolean) => void | Promise<void>;
    onStopRepeat?: () => void | Promise<void>;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    reminder,
    repeatConfig,
    onSetReminder,
    onSaveRepeat,
    onPauseRepeat,
    onStopRepeat,
    onClose,
  }: Props = $props();

  const REMINDER_PRESETS: readonly { label: string; time: string }[] = [
    { label: '9:00', time: '09:00' },
    { label: '13:00', time: '13:00' },
    { label: '18:00', time: '18:00' },
  ];

  let reminderTime = $state('');
  let cadence = $state<RepeatCadencePreset>('none');
  let interval = $state(1);
  let mode = $state<RepeatModeOption>('after_completion');
  let cadenceSelectEl = $state<HTMLSelectElement | null>(null);

  const unitLabel = $derived.by(() => {
    const n = Math.max(1, interval || 1);
    switch (cadence) {
      case 'daily':
        return n === 1 ? 'day' : 'days';
      case 'weekly':
        return n === 1 ? 'week' : 'weeks';
      case 'monthly':
        return n === 1 ? 'month' : 'months';
      case 'yearly':
        return n === 1 ? 'year' : 'years';
      default:
        return '';
    }
  });

  const repeatSummaryBadge = $derived.by(() => {
    if (cadence === 'none') return 'Off';
    if (repeatConfig.paused) return 'Paused';
    const n = Math.max(1, interval || 1);
    if (n === 1) {
      return cadence.charAt(0).toUpperCase() + cadence.slice(1);
    }
    return `Every ${n} ${unitLabel}`;
  });

  const hasAnythingSet = $derived(Boolean(reminderTime.trim()) || cadence !== 'none');

  $effect(() => {
    if (open) {
      reminderTime = reminder && reminder.state !== 'dismissed' ? reminder.time : '';
      cadence = repeatConfig.stopped ? 'none' : repeatConfig.cadence;
      interval = repeatConfig.interval || 1;
      mode = repeatConfig.mode;
      void tick().then(() => cadenceSelectEl?.focus());
    }
  });

  async function handleReminderChange(): Promise<void> {
    await onSetReminder(reminderTime.trim() ? reminderTime.trim() : null);
  }

  async function selectReminderPreset(time: string): Promise<void> {
    reminderTime = time;
    await onSetReminder(time);
  }

  async function handleRepeatChange(): Promise<void> {
    const clamped = Math.max(1, Math.min(99, Math.round(Number(interval) || 1)));
    interval = clamped;
    await onSaveRepeat({
      cadence,
      interval: clamped,
      mode,
    });
  }

  async function stepInterval(delta: number): Promise<void> {
    if (cadence === 'none') return;
    interval = Math.max(1, Math.min(99, (Number(interval) || 1) + delta));
    await handleRepeatChange();
  }

  async function selectMode(nextMode: RepeatModeOption): Promise<void> {
    if (mode === nextMode) return;
    mode = nextMode;
    await handleRepeatChange();
  }

  async function handleClearAll(): Promise<void> {
    reminderTime = '';
    cadence = 'none';
    await onSetReminder(null);
    if (repeatConfig.templateId && !repeatConfig.stopped) {
      await onStopRepeat?.();
    } else {
      await onSaveRepeat({ cadence: 'none', interval: 1, mode: 'after_completion' });
    }
    open = false;
    onClose?.();
  }
</script>

<FloatingSurface
  bind:open
  {anchor}
  align="end"
  label="Reminder and Repeat"
  mobileTitle="Reminder & Repeat"
  testId="picker-repeat-reminder"
  {onClose}
>
  <div class="rr-body">
    <!-- Reminder section -->
    <div class="rr-section">
      <div class="rr-section-head">
        <span class="rr-section-title">
          <Icon name="clock" size={13} />
          <span>Reminder</span>
        </span>
        {#if reminderTime}
          <button
            type="button"
            class="rr-mini-clear"
            data-testid="reminder-clear-btn"
            onclick={async () => {
              reminderTime = '';
              await onSetReminder(null);
            }}
          >
            Clear
          </button>
        {/if}
      </div>

      <div class="rr-time-row">
        <input
          type="time"
          class="rr-time-input"
          data-testid="reminder-time-input"
          aria-label="Reminder time"
          bind:value={reminderTime}
          onchange={() => void handleReminderChange()}
        />
        <div class="rr-presets" role="group" aria-label="Quick reminder times">
          {#each REMINDER_PRESETS as preset (preset.time)}
            <button
              type="button"
              class="rr-preset-chip"
              class:is-active={reminderTime === preset.time}
              onclick={() => void selectReminderPreset(preset.time)}
            >
              {preset.label}
            </button>
          {/each}
        </div>
      </div>
    </div>

    <div class="rr-divider" role="separator"></div>

    <!-- Repeat section -->
    <div class="rr-section">
      <div class="rr-section-head">
        <span class="rr-section-title">
          <Icon name="repeat" size={13} />
          <span>Repeat</span>
        </span>
        <span
          class="rr-status-pill"
          class:is-active={cadence !== 'none' && !repeatConfig.paused}
          class:is-paused={cadence !== 'none' && repeatConfig.paused}
          data-testid="repeat-summary-badge"
        >
          {repeatSummaryBadge}
        </span>
      </div>

      <select
        bind:this={cadenceSelectEl}
        class="rr-select"
        data-testid="repeat-cadence-select"
        aria-label="Repeat cadence"
        bind:value={cadence}
        onchange={() => void handleRepeatChange()}
      >
        <option value="none">Does not repeat</option>
        <option value="daily">Daily</option>
        <option value="weekly">Weekly</option>
        <option value="monthly">Monthly</option>
        <option value="yearly">Yearly</option>
      </select>

      {#if cadence !== 'none'}
        <div class="rr-every-row">
          <span class="rr-inline-label">Every</span>
          <div class="rr-stepper">
            <button
              type="button"
              class="rr-step-btn"
              aria-label="Decrease repeat interval"
              disabled={interval <= 1}
              onclick={() => void stepInterval(-1)}
            >
              −
            </button>
            <input
              type="number"
              min="1"
              max="99"
              class="rr-step-input"
              data-testid="repeat-interval-input"
              aria-label="Repeat interval"
              bind:value={interval}
              onchange={() => void handleRepeatChange()}
            />
            <button
              type="button"
              class="rr-step-btn"
              aria-label="Increase repeat interval"
              disabled={interval >= 99}
              onclick={() => void stepInterval(1)}
            >
              +
            </button>
          </div>
          <span class="rr-unit-label">{unitLabel}</span>
        </div>

        <div class="rr-mode-block">
          <span class="rr-sub-label">Repeat mode</span>
          <div class="rr-segmented" role="radiogroup" aria-label="Repeat scheduling mode">
            <button
              type="button"
              role="radio"
              aria-checked={mode === 'after_completion'}
              class="rr-seg-btn"
              class:is-active={mode === 'after_completion'}
              data-testid="repeat-mode-after-completion"
              onclick={() => void selectMode('after_completion')}
            >
              After Completion
            </button>
            <button
              type="button"
              role="radio"
              aria-checked={mode === 'fixed_schedule'}
              class="rr-seg-btn"
              class:is-active={mode === 'fixed_schedule'}
              data-testid="repeat-mode-fixed-schedule"
              onclick={() => void selectMode('fixed_schedule')}
            >
              Fixed Schedule
            </button>
          </div>
          <p class="rr-mode-hint">
            {mode === 'after_completion'
              ? 'Next occurrence schedules after you complete this to-do.'
              : 'Repeats strictly on calendar dates regardless of completion.'}
          </p>
        </div>

        {#if repeatConfig.templateId}
          <div class="rr-controls">
            {#if onPauseRepeat}
              <button
                type="button"
                class="rr-ctrl-btn"
                data-testid="repeat-pause-btn"
                onclick={() => void onPauseRepeat?.(!repeatConfig.paused)}
              >
                {repeatConfig.paused ? 'Resume' : 'Pause'}
              </button>
            {/if}
            {#if onStopRepeat}
              <button
                type="button"
                class="rr-ctrl-btn danger"
                data-testid="repeat-stop-btn"
                onclick={async () => {
                  cadence = 'none';
                  await onStopRepeat?.();
                }}
              >
                Stop Repeating
              </button>
            {/if}
          </div>
        {/if}
      {/if}
    </div>

    <div class="rr-foot">
      <button
        type="button"
        class="rr-clear-all"
        data-testid="repeat-reminder-clear-btn"
        disabled={!hasAnythingSet}
        onclick={() => void handleClearAll()}
      >
        Clear
      </button>
      <button
        type="button"
        class="rr-done-btn"
        data-testid="repeat-reminder-done-btn"
        onclick={() => {
          open = false;
          onClose?.();
        }}
      >
        Done
      </button>
    </div>
  </div>
</FloatingSurface>

<style>
  .rr-body {
    display: flex;
    flex-direction: column;
    gap: 11px;
    width: 288px;
    max-width: 100%;
    padding: 2px;
  }

  .rr-section {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .rr-section-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .rr-section-title {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    font-weight: 650;
    color: var(--popover-text);
    letter-spacing: 0.01em;
  }

  .rr-status-pill {
    font-size: 11px;
    font-weight: 600;
    padding: 1px 8px;
    border-radius: 999px;
    background: var(--line-soft);
    color: var(--popover-muted);
  }

  .rr-status-pill.is-active {
    background: var(--mint-soft);
    color: var(--teal);
  }

  .rr-status-pill.is-paused {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .rr-divider {
    height: 1px;
    background: var(--line);
  }

  .rr-time-row {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .rr-time-input {
    flex: 1;
    min-width: 96px;
    height: 34px;
    padding: 0 9px;
    border-radius: 8px;
    border: 1px solid var(--card-border);
    background-color: var(--input);
    color: var(--ink);
    font-size: 12.5px;
    font-variant-numeric: tabular-nums;
  }

  .rr-presets {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex: none;
  }

  .rr-preset-chip {
    height: 34px;
    padding: 0 8px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--line-soft);
    color: var(--popover-muted);
    font-size: 11.5px;
    font-weight: 560;
    font-variant-numeric: tabular-nums;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .rr-preset-chip:hover {
    color: var(--popover-text);
    border-color: var(--card-border);
    background: var(--row-hover);
  }

  .rr-preset-chip.is-active {
    background: var(--accent-soft);
    border-color: var(--select-border);
    color: var(--accent);
    font-weight: 650;
  }

  .rr-select {
    width: 100%;
    height: 34px;
    padding: 0 30px 0 10px;
    border-radius: 8px;
    border: 1px solid var(--card-border);
    background-color: var(--input);
    color: var(--ink);
    font-size: 13px;
  }

  .rr-every-row {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .rr-inline-label,
  .rr-unit-label {
    font-size: 12.5px;
    color: var(--popover-muted);
    font-weight: 520;
  }

  .rr-stepper {
    display: inline-flex;
    align-items: center;
    height: 34px;
    border-radius: 8px;
    border: 1px solid var(--card-border);
    background: var(--input);
    overflow: hidden;
  }

  .rr-step-btn {
    width: 30px;
    height: 100%;
    padding: 0;
    border-radius: 0;
    display: inline-grid;
    place-items: center;
    font-size: 15px;
    font-weight: 600;
    color: var(--popover-text);
  }

  .rr-step-btn:hover:not(:disabled) {
    background: var(--row-hover);
  }

  .rr-step-input {
    width: 44px;
    height: 100%;
    min-height: 0;
    padding: 0 4px;
    border: 0;
    border-left: 1px solid var(--line);
    border-right: 1px solid var(--line);
    border-radius: 0;
    background: transparent;
    color: var(--ink);
    font-size: 13px;
    font-weight: 600;
    text-align: center;
    font-variant-numeric: tabular-nums;
    -moz-appearance: textfield;
    appearance: textfield;
  }

  .rr-step-input::-webkit-inner-spin-button,
  .rr-step-input::-webkit-outer-spin-button {
    -webkit-appearance: none;
    margin: 0;
  }

  .rr-step-input:focus-visible {
    outline: none;
    background: var(--accent-soft);
  }

  .rr-mode-block {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .rr-sub-label {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--popover-muted);
  }

  .rr-segmented {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 3px;
    padding: 3px;
    border-radius: 9px;
    background: var(--input);
    border: 1px solid var(--line);
  }

  .rr-seg-btn {
    height: 28px;
    padding: 0 8px;
    border-radius: 6px;
    font-size: 11.8px;
    font-weight: 560;
    color: var(--popover-muted);
    text-align: center;
    white-space: nowrap;
  }

  .rr-seg-btn:hover {
    color: var(--popover-text);
    background: transparent;
  }

  .rr-seg-btn.is-active {
    background: var(--card);
    color: var(--ink);
    font-weight: 640;
    box-shadow: 0 1px 2px rgba(15, 23, 42, 0.12);
  }

  .rr-mode-hint {
    margin: 0;
    font-size: 11.2px;
    line-height: 1.38;
    color: var(--muted-faint);
  }

  .rr-mini-clear {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
    padding: 2px 7px;
    border-radius: 6px;
    flex: none;
  }

  .rr-mini-clear:hover {
    color: var(--danger);
    background: var(--danger-soft);
  }

  .rr-controls {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-top: 2px;
  }

  .rr-ctrl-btn {
    flex: 1;
    height: 30px;
    text-align: center;
    padding: 0 8px;
    border-radius: 7px;
    font-size: 12px;
    font-weight: 600;
    background: var(--line-soft);
    color: var(--popover-text);
  }

  .rr-ctrl-btn:hover {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .rr-ctrl-btn.danger:hover {
    background: var(--danger-soft);
    color: var(--danger);
  }

  .rr-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding-top: 8px;
    border-top: 1px solid var(--line);
  }

  .rr-clear-all {
    font-size: 12px;
    font-weight: 600;
    color: var(--danger);
    padding: 4px 8px;
    border-radius: 6px;
  }

  .rr-clear-all:hover:not(:disabled) {
    background: var(--danger-soft);
  }

  .rr-done-btn {
    font-size: 12px;
    font-weight: 620;
    padding: 4px 12px;
    border-radius: 7px;
    background: var(--accent);
    color: var(--accent-ink);
  }

  .rr-done-btn:hover {
    filter: brightness(0.95);
    background: var(--accent);
  }
</style>
