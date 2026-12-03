<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import type { IconName } from '../../lib/icons/icons';
  import ProgressPie from '../../lib/ui/ProgressPie.svelte';
  import type { MobileProjectItem, MobileTagItem } from './types';

  interface Props {
    title: string;
    icon: IconName;
    progressRatio: number;
    completedCount?: number;
    totalCount?: number;
    project?: MobileProjectItem | null;
    projectReadOnly?: boolean;
    projectEditingNotice?: string | null;
    onProjectBeginEditing?: (projectId: string, field?: string) => void;
    onProjectEndEditing?: (projectId: string) => void;
    draftScope?: string;
    tags?: readonly MobileTagItem[];
    tagsOpen?: boolean;
    activeTag?: string | null;
    calendarVisible?: boolean;
    headerEl?: HTMLElement | null;
    onOpenSchedule?: (anchor: HTMLElement | null) => void;
    onSelectTag?: (tagId: string | null) => void;
    onProjectNotesChange?: (
      notes: string,
      projectId?: string,
      originScope?: string,
    ) => boolean | void | Promise<boolean | void>;
    onEditingChange?: (editing: boolean) => void;
  }

  let {
    title,
    icon,
    progressRatio,
    completedCount = 0,
    totalCount = 0,
    project = null,
    projectReadOnly = false,
    projectEditingNotice = null,
    onProjectBeginEditing,
    onProjectEndEditing,
    draftScope,
    tags = [],
    tagsOpen = false,
    activeTag = null,
    calendarVisible = true,
    headerEl = $bindable(null),
    onOpenSchedule,
    onSelectTag,
    onProjectNotesChange,
    onEditingChange,
  }: Props = $props();

  const showTagStrip = $derived(tagsOpen || activeTag !== null);
  const progressPercent = $derived(Math.round(progressRatio * 100));
</script>

<div
  bind:this={headerEl}
  class="mob-compact-header"
  data-testid="mobile-compact-header"
