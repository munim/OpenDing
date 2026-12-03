<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import { stopRowActivation, type TaskRowViewModel } from './rowModel';

  interface Props {
    model: TaskRowViewModel['checkbox'];
    /** When supplied, show selection instead of completion (including in Trash). */
    selected?: boolean;
    disabled?: boolean;
    readOnly?: boolean;
    testId?: string;
    onToggle?: (taskId: string) => void | Promise<void>;
  }

  let { model, selected, disabled = false, readOnly = false, testId, onToggle }: Props = $props();
  const isSelection = $derived(selected !== undefined);
  const checked = $derived(selected ?? model.checked);
  const canceled = $derived(!isSelection && model.canceled);
  const tone = $derived(isSelection ? null : model.overdueTone);
  const isDisabled = $derived(disabled || readOnly || (!isSelection && model.disabled));
</script>

<button
  type="button"
  class="chk"
  class:te-chk={model.variant === 'editor'}
  class:mob-chk={model.variant === 'mobile'}
  class:mob-select-chk={isSelection}
  class:checked
  class:is-canceled={canceled}
  class:is-later={!isSelection && model.later}
  class:is-overdue-amber={tone === 'amber'}
  class:is-overdue-deadline={tone === 'deadline'}
  data-testid={testId ?? (isSelection ? model.selectionTestId : undefined)}
  data-overdue-tone={tone ?? undefined}
  data-no-drag="true"
  aria-pressed={checked}
  aria-label={isSelection ? model.selectionLabel : model.ariaLabel}
  title={readOnly ? 'Read-only (Viewer)' : undefined}
  disabled={isDisabled}
  onkeydown={stopRowActivation}
  onclick={(event) => {
    event.stopPropagation();
    if (!isDisabled) void onToggle?.(model.taskId);
  }}
>
  <span class="chk-box" aria-hidden="true">
    {#if checked}
      <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor"
        stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
        <path d="m2.5 6.2 2.3 2.3 4.7-5" />
      </svg>
    {:else if canceled}
      <Icon name="x" size={10} />
    {/if}
  </span>
</button>

<style>
  .mob-chk {
    width: 21px;
    height: 21px;
    border-radius: 6px;
    touch-action: manipulation;
  }

  /* Enlarge the hit target without moving the first-line checkbox. */
  .mob-chk::after {
    inset: -12px;
  }

  .mob-select-chk {
    border-radius: 50%;
  }

  .mob-select-chk .chk-box {
    border-color: var(--accent);
  }

  @media (prefers-reduced-motion: reduce) {
    .chk .chk-box {
      animation: none;
      transition: none;
      transform: none;
    }
  }
</style>
