<script lang="ts">
  import type { Snippet } from 'svelte';
  import Icon from '../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';
  import {
    OVERDUE_STYLE_LABELS,
    OVERDUE_STYLE_SHORT_LABELS,
    overdueStyle,
  } from '../../lib/ui/overdueStyle.svelte';
  import { theme } from '../../lib/ui/theme.svelte';
  import type {
    MobileProjectAction,
    MobileProjectItem,
    MobileViewId,
    MobileViewOptionsState,
  } from './types';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    activeView: MobileViewId;
    project?: MobileProjectItem | null;
    options: MobileViewOptionsState;
    testId?: string;
    onClose?: () => void;
    onToggleGroupByProject?: () => void;
    onToggleLogMode?: () => void;
    onToggleSelectMode?: () => void;
    onToggleCalendar?: () => void;
    onToggleOverdueStyle?: () => void;
    onProjectAction?: (action: MobileProjectAction) => void;
    onOpenThemePicker?: (anchor: HTMLElement | null) => void;
    syncStatus?: Snippet;
  }

  let {
    open = $bindable(false),
    anchor = null,
    activeView,
    project = null,
    options,
    testId = 'options-surface',
    onClose,
    onToggleGroupByProject,
    onToggleLogMode,
    onToggleSelectMode,
    onToggleCalendar,
    onToggleOverdueStyle,
    onProjectAction,
    onOpenThemePicker,
    syncStatus,
  }: Props = $props();

  const isProjectView = $derived(project !== null);
  const isTodayView = $derived(activeView === 'today' && !isProjectView);

  function close(): void {
    open = false;
    onClose?.();
  }

  function runAndClose(fn?: () => void): void {
    fn?.();
    close();
  }
</script>

<FloatingSurface
  bind:open
  {anchor}
  align="end"
  forceMode="sheet"
  label={isProjectView ? 'Project options' : 'View options'}
  mobileTitle={isProjectView ? 'Project Options' : 'View Options'}
  {testId}
  {onClose}
