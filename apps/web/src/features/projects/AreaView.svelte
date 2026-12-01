<script lang="ts">
  import type { Snippet } from 'svelte';
  import type {
    Area,
    EngineClient,
    OrderEntry,
    Project,
    Task,
    UserTaskPlan,
  } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import {
    TaskRowWithPeek,
    type ChecklistItemEntity,
  } from '../checklists';
  import {
    buildPlanMap,
    getEffectiveTagIds,
    getTaskAreaId,
    getTaskProjectId,
    isProjectActive,
    isProjectSomeday,
    isTaskInToday,
    isTaskOpen,
    isTaskOverdue,
    type TagEntity,
    type TaskRowContext,
  } from '../views/model';
  import InlineTaskComposer from '../views/InlineTaskComposer.svelte';
  import type { ShareRole } from '../sharing';
  import {
    dispatchSetItemTags,
    dispatchUpdateArea,
    generateUuid,
  } from './actions';
  import ProjectHealthCard from './ProjectHealthCard.svelte';

  interface Props {
    area: Area | undefined;
    tasks: readonly Task[];
    plans: readonly UserTaskPlan[];
    projects: readonly Project[];
    areas: readonly Area[];
    tags: readonly TagEntity[];
    checklistItems?: readonly ChecklistItemEntity[];
    orderEntries?: readonly OrderEntry[];
    todayIso: string;
    userId?: string;
    engineClient?: EngineClient | null;
    inlineCreateOpen?: boolean;
    onCreateInlineTask?: (title: string) => Promise<boolean | void> | boolean | void;
    onOpenInlineCreate?: () => void;
    onCloseInlineCreate?: () => void;
    onMutated?: () => void | Promise<void>;
    onToggleComplete?: (taskId: string) => void;
    onSelectTag?: (tagName: string) => void;
    onOpenProject?: (projectId: string) => void;
    onOpenArea?: (areaId: string) => void;
    isShared?: boolean;
    memberCount?: number;
    shareRole?: ShareRole | null;
    onOpenShare?: (anchor: HTMLElement | null) => void;
    taskRow?: Snippet<[TaskRowContext]>;
  }

  let {
    area,
    tasks,
    plans,
    projects,
    areas,
    tags,
    checklistItems = [],
    orderEntries = [],
    todayIso,
    userId,
    engineClient = null,
    inlineCreateOpen,
    onCreateInlineTask,
    onOpenInlineCreate,
    onCloseInlineCreate,
    onMutated,
    onToggleComplete,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    isShared = false,
    memberCount = 0,
    shareRole = null,
    onOpenShare,
    taskRow,
  }: Props = $props();

  const isReadOnly = $derived(shareRole === 'viewer');

  let editingName = $state(false);
  let nameDraft = $state('');
  let tagsMenuOpen = $state(false);
  let tagsAnchor = $state<HTMLElement | null>(null);
  let newTagDraft = $state('');
  let localAreaOverride = $state<Area | null>(null);
  let localInlineOpen = $state(false);

  const isInlineCreateOpen = $derived(
    !isReadOnly && (inlineCreateOpen !== undefined ? inlineCreateOpen : localInlineOpen),
  );

  function openInlineCreate(): void {
    if (isReadOnly) return;
    if (inlineCreateOpen === undefined) {
      localInlineOpen = true;
    }
    onOpenInlineCreate?.();
  }

  function closeInlineCreate(): void {
    if (inlineCreateOpen === undefined) {
      localInlineOpen = false;
    }
    onCloseInlineCreate?.();
  }

  $effect(() => {
    void area?.id;
    editingName = false;
    localAreaOverride = null;
    localInlineOpen = false;
  });

  const activeArea = $derived(localAreaOverride ?? area);
  const planByTask = $derived(buildPlanMap(plans, userId));
  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));
  const tagById = $derived(new Map(tags.map((t) => [t.id, t])));

  const directAreaTags = $derived(
    (activeArea?.tag_ids ?? [])
      .map((id) => tagById.get(id))
      .filter((t): t is TagEntity => t !== undefined),
  );

  const areaActiveProjects = $derived(
    activeArea
      ? projects.filter((p) => p.area_id === activeArea.id && isProjectActive(p))
      : [],
  );

  const areaSomedayProjects = $derived(
    activeArea
      ? projects.filter((p) => p.area_id === activeArea.id && isProjectSomeday(p))
      : [],
  );

  const areaLooseTasks = $derived(
    activeArea
      ? tasks.filter((t) => isTaskOpen(t) && getTaskAreaId(t) === activeArea.id)
      : [],
  );

  function buildContext(task: Task): TaskRowContext {
    const plan = planByTask.get(task.id);
    const projectId = getTaskProjectId(task);
    const areaId = getTaskAreaId(task);
    const taskTags = getEffectiveTagIds(task, projectById, areaById)
      .map((id) => tagById.get(id))
      .filter((t): t is TagEntity => t !== undefined);
    return {
      task,
      plan,
      project: projectId ? projectById.get(projectId) : undefined,
      area: areaId ? areaById.get(areaId) : undefined,
      tags: taskTags,
      isEvening: false,
      isOverdue: isTaskOverdue(task, plan, todayIso),
      isToday: isTaskInToday(task, plan, todayIso),
      todayIso,
      showProjectBadge: false,
    };
  }

  function startRename(): void {
    if (!activeArea || isReadOnly) return;
    nameDraft = activeArea.name;
    editingName = true;
  }

  async function saveRename(event?: SubmitEvent): Promise<void> {
    event?.preventDefault();
    if (!activeArea || isReadOnly) return;
    const clean = nameDraft.trim();
    editingName = false;
    if (!clean || clean === activeArea.name) return;
    try {
      const dispatched = await dispatchUpdateArea(engineClient, activeArea.id, clean);
      if (dispatched) {
        await onMutated?.();
      } else {
        localAreaOverride = { ...activeArea, name: clean };
      }
      toast.show(`Renamed area to "${clean}"`);
    } catch (err) {
      toast.show(`Rename area failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async function toggleAreaTag(tagId: string): Promise<void> {
    if (!activeArea) return;
    const has = activeArea.tag_ids.includes(tagId);
    const nextIds = has
      ? activeArea.tag_ids.filter((id) => id !== tagId)
      : [...activeArea.tag_ids, tagId];
    try {
      const dispatched = await dispatchSetItemTags(
        engineClient,
        { area: activeArea.id },
        nextIds,
      );
      if (dispatched) {
        await onMutated?.();
      } else {
        localAreaOverride = { ...activeArea, tag_ids: nextIds };
      }
    } catch (err) {
      toast.show(`Update area tags failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async function createAndAttachTag(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!activeArea || !engineClient) return;
    const clean = newTagDraft.trim().replace(/^#/, '');
    if (!clean) return;
    try {
      const existing = tags.find((t) => t.name.toLowerCase() === clean.toLowerCase());
      let tagId = existing?.id;
      if (!tagId) {
        tagId = generateUuid();
        await engineClient.dispatch({
          type: 'upsert_tag',
          tag_id: tagId,
          name: clean,
          parent_id: null,
          shortcut_slot: null,
        });
      }
      const nextIds = activeArea.tag_ids.includes(tagId)
        ? activeArea.tag_ids
        : [...activeArea.tag_ids, tagId];
      await dispatchSetItemTags(engineClient, { area: activeArea.id }, nextIds);
      newTagDraft = '';
      await onMutated?.();
      toast.show(`Tagged area with #${clean}`);
    } catch (err) {
      toast.show(`Create tag failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
</script>

<section
  class="view-root area-view"
  data-testid="special-view-area"
  data-area-id={activeArea?.id ?? ''}
>
  <header class="page-head">
    <div class="title-row">
      {#if editingName}
        <form class="area-title-form" onsubmit={(e) => void saveRename(e)}>
          <span class="head-ico"><Icon name="folder" size={22} /></span>
          <input
            type="text"
            class="area-title-input"
            data-testid="area-title-input"
            bind:value={nameDraft}
            aria-label="Area name"
            onblur={() => void saveRename()}
            onkeydown={(e) => {
              if (e.key === 'Escape') {
                e.stopPropagation();
                editingName = false;
              }
            }}
          />
        </form>
      {:else}
        <h1>
          <span class="head-ico"><Icon name="folder" size={22} /></span>
          <button
            type="button"
            class="area-title-btn"
            disabled={isReadOnly}
            title={isReadOnly ? 'Read-only (Viewer)' : 'Click to rename area'}
            onclick={startRename}
          >
            {activeArea?.name ?? 'Area'}
          </button>
        </h1>
      {/if}

      {#if onOpenShare && activeArea}
        <button
          type="button"
          class="share-hdr-btn"
          class:is-shared={isShared}
          data-testid="area-share-btn"
          title={isShared ? `Shared (${memberCount})` : 'Share area'}
          aria-label={isShared ? `Share area (${memberCount} members)` : 'Share area'}
          onclick={(e) => onOpenShare?.(e.currentTarget)}
        >
          <Icon name="share" size={14} />
          {#if isShared && memberCount > 0}
            <span class="share-count-badge" data-testid="share-member-count">{memberCount}</span>
          {/if}
        </button>
      {/if}
    </div>

    <div class="area-tags-bar" data-testid="area-tags-bar">
      {#each directAreaTags as tag (tag.id)}
        <button
          type="button"
          class="area-tag-chip"
          data-testid={`area-tag-${tag.name}`}
          onclick={() => onSelectTag?.(tag.name)}
        >
          #{tag.name}
        </button>
      {/each}

      {#if !isReadOnly}
        <button
          type="button"
          class="area-tag-add-btn"
          data-testid="area-tags-btn"
          onclick={(e) => {
            tagsAnchor = e.currentTarget;
            tagsMenuOpen = !tagsMenuOpen;
          }}
        >
          <Icon name="tag" size={12} />
          <span>{directAreaTags.length > 0 ? '+ Tag' : 'Add area tag'}</span>
        </button>
      {/if}
    </div>
  </header>

  {#if isReadOnly}
    <div class="viewer-lock-banner" data-testid="viewer-readonly-banner" role="status">
      <strong>Read-only (Viewer)</strong> — Shared area details are locked. You can still
      schedule tasks into your own private Today &amp; This Evening plan.
    </div>
  {/if}

  <div class="sec-head">
    <h2>Active Projects ({areaActiveProjects.length})</h2>
  </div>
  {#if areaActiveProjects.length > 0}
    <div class="proj-health-grid" data-testid="area-projects-grid">
      {#each areaActiveProjects as project (project.id)}
        <ProjectHealthCard
          {project}
          {tasks}
          {todayIso}
          {onOpenProject}
        />
      {/each}
    </div>
  {:else}
    <div class="empty-state">No active projects in this area yet.</div>
  {/if}

  <div class="sec-head">
    <h2>Area To-Dos ({areaLooseTasks.length})</h2>
  </div>
  {#if areaLooseTasks.length === 0}
    <div class="empty-state">No standalone to-dos in this area.</div>
  {:else}
    <ul class="spine-list" data-testid="area-loose-list">
      {#each areaLooseTasks as task (task.id)}
        {@const ctx = buildContext(task)}
        {#if taskRow}
          {@render taskRow(ctx)}
        {:else}
          <TaskRowWithPeek
            context={ctx}
            {checklistItems}
            {orderEntries}
            {engineClient}
            {onMutated}
            {onToggleComplete}
            {onSelectTag}
            {onOpenProject}
            {onOpenArea}
          />
        {/if}
      {/each}
    </ul>
  {/if}

  {#if onCreateInlineTask && !isReadOnly}
    <div class="inline-create-slot">
      {#if isInlineCreateOpen}
        <InlineTaskComposer
          open={true}
          placeholder={activeArea ? `New to-do in ${activeArea.name}…` : 'New area to-do…'}
          ariaLabel={activeArea ? `New to-do in ${activeArea.name}` : 'New area to-do'}
          testId="area-inline-composer"
          disabled={isReadOnly}
          onCreate={onCreateInlineTask}
          onClose={closeInlineCreate}
        />
      {:else}
        <button
          type="button"
          class="inline-create-trigger"
          data-testid="area-inline-create-btn"
          onclick={openInlineCreate}
        >
          <Icon name="plus" size={14} />
          <span>New To-Do</span>
        </button>
      {/if}
    </div>
  {/if}

  {#if areaSomedayProjects.length > 0}
    <div class="sec-head">
      <h2>Someday Projects ({areaSomedayProjects.length})</h2>
    </div>
    <div class="proj-health-grid" data-testid="area-someday-projects-grid">
      {#each areaSomedayProjects as project (project.id)}
        <ProjectHealthCard
          {project}
          {tasks}
          {todayIso}
          {onOpenProject}
        />
      {/each}
    </div>
  {/if}
</section>

<FloatingSurface
  bind:open={tagsMenuOpen}
  anchor={tagsAnchor}
  label="Area tags"
  mobileTitle="Area Tags"
  testId="area-tags-surface"
>
  <div class="surface-stack">
    {#if engineClient}
      <form class="surface-tag-form" onsubmit={(e) => void createAndAttachTag(e)}>
        <input
          type="text"
          placeholder="New area #tag…"
          bind:value={newTagDraft}
          aria-label="New area tag"
        />
        <button type="submit" class="btn-primary tag-go-btn" disabled={!newTagDraft.trim()}>
          Add
        </button>
      </form>
    {/if}
    {#if tags.length === 0}
      <p class="surface-empty">No tags created yet.</p>
    {:else}
      {#each tags as tag (tag.id)}
        {@const attached = activeArea?.tag_ids.includes(tag.id) ?? false}
        <button
          type="button"
          class="surface-action-row"
          onclick={() => void toggleAreaTag(tag.id)}
        >
          <span class="surface-action-lead">
            <Icon name="tag" size={14} />
            <span>#{tag.name}</span>
          </span>
          <span class="tag-check-mark">{attached ? '✓' : ''}</span>
        </button>
      {/each}
    {/if}
  </div>
</FloatingSurface>

<style>
  .share-hdr-btn {
    margin-left: auto;
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 28px;
    padding: 0 9px;
    border-radius: 7px;
    color: var(--muted);
    background: transparent;
    border: 1px solid transparent;
    font-size: 12px;
    font-weight: 560;
    flex: none;
  }

  .share-hdr-btn:hover,
  .share-hdr-btn.is-shared {
    color: var(--ink-soft);
    background: var(--row-hover);
    border-color: var(--line);
  }

  .share-count-badge {
    font-size: 11px;
    font-weight: 620;
    font-variant-numeric: tabular-nums;
    color: var(--muted);
  }

  .viewer-lock-banner {
    margin-top: 8px;
    padding: 8px 11px;
    border-radius: 9px;
    background: var(--input);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    font-size: 12.4px;
    line-height: 1.4;
  }

  .head-ico {
    display: inline-flex;
    align-items: center;
    color: var(--muted);
  }

  .area-title-btn {
    padding: 0;
    font: inherit;
    font-size: inherit;
    font-weight: inherit;
    letter-spacing: inherit;
    color: var(--ink);
  }

  .area-title-btn:hover {
    background: var(--row-hover);
  }

  .area-title-form {
    display: flex;
    align-items: center;
    gap: 10px;
    flex: 1;
  }

  .area-title-input {
    flex: 1;
    font-size: 24px;
    font-weight: 700;
    padding: 2px 6px;
  }

  .area-tags-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    margin-top: 8px;
  }

  .area-tag-chip {
    display: inline-flex;
    align-items: center;
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 12px;
    font-weight: 540;
    color: var(--ink-soft);
    background: var(--line-soft);
    border: 1px solid var(--line);
  }

  .area-tag-chip:hover {
    border-color: var(--accent);
    color: var(--accent);
    background: var(--accent-soft);
  }

  .area-tag-add-btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 12px;
    font-weight: 520;
    color: var(--muted);
  }

  .area-tag-add-btn:hover {
    color: var(--ink);
    background: var(--row-hover);
  }

  .sec-head {
    margin: 20px 0 10px;
    padding-bottom: 6px;
    border-bottom: 1px solid var(--line);
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .sec-head h2 {
    margin: 0;
    font-size: 14px;
    font-weight: 650;
    color: var(--ink);
  }

  .proj-health-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(260px, 1fr));
    gap: 10px;
  }

  .empty-state {
    padding: 24px 16px;
    text-align: center;
    font-size: 13.5px;
    color: var(--muted);
    border: 1px dashed var(--line);
    border-radius: 12px;
    margin-top: 8px;
  }

  .surface-stack {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .surface-tag-form {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 4px;
  }

  .surface-tag-form input {
    flex: 1;
    min-width: 0;
    font-size: 13px;
  }

  .tag-go-btn {
    font-size: 12px;
    padding: 5px 9px;
  }

  .surface-empty {
    margin: 4px;
    font-size: 12.5px;
    color: var(--muted);
  }

  .tag-check-mark {
    color: var(--accent);
    font-weight: 700;
    font-size: 12px;
  }

  .inline-create-slot {
    margin-top: 8px;
  }

  .inline-create-trigger {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    padding: 5px 8px 5px 2px;
    border-radius: 8px;
    font-size: 13px;
    font-weight: 500;
    color: var(--muted);
    transition: background 0.12s ease, color 0.12s ease;
  }

  .inline-create-trigger:hover {
    background: var(--row-hover);
    color: var(--ink);
  }
</style>
