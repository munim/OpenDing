<script lang="ts">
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

  let reminderTime = $state('');
  let cadence = $state<RepeatCadencePreset>('none');
  let interval = $state(1);
  let mode = $state<RepeatModeOption>('after_completion');

  $effect(() => {
    if (open) {
      reminderTime = reminder && reminder.state !== 'dismissed' ? reminder.time : '';
      cadence = repeatConfig.stopped ? 'none' : repeatConfig.cadence;
      interval = repeatConfig.interval || 1;
      mode = repeatConfig.mode;
    }
  });

  async function handleReminderChange(): Promise<void> {
    await onSetReminder(reminderTime.trim() ? reminderTime.trim() : null);
  }

  async function handleRepeatChange(): Promise<void> {
    await onSaveRepeat({
      cadence,
      interval: Math.max(1, Math.min(99, interval || 1)),
      mode,
    });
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
    <div class="rr-section">
      <label class="rr-field">
        <span class="rr-label">Reminder time</span>
        <div class="rr-time-row">
          <input
            type="time"
            class="rr-input"
            data-testid="reminder-time-input"
            bind:value={reminderTime}
            onchange={() => void handleReminderChange()}
          />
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
      </label>
    </div>

    <div class="rr-section">
      <div class="rr-grid">
        <label class="rr-field">
          <span class="rr-label">Repeat</span>
          <select
            class="rr-input"
            data-testid="repeat-cadence-select"
            bind:value={cadence}
            onchange={() => void handleRepeatChange()}
          >
            <option value="none">Does not repeat</option>
            <option value="daily">Daily</option>
            <option value="weekly">Weekly</option>
            <option value="monthly">Monthly</option>
            <option value="yearly">Yearly</option>
          </select>
        </label>

        <label class="rr-field">
          <span class="rr-label">Every</span>
          <input
            type="number"
            min="1"
            max="99"
            class="rr-input"
            data-testid="repeat-interval-input"
            disabled={cadence === 'none'}
            bind:value={interval}
            onchange={() => void handleRepeatChange()}
          />
        </label>
      </div>

      <label class="rr-field">
        <span class="rr-label">Mode</span>
        <select
          class="rr-input"
          data-testid="repeat-mode-select"
          disabled={cadence === 'none'}
          bind:value={mode}
          onchange={() => void handleRepeatChange()}
        >
          <option value="after_completion">After Completion</option>
          <option value="fixed_schedule">Fixed Schedule</option>
        </select>
      </label>

      {#if cadence !== 'none' && repeatConfig.templateId}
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
              Stop
            </button>
          {/if}
        </div>
      {/if}
    </div>

    <div class="rr-foot">
      <button
        type="button"
        class="rr-clear-all"
        data-testid="repeat-reminder-clear-btn"
        onclick={() => void handleClearAll()}
      >
        Clear
      </button>
    </div>
  </div>
</FloatingSurface>

<style>
  .rr-body {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 260px;
  }

  .rr-section {
    display: flex;
    flex-direction: column;
    gap: 7px;
  }

  .rr-grid {
    display: grid;
    grid-template-columns: 1fr 72px;
    gap: 8px;
  }

  .rr-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .rr-label {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--popover-muted);
  }

  .rr-time-row {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .rr-input {
    width: 100%;
    padding: 5.5px 8px;
    border-radius: 8px;
    border: 1px solid var(--card-border);
    background: var(--input);
    color: var(--ink);
    font-size: 12.5px;
  }

  .rr-mini-clear {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
    padding: 4px 7px;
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
    text-align: center;
    padding: 5px 8px;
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
    justify-content: flex-end;
    padding-top: 6px;
    border-top: 1px solid var(--line);
  }

  .rr-clear-all {
    font-size: 12px;
    font-weight: 600;
    color: var(--danger);
    padding: 4px 8px;
    border-radius: 6px;
  }

  .rr-clear-all:hover {
    background: var(--danger-soft);
  }
</style>