>
  <div class="mob-options-stack">
    {#if isProjectView && project}
      <button
        type="button"
        class="surface-action-row"
        data-testid="mopt-proj-heading"
        onclick={() => runAndClose(() => onProjectAction?.('add-heading'))}
      >
        <span class="surface-action-lead">
          <Icon name="plus" size={16} />
          <span>Add Heading</span>
        </span>
        <small class="mopt-meta">Organize</small>
      </button>

      <button
        type="button"
        class="surface-action-row"
        data-testid="mopt-proj-someday"
        onclick={() => runAndClose(() => onProjectAction?.('park-someday'))}
      >
        <span class="surface-action-lead">
          <Icon name="archive-box" size={16} />
          <span>{project.when === 'someday' ? 'Activate Project' : 'Park Someday'}</span>
        </span>
        <small class="mopt-meta">{project.when === 'someday' ? 'Someday' : 'Active'}</small>
      </button>

      <button
        type="button"
        class="surface-action-row"
        data-testid="mopt-proj-duplicate"
        onclick={() => runAndClose(() => onProjectAction?.('duplicate'))}
      >
        <span class="surface-action-lead">
          <Icon name="layers" size={16} />
          <span>Duplicate</span>
        </span>
        <small class="mopt-meta">Copy</small>
      </button>

      <button
        type="button"
        class="surface-action-row"
        data-testid="mopt-proj-complete"
        onclick={() => runAndClose(() => onProjectAction?.('complete-project'))}
      >
        <span class="surface-action-lead">
          <Icon name="check-circle" size={16} />
          <span>{project.completed ? 'Reopen Project' : 'Complete Project'}</span>
        </span>
        <small class="mopt-meta">{project.openCount ?? 0} open</small>
      </button>

      <button
        type="button"
        class="surface-action-row danger"
        data-testid="mopt-proj-trash"
        onclick={() => runAndClose(() => onProjectAction?.('trash-project'))}
      >
        <span class="surface-action-lead">
          <Icon name="trash" size={16} />
          <span>Trash</span>
        </span>
        <small class="mopt-meta">Recoverable</small>
      </button>

      <div class="mopt-divider"></div>
    {/if}

    {#if isTodayView}
      <button
        type="button"
        class="surface-action-row"
        data-testid="mopt-group-project"
        aria-pressed={options.groupByProject}
        onclick={() => runAndClose(onToggleGroupByProject)}
      >
        <span class="surface-action-lead">
          <Icon name="layers" size={16} />
          <span>Group by project</span>
        </span>
        <small class="mopt-meta">{options.groupByProject ? 'On' : 'Off'}</small>
      </button>

      <button
        type="button"
        class="surface-action-row"
        data-testid="mopt-log-mode"
        onclick={() => runAndClose(onToggleLogMode)}
      >
        <span class="surface-action-lead">
          <Icon name="check-circle" size={16} />
          <span>{options.logMode === 'manual' ? 'Manual Logging' : 'Log Completed'}</span>
        </span>
        <small class="mopt-meta">
          {options.logMode === 'manual' ? 'Manual' : 'Immediate'}
        </small>
      </button>

      <button
        type="button"
        class="surface-action-row"
        data-testid="mopt-calendar"
        aria-pressed={options.calendarVisible}
        onclick={() => runAndClose(onToggleCalendar)}
      >
        <span class="surface-action-lead">
          <Icon name="calendar" size={16} />
          <span>{options.calendarVisible ? 'Hide Calendar' : 'Show Calendar'}</span>
        </span>
        <small class="mopt-meta">{options.calendarVisible ? 'Visible' : 'Hidden'}</small>
      </button>
    {/if}

    <button
      type="button"
      class="surface-action-row"
      data-testid="mopt-select-mode"
      aria-pressed={options.selectMode}
      onclick={() => runAndClose(onToggleSelectMode)}
    >
      <span class="surface-action-lead">
        <Icon name="checklist" size={16} />
        <span>{options.selectMode ? 'Exit Multi-Select' : 'Select Multiple Tasks'}</span>
      </span>
      <small class="mopt-meta">{options.selectMode ? 'Active' : 'Batch'}</small>
    </button>

    <div class="mopt-divider"></div>

    <button
      type="button"
      class="surface-action-row"
      data-testid="mopt-overdue-style"
      aria-label={`Overdue: ${OVERDUE_STYLE_SHORT_LABELS[overdueStyle.style]} (${OVERDUE_STYLE_LABELS[overdueStyle.style]})`}
      onclick={() => {
        if (onToggleOverdueStyle) {
          onToggleOverdueStyle();
        } else {
          overdueStyle.toggle();
        }
      }}
    >
      <span class="surface-action-lead">
        <Icon name="clock" size={16} />
        <span>Overdue: {OVERDUE_STYLE_SHORT_LABELS[overdueStyle.style]}</span>
      </span>
      <small class="mopt-meta">
        {OVERDUE_STYLE_LABELS[overdueStyle.style]}
      </small>
    </button>

    <button
      type="button"
      class="surface-action-row"
      data-testid="nested-theme-trigger"
      onclick={(event) => onOpenThemePicker?.(event.currentTarget)}
    >
      <span class="surface-action-lead">
        <Icon name={theme.resolved === 'graphite' ? 'moon-theme' : 'sun'} size={16} />
        <span>Theme ({theme.mode})</span>
      </span>
      <Icon name="more-dots" size={15} />
    </button>

    {#if syncStatus}
      <div class="mopt-divider"></div>
      <div data-testid="mobile-sync-overflow">
        {@render syncStatus()}
      </div>
    {/if}
  </div>
</FloatingSurface>

<style>
  .mob-options-stack {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .mopt-meta {
    font-size: 12px;
    font-weight: 520;
    color: var(--muted);
    flex: none;
  }

  .mopt-divider {
    height: 1px;
    background: var(--line);
    margin: 4px 2px;
  }

  .surface-action-row.danger {
    color: var(--danger);
  }

  .surface-action-row.danger .mopt-meta {
    color: var(--danger);
    opacity: 0.85;
  }
</style>
