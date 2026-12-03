<script lang="ts">
  import type { Snippet } from 'svelte';
  import Icon from '../../lib/icons/Icon.svelte';
  import TaskMetaLine from './TaskMetaLine.svelte';
  import { stopRowActivation, type TaskRowViewModel } from './rowModel';

  interface Props {
    model: TaskRowViewModel;
    checklistOpen?: boolean;
    onToggleChecklist?: () => void;
    onSelectTag?: (tagName: string) => void;
    /** Keep wrapper-owned indicators in the same inline flow (e.g. views checklist peek). */
    children?: Snippet;
  }

  let { model, checklistOpen = false, onToggleChecklist, onSelectTag, children }: Props = $props();
  const isMobile = $derived(model.variant === 'mobile');
  const INLINE_SPACE = ' ';
</script>

{#snippet titleFlow()}
  <div class="spine-title-flow" class:mob-title-line={isMobile}>
    <span
      class="spine-title"
      class:mob-title={isMobile}
      class:is-closed={model.isClosed}
      class:is-canceled={model.isCanceled && !isMobile}
    >{model.title}</span>
    {#if model.notes}
      {INLINE_SPACE}<span
        class="spine-title-chip notes-glyph"
        role="img"
        data-no-drag="true"
        data-testid={model.notes.testId}
        title={model.notes.ariaLabel}
        aria-label={model.notes.ariaLabel}
      ><Icon name="notes" size={isMobile ? 12 : 12.5} /></span>
    {/if}
    {#if model.checklist.total > 0}
      {INLINE_SPACE}<button
        type="button"
        class="spine-title-chip checklist-peek"
        class:mob-chk-peek={isMobile}
        class:is-open={checklistOpen}
        data-no-drag="true"
        data-testid={model.checklist.testId}
        aria-expanded={checklistOpen}
        aria-label={model.checklist.ariaLabel}
        title={model.variant === 'views' ? 'Peek checklist steps inline' : 'Toggle inline checklist'}
        disabled={!onToggleChecklist}
        onkeydown={stopRowActivation}
        onclick={(event) => {
          event.stopPropagation();
          onToggleChecklist?.();
        }}
      >
        <Icon name="checklist" size={11.5} />
        <span>{model.checklist.done}/{model.checklist.total}</span>
      </button>
    {/if}
    <TaskMetaLine {model} placement="title" {onSelectTag} />
    {#if children}
      {INLINE_SPACE}{@render children()}
    {/if}
  </div>
{/snippet}

{#if isMobile}
  {@render titleFlow()}
{:else}
  <div class="spine-title-line">
    {#if model.startPrefix}
      <span class="spine-title-chip start-prefix" data-no-drag="true">{model.startPrefix}</span>
    {/if}
    {#if model.todayStar}
      <span
        class="spine-title-chip today-star"
        role="img"
        data-testid="today-star-marker"
        data-no-drag="true"
        title="Planned for Today"
        aria-label="Planned for Today"
      ><Icon name="star" size={13} /></span>
    {/if}
    {@render titleFlow()}
  </div>
{/if}

<style>
  .mob-title-line {
    display: block;
    min-width: 0;
    font-size: 15px;
    line-height: var(--task-title-line-height);
  }

  .mob-title {
    line-height: var(--task-title-line-height);
    word-break: break-word;
  }

  .mob-title-line > .spine-title-chip {
    block-size: 19px;
  }

  .spine-title.is-closed {
    color: var(--muted);
    text-decoration: line-through;
  }

  .spine-title.is-canceled {
    opacity: 0.78;
  }

  .start-prefix {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
    background: var(--line-soft);
    border-radius: 5px;
    padding: 0 6px;
    font-variant-numeric: tabular-nums;
  }

  .today-star {
    color: var(--sun);
  }

  .notes-glyph {
    color: var(--muted-faint);
  }

  .mob-title-line .notes-glyph {
    color: var(--muted);
  }

  .checklist-peek {
    position: relative;
    gap: 4px;
    padding: 0 7px;
    border: 1px solid transparent;
    border-radius: 999px;
    background: var(--line-soft);
    color: var(--ink-soft);
    font-size: 11px;
    font-weight: 560;
    font-variant-numeric: tabular-nums;
    touch-action: manipulation;
  }

  .checklist-peek:hover:not(:disabled),
  .checklist-peek.is-open {
    color: var(--accent);
    border-color: var(--select-border);
    background: var(--accent-soft);
  }

  .mob-chk-peek::after {
    content: '';
    position: absolute;
    inset: -6px -4px;
  }
</style>
