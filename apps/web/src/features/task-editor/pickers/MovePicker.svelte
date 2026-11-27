<script lang="ts">
  import type {
    Area,
    ProcessingState,
    Project,
    TaskParent,
  } from '../../../lib/engine/client';
  import Icon from '../../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../../lib/ui/FloatingSurface.svelte';
  import type { HeadingEntity } from '../../views/model';
  import { buildMoveDestinations, type MoveDestination } from '../model';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    areas: readonly Area[];
    projects: readonly Project[];
    headings: readonly HeadingEntity[];
    currentParent: TaskParent | null;
    onMove: (parent: TaskParent | null, processing: ProcessingState) => void | Promise<void>;
    onCreateProjectAndMove: (projectTitle: string) => void | Promise<void>;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    areas,
    projects,
    headings,
    currentParent,
    onMove,
    onCreateProjectAndMove,
    onClose,
  }: Props = $props();

  let query = $state('');

  const result = $derived(buildMoveDestinations(areas, projects, headings, query));

  $effect(() => {
    if (!open) {
      query = '';
    }
  });

  function isCurrent(dest: MoveDestination): boolean {
    if (dest.parent === null && currentParent === null) return true;
    if (!dest.parent || !currentParent) return false;
    if ('area' in dest.parent && 'area' in currentParent) {
      return dest.parent.area === currentParent.area;
    }
    if ('project' in dest.parent && 'project' in currentParent) {
      return (
        dest.parent.project.project_id === currentParent.project.project_id &&
        dest.parent.project.heading_id === currentParent.project.heading_id
      );
    }
    return false;
  }

  async function selectDest(dest: MoveDestination): Promise<void> {
    await onMove(dest.parent, dest.processing);
    open = false;
    onClose?.();
  }

  async function handleCreateAndMove(): Promise<void> {
    const title = result.trimmedQuery;
    if (!title) return;
    await onCreateProjectAndMove(title);
    open = false;
    onClose?.();
  }

  async function handleKeydown(event: KeyboardEvent): Promise<void> {
    if (event.key !== 'Enter') return;
    event.preventDefault();
    const first = result.items[0];
    if (first) {
      await selectDest(first);
    } else if (result.canCreateProject) {
      await handleCreateAndMove();
    }
  }
</script>

<FloatingSurface
  bind:open
  {anchor}
  label="Move to Project, Heading, or Area"
  mobileTitle="Move"
  testId="picker-move"
  {onClose}
>
  <div class="move-body">
    <input
      type="text"
      class="move-search"
      data-testid="move-search-input"
      placeholder="Search area, project, heading — or create…"
      bind:value={query}
      autocomplete="off"
      aria-label="Search destination"
      onkeydown={(e) => void handleKeydown(e)}
    />

    <div class="move-list" role="listbox" aria-label="Move destinations">
      {#each result.items as dest (`${dest.kind}:${dest.id}`)}
        <button
          type="button"
          class="move-opt"
          class:is-active={isCurrent(dest)}
          class:is-indented={dest.indent > 0 && !query.trim()}
          data-testid={`move-opt-${dest.kind}-${dest.id}`}
          onclick={() => void selectDest(dest)}
        >
          <span class="move-lead">
            <Icon
              name={dest.kind === 'inbox' ? 'inbox' : dest.kind === 'area' ? 'layers' : 'folder'}
              size={13.5}
            />
            <span class="move-label">{dest.label}</span>
          </span>
          {#if dest.sublabel}
            <small class="move-sub">{dest.sublabel}</small>
          {/if}
        </button>
      {/each}

      {#if result.canCreateProject}
        <button
          type="button"
          class="move-opt create-opt"
          data-testid="move-create-project"
          onclick={() => void handleCreateAndMove()}
        >
          <span class="move-lead">
            <Icon name="plus" size={13.5} />
            <span class="move-label">Create project “{result.trimmedQuery}” & Move</span>
          </span>
          <small class="move-sub">↵</small>
        </button>
      {/if}

      {#if result.items.length === 0 && !result.canCreateProject}
        <p class="move-empty">No matching lists.</p>
      {/if}
    </div>
  </div>
</FloatingSurface>

<style>
  .move-body {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 260px;
  }

  .move-search {
    width: 100%;
    padding: 6px 9px;
    border-radius: 8px;
    border: 1px solid var(--card-border);
    background: var(--input);
    color: var(--ink);
    font-size: 12.5px;
  }

  .move-list {
    max-height: 230px;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .move-opt {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 6.5px 9px;
    border-radius: 8px;
    color: var(--popover-text);
    font-size: 12.5px;
  }

  .move-opt.is-indented {
    padding-left: 22px;
  }

  .move-opt:hover {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .move-opt.is-active {
    background: var(--accent);
    color: #ffffff;
  }

  .move-opt.create-opt {
    margin-top: 3px;
    border-top: 1px solid var(--line);
    color: var(--accent);
    font-weight: 600;
  }

  .move-lead {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }

  .move-label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .move-sub {
    color: var(--popover-muted);
    font-size: 11px;
    flex: none;
  }

  .move-opt.is-active .move-sub {
    color: rgba(255, 255, 255, 0.85);
  }

  .move-empty {
    margin: 4px 0;
    padding: 6px 8px;
    font-size: 12px;
    color: var(--popover-muted);
  }
</style>
