<script lang="ts">
  import type { PlanningBucket } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import { parseNaturalDate } from '../task-editor/model';
  import { offsetIsoDate } from '../views/model';

  interface Props {
    taskId: string;
    todayIso: string;
    onSchedule: (
      taskId: string,
      planning: PlanningBucket,
      evening: boolean,
      label?: string,
    ) => void | Promise<void>;
    onClose: () => void;
  }

  let { taskId, todayIso, onSchedule, onClose }: Props = $props();

  let nlInput = $state('');
  const tomorrowIso = $derived(offsetIsoDate(todayIso, 1));
  const parsed = $derived(parseNaturalDate(nlInput, todayIso));

  async function apply(
    planning: PlanningBucket,
    evening: boolean,
    label?: string,
  ): Promise<void> {
    await onSchedule(taskId, planning, evening, label);
    nlInput = '';
    onClose();
  }

  async function handleSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!parsed) return;
    if (parsed.kind === 'clear' || parsed.kind === 'anytime') {
      await apply('active', false, 'Anytime');
      return;
    }
    if (parsed.planning) {
      await apply(parsed.planning, Boolean(parsed.evening), parsed.label);
    }
  }
</script>

<div
  class="swipe-when-strip"
  data-testid="swipe-when-strip"
  data-task-id={taskId}
  role="region"
  aria-label="Quick schedule"
>
  <button
    type="button"
    class="sws-btn"
    data-testid="swipe-when-today"
    onclick={() => void apply({ scheduled: todayIso }, false, 'Today')}
  >
    <Icon name="star" size={13} />
    <span>Today</span>
  </button>

  <button
    type="button"
    class="sws-btn"
    data-testid="swipe-when-evening"
    onclick={() => void apply({ scheduled: todayIso }, true, 'This Evening')}
  >
    <Icon name="moon" size={13} />
    <span>Evening</span>
  </button>

  <button
    type="button"
    class="sws-btn"
    data-testid="swipe-when-tomorrow"
    onclick={() => void apply({ scheduled: tomorrowIso }, false, 'Tomorrow')}
  >
    <Icon name="calendar" size={13} />
    <span>Tomorrow</span>
  </button>

  <button
    type="button"
    class="sws-btn"
    data-testid="swipe-when-someday"
    onclick={() => void apply('someday', false, 'Someday')}
  >
    <Icon name="archive-box" size={13} />
    <span>Someday</span>
  </button>

  <form class="sws-nl-form" onsubmit={handleSubmit}>
    <input
      type="text"
      class="swipe-when-nl"
      data-testid="swipe-when-nl"
      data-swipe-nl={taskId}
      placeholder="next fri, +3d…"
      bind:value={nlInput}
      aria-label="Natural language schedule"
      autocomplete="off"
      onkeydown={(event) => {
        if (event.key === 'Escape') {
          event.stopPropagation();
          onClose();
        }
      }}
    />
    {#if parsed}
      <button type="submit" class="sws-apply" data-testid="swipe-when-nl-apply">
        ↵ {parsed.label}
      </button>
    {/if}
  </form>

  <button
    type="button"
    class="sws-close"
    data-testid="swipe-when-close"
    aria-label="Close schedule strip"
    onclick={onClose}
  >
    ×
  </button>
</div>

<style>
  .swipe-when-strip {
    margin: 4px 0 8px;
    padding: 8px 10px;
    border-radius: 12px;
    background: var(--card);
    border: 1.5px solid var(--select-border);
    box-shadow: var(--card-shadow);
    display: flex;
    align-items: center;
    gap: 7px;
    flex-wrap: wrap;
    max-width: 100%;
  }

  .sws-btn {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    min-height: 34px;
    padding: 5px 11px;
    border-radius: 999px;
    background: var(--line-soft);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    font-size: 12.5px;
    font-weight: 600;
    white-space: nowrap;
    flex-shrink: 0;
  }

  .sws-btn:active {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-ink);
  }

  .sws-nl-form {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex: 1 1 130px;
    min-width: 110px;
  }

  .swipe-when-nl {
    flex: 1 1 auto;
    min-width: 96px;
    min-height: 34px;
    padding: 5px 10px;
    border-radius: 999px;
    border: 1px solid var(--card-border);
    background: var(--input);
    color: var(--ink);
    font-size: 13px;
  }

  .sws-apply {
    min-height: 34px;
    padding: 4px 10px;
    border-radius: 999px;
    background: var(--accent);
    color: var(--accent-ink);
    font-size: 12px;
    font-weight: 640;
    white-space: nowrap;
    flex: none;
  }

  .sws-apply:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 88%, #000000);
  }

  .sws-close {
    width: 34px;
    height: 34px;
    border-radius: 999px;
    display: inline-grid;
    place-items: center;
    color: var(--muted);
    font-size: 16px;
    flex: none;
  }
</style>