>
  <div class="mob-page-head">
    <div class="mob-title-row">
      <h1 class="mob-h1">
        {#if project}
          <ProgressPie
            value={project.progress}
            size={21}
            label={`${Math.round(project.progress * 100)}% completed`}
          />
        {:else}
          <Icon name={icon} size={21} />
        {/if}
        <span>{title}</span>
      </h1>

      {#if !project}
        <ProgressPie
          value={progressRatio}
          size={19}
          label={`${progressPercent}% completed`}
        />
      {/if}
    </div>
  </div>

  {#if project}
    <div
      class="mob-proj-status-strip"
      data-testid="mob-proj-status-strip"
      aria-label="Project status"
    >
      <button
        type="button"
        class="proj-pill"
        data-testid="schedule-popover-trigger"
        onclick={(event) => onOpenSchedule?.(event.currentTarget)}
      >
        <Icon name="calendar" size={13} />
        <span>{project.when === 'today' ? 'Today' : project.when === 'someday' ? 'Someday' : 'Anytime'}</span>
      </button>

      {#if project.deadline}
        <span class="proj-pill">
          <Icon name="flag" size={13} />
          <span>{project.deadline}</span>
        </span>
      {/if}

      <span class="proj-pill">
        <span>{Math.round(project.progress * 100)}% done</span>
      </span>

      <span class="proj-pill">
        <span>{project.openCount ?? 0} open</span>
      </span>
    </div>

    {#await import('./MobileProjectNotesPreview.svelte') then { default: MobileProjectNotesPreview }}
      <MobileProjectNotesPreview
        projectId={project.id}
        notes={project.notes ?? ''}
        readOnly={projectReadOnly}
        editingNotice={projectEditingNotice}
        onBeginEditing={onProjectBeginEditing}
        onEndEditing={onProjectEndEditing}
        {draftScope}
        onNotesChange={onProjectNotesChange}
        {onEditingChange}
      />
    {/await}
  {:else}
    <div class="mob-today-bar">
      <button
        type="button"
        class="meta-pill mob-schedule-pill"
        data-testid="schedule-popover-trigger"
        onclick={(event) => onOpenSchedule?.(event.currentTarget)}
      >
        <Icon name="calendar" size={14} />
        <span>Schedule</span>
      </button>

      <div class="mob-pulse-summary" data-testid="mob-pulse-summary">
        <span class="mob-pulse-track" aria-hidden="true">
          <span class="mob-pulse-fill" style={`width: ${progressPercent}%;`}></span>
        </span>
        <span class="mob-pulse-text">{completedCount}/{totalCount} done</span>
      </div>

      {#if calendarVisible}
        <span class="mob-cal-pill" data-testid="mob-cal-pill">
          <Icon name="clock" size={13} />
          <span>Today</span>
        </span>
      {/if}
    </div>
  {/if}

  {#if showTagStrip}
    <div
      class="mob-tag-strip"
      data-testid="mob-tag-strip"
      role="group"
      aria-label="Filter by tag"
    >
      <button
        type="button"
        class="mob-tag-chip"
        class:active={activeTag === null}
        data-testid="mob-tag-all"
        onclick={() => onSelectTag?.(null)}
      >
        All
      </button>
      {#if tags.length === 0}
        <span class="mob-tag-empty">No tags yet</span>
      {:else}
        {#each tags as tag (tag.id)}
          <button
            type="button"
            class="mob-tag-chip"
            class:active={activeTag === tag.id}
            data-testid={`mob-tag-${tag.id}`}
            data-tag-label={tag.label.toLowerCase()}
            onclick={() => onSelectTag?.(tag.id)}
          >
            <span>#{tag.label}</span>
            {#if tag.count !== undefined}
              <span class="mob-tag-count">{tag.count}</span>
            {/if}
          </button>
        {/each}
      {/if}
    </div>
  {/if}
</div>

<style>
  .mob-compact-header {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-bottom: 6px;
  }

  .mob-page-head {
    margin: 0;
  }

  .mob-title-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .mob-h1 {
    margin: 0;
    font-size: 24px;
    font-weight: 700;
    letter-spacing: -0.025em;
    line-height: 1.15;
    display: inline-flex;
    align-items: center;
    gap: 8px;
    color: var(--ink);
    min-width: 0;
  }

  .mob-h1 span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .mob-today-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 34px;
  }

  .mob-schedule-pill {
    min-height: 34px;
    padding: 5px 10px;
    font-size: 12.5px;
    border-radius: 10px;
    flex: none;
  }

  .mob-pulse-summary {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    flex: 1;
    min-width: 0;
    padding: 5px 9px;
    border-radius: 10px;
    background: var(--line-soft);
    border: 1px solid var(--line);
    min-height: 34px;
  }

  .mob-pulse-track {
    width: 38px;
    height: 5px;
    border-radius: 999px;
    background: var(--track);
    overflow: hidden;
    flex: none;
  }

  .mob-pulse-fill {
    display: block;
    height: 100%;
    border-radius: 999px;
    background: var(--accent);
  }

  .mob-pulse-text {
    font-size: 12px;
    font-weight: 560;
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .mob-cal-pill {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-height: 34px;
    padding: 5px 9px;
    border-radius: 10px;
    background: var(--line-soft);
    color: var(--ink-soft);
    font-size: 12px;
    font-weight: 560;
    flex: none;
  }

  .mob-proj-status-strip {
    display: flex;
    align-items: center;
    flex-wrap: nowrap;
    gap: 6px;
    height: 32px;
    min-height: 32px;
    overflow-x: auto;
    -webkit-overflow-scrolling: touch;
    scrollbar-width: none;
    margin: 0 -14px;
    padding: 0 14px;
  }

  .mob-proj-status-strip::-webkit-scrollbar {
    display: none;
  }

  .proj-pill {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 28px;
    padding: 0 10px;
    border-radius: 999px;
    border: 1px solid var(--line);
    background: var(--card);
    color: var(--ink-soft);
    font-size: 12px;
    font-weight: 560;
    white-space: nowrap;
    flex: none;
  }

  .mob-tag-strip {
    display: flex;
    align-items: center;
    flex-wrap: nowrap;
    gap: 6px;
    overflow-x: auto;
    -webkit-overflow-scrolling: touch;
    scrollbar-width: none;
    margin: 2px -14px 0;
    padding: 2px 14px;
  }

  .mob-tag-strip::-webkit-scrollbar {
    display: none;
  }

  .mob-tag-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-height: 30px;
    padding: 4px 10px;
    border-radius: 999px;
    border: 1px solid var(--line);
    background: var(--card);
    color: var(--ink-soft);
    font-size: 12px;
    font-weight: 560;
    white-space: nowrap;
    flex: none;
  }

  .mob-tag-chip.active {
    background: var(--accent-soft);
    border-color: var(--select-border);
    color: var(--accent);
  }

  .mob-tag-count {
    font-size: 11px;
    opacity: 0.75;
  }

  .mob-tag-empty {
    font-size: 12px;
    color: var(--muted);
    padding: 4px 6px;
    white-space: nowrap;
  }
</style>
