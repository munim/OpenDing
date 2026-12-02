<script lang="ts">
  import type {
    Area,
    PlanningBucket,
    ProcessingState,
    Project,
    TaskParent,
  } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';
  import MovePicker from '../task-editor/pickers/MovePicker.svelte';
  import WhenPicker from '../task-editor/pickers/WhenPicker.svelte';
  import type { HeadingEntity } from '../views/model';

  interface Props {
    selectedCount: number;
    canUndo: boolean;
    todayIso: string;
    areas: readonly Area[];
    projects: readonly Project[];
    headings: readonly HeadingEntity[];
    currentStartDate?: string | null;
    currentPlanning?: PlanningBucket;
    currentEvening?: boolean;
    currentParent?: TaskParent | null;
    onNewTask: () => void | Promise<void>;
    onBatchWhen: (planning: PlanningBucket, evening: boolean) => void | Promise<void>;
    onBatchClearWhen: () => void | Promise<void>;
    onBatchEvening: () => void | Promise<void>;
    onBatchMove: (parent: TaskParent | null, processing: ProcessingState) => void | Promise<void>;
    onCreateProjectAndMove: (title: string) => void | Promise<void>;
    onBatchDone: () => void | Promise<void>;
    onBatchDuplicate: () => void | Promise<void>;
    onBatchTrash: () => void | Promise<void>;
    onUndo: () => void | Promise<void>;
  }

  let {
    selectedCount,
    canUndo,
    todayIso,
    areas,
    projects,
    headings,
    currentStartDate = null,
    currentPlanning,
    currentEvening = false,
    currentParent = null,
    onNewTask,
    onBatchWhen,
    onBatchClearWhen,
    onBatchEvening,
    onBatchMove,
    onCreateProjectAndMove,
    onBatchDone,
    onBatchDuplicate,
    onBatchTrash,
    onUndo,
  }: Props = $props();

  let whenOpen = $state(false);
  let moveOpen = $state(false);
  let moreOpen = $state(false);

  let whenBtnEl = $state<HTMLButtonElement | null>(null);
  let moveBtnEl = $state<HTMLButtonElement | null>(null);
  let moreBtnEl = $state<HTMLButtonElement | null>(null);

  const hasSelection = $derived(selectedCount > 0);

  $effect(() => {
    if (!hasSelection) {
      whenOpen = false;
      moveOpen = false;
      moreOpen = false;
    }
  });

  function closePopovers(): void {
    whenOpen = false;
    moveOpen = false;
    moreOpen = false;
  }

  function toggleWhen(): void {
    if (!hasSelection) return;
    const next = !whenOpen;
    closePopovers();
    whenOpen = next;
  }

  function toggleMove(): void {
    if (!hasSelection) return;
    const next = !moveOpen;
    closePopovers();
    moveOpen = next;
  }

  function toggleMore(): void {
    if (!hasSelection) return;
    const next = !moreOpen;
    closePopovers();
    moreOpen = next;
  }
</script>

<div class="dock-wrap" data-testid="dock-wrap">
  <div class="dock" role="toolbar" aria-label="Quick actions" data-testid="batch-dock">
    <button
      type="button"
      data-testid="dock-new-task"
      title="New To-Do"
      onclick={() => void onNewTask()}
    >
      <Icon name="plus" size={15} />
      <span>New</span>
    </button>

    <span class="dock-sep" aria-hidden="true"></span>

    <button
      bind:this={whenBtnEl}
      type="button"
      class:active={whenOpen}
      data-testid="dock-when"
      disabled={!hasSelection}
      title="Schedule selected"
      onclick={toggleWhen}
    >
      <Icon name="star" size={15} />
      <span>When</span>
    </button>

    <button
      type="button"
      data-testid="dock-evening"
      disabled={!hasSelection}
      title="Move selected to This Evening"
      onclick={() => {
        closePopovers();
        void onBatchEvening();
      }}
    >
      <Icon name="moon" size={15} />
      <span>Evening</span>
    </button>

    <button
      bind:this={moveBtnEl}
      type="button"
      class:active={moveOpen}
      data-testid="dock-move"
      disabled={!hasSelection}
      title="Move selected to Project, Heading, or Area"
      onclick={toggleMove}
    >
      <Icon name="folder" size={15} />
      <span>Move</span>
    </button>

    <button
      type="button"
      data-testid="dock-done"
      disabled={!hasSelection}
      title="Complete selected"
      onclick={() => {
        closePopovers();
        void onBatchDone();
      }}
    >
      <Icon name="check-circle" size={15} />
      <span>Done</span>
    </button>

    <button
      bind:this={moreBtnEl}
      type="button"
      class="dock-more-btn"
      class:active={moreOpen}
      data-testid="dock-more"
      disabled={!hasSelection}
      aria-label="More batch actions"
      title="Duplicate or Trash selected"
      onclick={toggleMore}
    >
      <Icon name="more-dots" size={15} />
    </button>

    <span class="dock-sep" aria-hidden="true"></span>

    <button
      type="button"
      data-testid="dock-undo"
      disabled={!canUndo}
      title="Undo last change (⌘Z)"
      onclick={() => {
        closePopovers();
        void onUndo();
      }}
    >
      <Icon name="undo" size={15} />
      <span>Undo</span>
    </button>
  </div>
</div>

<WhenPicker
  bind:open={whenOpen}
  anchor={whenBtnEl}
  {todayIso}
  {currentStartDate}
  {currentPlanning}
  {currentEvening}
  onSelectWhen={onBatchWhen}
  onClearWhen={onBatchClearWhen}
  onClose={() => (whenOpen = false)}
/>

<MovePicker
  bind:open={moveOpen}
  anchor={moveBtnEl}
  {areas}
  {projects}
  {headings}
  {currentParent}
  onMove={onBatchMove}
  onCreateProjectAndMove={onCreateProjectAndMove}
  onClose={() => (moveOpen = false)}
/>

<FloatingSurface
  bind:open={moreOpen}
  anchor={moreBtnEl}
  align="end"
  label="Batch actions"
  mobileTitle="Batch actions"
  testId="dock-more-surface"
  onClose={() => (moreOpen = false)}
>
  <div class="dock-menu">
    <button
      type="button"
      class="surface-action-row"
      data-testid="dock-duplicate"
      onclick={() => {
        moreOpen = false;
        void onBatchDuplicate();
      }}
    >
      <span class="surface-action-lead">
        <Icon name="layers" size={15} />
        <span>Duplicate ({selectedCount})</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row danger"
      data-testid="dock-trash"
      onclick={() => {
        moreOpen = false;
        void onBatchTrash();
      }}
    >
      <span class="surface-action-lead">
        <Icon name="trash" size={15} />
        <span>Move to Trash ({selectedCount})</span>
      </span>
    </button>
  </div>
</FloatingSurface>

<style>
  .dock button.active {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .dock-more-btn {
    padding: 6px 8px;
  }

  .dock-menu {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 196px;
  }

  .surface-action-row.danger {
    color: var(--danger);
  }

  .surface-action-row.danger:hover:not(:disabled) {
    background: var(--danger-soft);
  }
</style>
