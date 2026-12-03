<script lang="ts">
  import type {
    Area,
    PlanningBucket,
    ProcessingState,
    Project,
    TaskParent,
  } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import MovePicker from '../task-editor/pickers/MovePicker.svelte';
  import WhenPicker from '../task-editor/pickers/WhenPicker.svelte';
  import type { HeadingEntity } from '../views/model';

  interface Props {
    selectedCount: number;
    todayIso: string;
    areas: readonly Area[];
    projects: readonly Project[];
    headings: readonly HeadingEntity[];
    onBatchWhen: (planning: PlanningBucket, evening: boolean) => void | Promise<void>;
    onBatchClearWhen?: () => void | Promise<void>;
    onBatchEvening: () => void | Promise<void>;
    onBatchMove: (parent: TaskParent | null, processing: ProcessingState) => void | Promise<void>;
    onBatchCreateProjectAndMove?: (title: string) => void | Promise<void>;
    onBatchComplete: () => void | Promise<void>;
    onBatchTrash: () => void | Promise<void>;
  }

  let {
    selectedCount,
    todayIso,
    areas,
    projects,
    headings,
    onBatchWhen,
    onBatchClearWhen,
    onBatchEvening,
    onBatchMove,
    onBatchCreateProjectAndMove,
    onBatchComplete,
    onBatchTrash,
  }: Props = $props();

  let whenOpen = $state(false);
  let moveOpen = $state(false);

  const disabled = $derived(selectedCount === 0);
</script>

<div class="mob-batch-dock-wrap" data-testid="mobile-batch-dock-wrap">
  <div
    class="mob-batch-dock"
    data-testid="mobile-batch-dock"
    role="toolbar"
    aria-label="Batch task actions"
  >
    <button
      type="button"
      class="mob-batch-btn"
      data-testid="batch-btn-when"
      {disabled}
      onclick={() => (whenOpen = true)}
    >
      <Icon name="calendar" size={16} />
      <span>When</span>
    </button>

    <button
      type="button"
      class="mob-batch-btn"
      data-testid="batch-btn-evening"
      {disabled}
      onclick={() => void onBatchEvening()}
    >
      <Icon name="moon" size={16} />
      <span>Evening</span>
    </button>

    <button
      type="button"
      class="mob-batch-btn"
      data-testid="batch-btn-move"
      {disabled}
      onclick={() => (moveOpen = true)}
    >
      <Icon name="folder" size={16} />
      <span>Move</span>
    </button>

    <button
      type="button"
      class="mob-batch-btn"
      data-testid="batch-btn-complete"
      {disabled}
      onclick={() => void onBatchComplete()}
    >
      <Icon name="check-circle" size={16} />
      <span>Complete</span>
    </button>

    <button
      type="button"
      class="mob-batch-btn danger"
      data-testid="batch-btn-trash"
      {disabled}
      onclick={() => void onBatchTrash()}
    >
      <Icon name="trash" size={16} />
      <span>Trash</span>
    </button>
  </div>
</div>

<WhenPicker
  bind:open={whenOpen}
  {todayIso}
  currentStartDate={null}
  onSelectWhen={(planning, evening) => onBatchWhen(planning, evening)}
  onClearWhen={() => (onBatchClearWhen ? onBatchClearWhen() : onBatchWhen('active', false))}
/>

<MovePicker
  bind:open={moveOpen}
  {areas}
  {projects}
  {headings}
  currentParent={null}
  onMove={(parent, processing) => onBatchMove(parent, processing)}
  onCreateProjectAndMove={(title) => onBatchCreateProjectAndMove?.(title)}
/>

<style>
  .mob-batch-dock-wrap {
    position: fixed;
    left: 10px;
    right: 10px;
    bottom: calc(64px + env(safe-area-inset-bottom, 0px));
    z-index: var(--z-dock);
    display: flex;
    justify-content: center;
    pointer-events: none;
  }

  .mob-batch-dock {
    pointer-events: auto;
    width: 100%;
    max-width: 100%;
    display: grid;
    grid-template-columns: repeat(5, minmax(0, 1fr));
    gap: 4px;
    padding: 6px;
    border-radius: 16px;
    background: var(--dock-bg);
    border: 1px solid var(--line);
    backdrop-filter: blur(18px);
    -webkit-backdrop-filter: blur(18px);
    box-shadow: 0 12px 30px -8px rgba(15, 23, 42, 0.26);
  }

  .mob-batch-btn {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 2px;
    min-height: 44px;
    padding: 4px 2px;
    border-radius: 10px;
    font-size: 11px;
    font-weight: 600;
    color: var(--ink-soft);
    white-space: nowrap;
  }

  .mob-batch-btn:active:not(:disabled) {
    background: var(--row-hover);
    color: var(--ink);
  }

  .mob-batch-btn.danger:not(:disabled) {
    color: var(--danger);
  }

  .mob-batch-btn:disabled {
    opacity: 0.35;
  }
</style>
