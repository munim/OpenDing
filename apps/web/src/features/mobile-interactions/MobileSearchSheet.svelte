<script lang="ts">
  import { tick } from 'svelte';
  import type { Area, Project, Task } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import type { IconName } from '../../lib/icons/icons';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';
  import { isTaskInArchivedHeading, type TagEntity } from '../views/model';
  import type { AppRoute } from '../views/router.svelte';

  export type MobileSearchScope = 'all' | 'lists' | 'todos' | 'tags' | 'commands';

  export interface MobileSearchCommand {
    id: string;
    label: string;
    meta?: string;
    icon: IconName;
    run: () => void;
  }

  interface SearchResultItem {
    key: string;
    scope: Exclude<MobileSearchScope, 'all'>;
    label: string;
    meta: string;
    icon: IconName;
    onSelect: () => void;
  }

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    tasks: readonly Task[];
    projects: readonly Project[];
    areas: readonly Area[];
    tags: readonly TagEntity[];
    archivedHeadingIds?: ReadonlySet<string>;
    commands?: readonly MobileSearchCommand[];
    onNavigate: (route: AppRoute) => void;
    onSelectTask: (task: Task) => void;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    tasks,
    projects,
    areas,
    tags,
    archivedHeadingIds,
    commands = [],
    onNavigate,
    onSelectTask,
    onClose,
  }: Props = $props();

  const SCOPES: ReadonlyArray<{ id: MobileSearchScope; label: string }> = [
    { id: 'all', label: 'All' },
    { id: 'lists', label: 'Lists & Projects' },
    { id: 'todos', label: 'To-Dos' },
    { id: 'tags', label: '#Tags' },
    { id: 'commands', label: 'Commands' },
  ];

  let query = $state('');
  let activeScope = $state<MobileSearchScope>('all');
  let inputEl = $state<HTMLInputElement | null>(null);

  $effect(() => {
    if (open) {
      query = '';
      activeScope = 'all';
      void tick().then(() => inputEl?.focus());
    }
  });

  function close(): void {
    open = false;
    onClose?.();
  }

  const allItems = $derived.by<SearchResultItem[]>(() => {
    const builtInLists: SearchResultItem[] = [
      {
        key: 'list:inbox',
        scope: 'lists',
        label: 'Inbox',
        meta: 'List',
        icon: 'inbox',
        onSelect: () => onNavigate({ kind: 'inbox' }),
      },
      {
        key: 'list:today',
        scope: 'lists',
        label: 'Today',
        meta: 'List',
        icon: 'star',
        onSelect: () => onNavigate({ kind: 'today' }),
      },
      {
        key: 'list:upcoming',
        scope: 'lists',
        label: 'Upcoming',
        meta: 'List',
        icon: 'calendar',
        onSelect: () => onNavigate({ kind: 'upcoming' }),
      },
      {
        key: 'list:anytime',
        scope: 'lists',
        label: 'Anytime',
        meta: 'List',
        icon: 'layers',
        onSelect: () => onNavigate({ kind: 'anytime' }),
      },
      {
        key: 'list:someday',
        scope: 'lists',
        label: 'Someday',
        meta: 'List',
        icon: 'archive-box',
        onSelect: () => onNavigate({ kind: 'someday' }),
      },
      {
        key: 'list:logbook',
        scope: 'lists',
        label: 'Logbook',
        meta: 'List',
        icon: 'check-circle',
        onSelect: () => onNavigate({ kind: 'logbook' }),
      },
      {
        key: 'list:trash',
        scope: 'lists',
        label: 'Trash',
        meta: 'List',
        icon: 'trash',
        onSelect: () => onNavigate({ kind: 'trash' }),
      },
    ];

    const areaItems: SearchResultItem[] = areas.map((area) => ({
      key: `area:${area.id}`,
      scope: 'lists',
      label: area.name,
      meta: 'Area',
      icon: 'folder',
      onSelect: () => onNavigate({ kind: 'area', id: area.id }),
    }));

    const projectItems: SearchResultItem[] = projects
      .filter((p) => !p.trashed_at)
      .map((project) => ({
        key: `project:${project.id}`,
        scope: 'lists',
        label: project.title,
        meta: 'Project',
        icon: 'layers',
        onSelect: () => onNavigate({ kind: 'project', id: project.id }),
      }));

    const todoItems: SearchResultItem[] = tasks
      .filter(
        (t) =>
          !t.trashed_at &&
          (t.logged_at !== null || !isTaskInArchivedHeading(t, archivedHeadingIds)),
      )
      .map((task) => ({
        key: `todo:${task.id}`,
        scope: 'todos',
        label: task.title,
        meta: task.lifecycle.status === 'completed' ? 'Completed' : 'To-Do',
        icon: task.lifecycle.status === 'completed' ? 'check-circle' : 'star',
        onSelect: () => onSelectTask(task),
      }));

    const tagItems: SearchResultItem[] = tags.map((tag) => ({
      key: `tag:${tag.id}`,
      scope: 'tags',
      label: `#${tag.name.replace(/^#+/, '')}`,
      meta: 'Tag',
      icon: 'tag',
      onSelect: () => onNavigate({ kind: 'global-tag', tag: tag.name.replace(/^#+/, '') }),
    }));

    const cmdItems: SearchResultItem[] = commands.map((cmd) => ({
      key: `cmd:${cmd.id}`,
      scope: 'commands',
      label: cmd.label,
      meta: cmd.meta ?? 'Command',
      icon: cmd.icon,
      onSelect: cmd.run,
    }));

    return [
      ...builtInLists,
      ...areaItems,
      ...projectItems,
      ...todoItems,
      ...tagItems,
      ...cmdItems,
    ];
  });

  const filteredItems = $derived.by(() => {
    const q = query.trim().toLowerCase();
    const scoped =
      activeScope === 'all'
        ? allItems
        : allItems.filter((item) => item.scope === activeScope);
    if (!q) return scoped.slice(0, 24);
    return scoped.filter(
      (item) =>
        item.label.toLowerCase().includes(q) || item.meta.toLowerCase().includes(q),
    );
  });

  function activateItem(item: SearchResultItem): void {
    close();
    item.onSelect();
  }
</script>

<FloatingSurface
  bind:open
  {anchor}
  forceMode="sheet"
  label="Search"
  mobileTitle="Search"
  testId="mobile-search-sheet"
  {onClose}
>
  <div class="mob-search-body">
    <div class="mob-search-head">
      <Icon name="search" size={16} />
      <input
        bind:this={inputEl}
        type="search"
        class="mob-search-input"
        data-testid="mob-search-input"
        placeholder="Search lists, to-dos, #tags, or commands…"
        aria-label="Search lists, to-dos, tags, or commands"
        bind:value={query}
      />
    </div>

    <div
      class="mob-search-scopes"
      role="tablist"
      aria-label="Search scope"
      data-testid="mob-search-scopes"
    >
      {#each SCOPES as scope (scope.id)}
        <button
          type="button"
          role="tab"
          aria-selected={activeScope === scope.id}
          class="mob-scope-chip"
          class:active={activeScope === scope.id}
          data-testid={`mob-scope-${scope.id}`}
          onclick={() => (activeScope = scope.id)}
        >
          {scope.label}
        </button>
      {/each}
    </div>

    <div class="mob-search-list" role="listbox" aria-label="Search results" data-testid="mob-search-list">
      {#if filteredItems.length === 0}
        <p class="mob-search-empty" data-testid="mob-search-empty">No matching results.</p>
      {:else}
        {#each filteredItems as item (item.key)}
          <button
            type="button"
            role="option"
            aria-selected="false"
            class="mob-search-row"
            data-testid="mob-search-result"
            data-result-scope={item.scope}
            onclick={() => activateItem(item)}
          >
            <span class="mob-search-lead">
              <Icon name={item.icon} size={15} />
              <span class="mob-search-label">{item.label}</span>
            </span>
            <span class="mob-search-meta">{item.meta}</span>
          </button>
        {/each}
      {/if}
    </div>
  </div>
</FloatingSurface>

<style>
  .mob-search-body {
    display: flex;
    flex-direction: column;
    gap: 10px;
    width: 100%;
    max-width: 100%;
  }

  .mob-search-head {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 0 12px;
    min-height: 42px;
    border-radius: 12px;
    background: var(--input);
    border: 1px solid var(--line);
    color: var(--muted);
  }

  .mob-search-input {
    flex: 1 1 auto;
    min-width: 0;
    min-height: 38px;
    border: 0;
    background: transparent;
    padding: 4px 0;
    font-size: 16px;
    color: var(--ink);
    outline: none;
  }

  .mob-search-scopes {
    display: flex;
    align-items: center;
    flex-wrap: nowrap;
    gap: 6px;
    overflow-x: auto;
    -webkit-overflow-scrolling: touch;
    scrollbar-width: none;
    padding-bottom: 2px;
  }

  .mob-search-scopes::-webkit-scrollbar {
    display: none;
  }

  .mob-scope-chip {
    flex: none;
    min-height: 34px;
    height: 34px;
    padding: 0 12px;
    border-radius: 999px;
    background: var(--line-soft);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    font-size: 13px;
    font-weight: 560;
    white-space: nowrap;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .mob-scope-chip.active {
    background: var(--accent-soft);
    border-color: var(--select-border);
    color: var(--accent);
    font-weight: 640;
  }

  .mob-search-list {
    display: flex;
    flex-direction: column;
    gap: 3px;
    max-height: 52vh;
    overflow-y: auto;
    scrollbar-width: none;
  }

  .mob-search-list::-webkit-scrollbar {
    display: none;
  }

  .mob-search-row {
    width: 100%;
    min-height: 44px;
    padding: 9px 12px;
    border-radius: 11px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    font-size: 14.5px;
    font-weight: 520;
    color: var(--popover-text);
  }

  .mob-search-row:active {
    background: var(--row-hover);
  }

  .mob-search-lead {
    display: inline-flex;
    align-items: center;
    gap: 9px;
    min-width: 0;
    flex: 1 1 auto;
  }

  .mob-search-label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .mob-search-meta {
    font-size: 12px;
    color: var(--muted);
    flex: none;
    white-space: nowrap;
  }

  .mob-search-empty {
    margin: 12px 0;
    text-align: center;
    font-size: 13.5px;
    color: var(--muted);
  }
</style>
