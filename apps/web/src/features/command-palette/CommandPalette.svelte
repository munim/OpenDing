<script lang="ts">
  import { tick } from 'svelte';
  import type { Area, Project, Task, UserTaskPlan } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import {
    overdueStyle as overdueStyleStore,
    type OverdueStyle,
  } from '../../lib/ui/overdueStyle.svelte';
  import ProgressPie from '../../lib/ui/ProgressPie.svelte';
  import { registerSurfaceLayer } from '../../lib/ui/surfaceStack';
  import type { ChecklistItemEntity } from '../task-editor/model';
  import type { TagEntity } from '../views/model';
  import type { AppRoute } from '../views/router.svelte';
  import { buildPaletteEntries, cycleScope } from './search';
  import {
    PALETTE_SCOPES,
    type PaletteCommandId,
    type PaletteEntry,
    type PaletteScope,
  } from './types';

  interface Props {
    open?: boolean;
    initialQuery?: string;
    tasks: readonly Task[];
    plans: readonly UserTaskPlan[];
    projects: readonly Project[];
    areas: readonly Area[];
    tags: readonly TagEntity[];
    checklistItems: readonly ChecklistItemEntity[];
    archivedHeadingIds?: ReadonlySet<string>;
    todayIso: string;
    userId?: string;
    resolvedTheme: 'paper' | 'graphite';
    overdueStyle?: OverdueStyle;
    focusMode: boolean;
    unloggedCompletedCount?: number;
    onNavigate: (route: AppRoute) => void;
    onSelectTask: (taskId: string) => void;
    onRunCommand: (command: Exclude<PaletteCommandId, 'deep-search'>) => void;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    initialQuery = '',
    tasks,
    plans,
    projects,
    areas,
    tags,
    checklistItems,
    archivedHeadingIds,
    todayIso,
    userId,
    resolvedTheme,
    overdueStyle,
    focusMode,
    unloggedCompletedCount = 0,
    onNavigate,
    onSelectTask,
    onRunCommand,
    onClose,
  }: Props = $props();

  let query = $state('');
  let scope = $state<PaletteScope>('all');
  let deepSearch = $state(false);
  let activeIndex = $state(0);

  let panelEl = $state<HTMLDivElement | null>(null);
  let inputEl = $state<HTMLInputElement | null>(null);
  let layerDepth = $state(0);

  const searchResult = $derived(
    buildPaletteEntries({
      query,
      scope,
      deepSearch,
      tasks,
      plans,
      projects,
      areas,
      tags,
      checklistItems,
      archivedHeadingIds,
      todayIso,
      userId,
      resolvedTheme,
      overdueStyle: overdueStyle ?? overdueStyleStore.style,
      focusMode,
      unloggedCompletedCount,
    }),
  );

  const displayedEntries = $derived.by<PaletteEntry[]>(() => {
    const base = [...searchResult.entries];
    if (searchResult.canDeepSearch) {
      base.push({
        id: 'cmd:deep-search',
        group: 'To-Dos',
        title: `Continue Search…`,
        meta: 'Notes, Checklists & Logbook',
        icon: 'search',
        iconTone: 'accent',
        command: 'deep-search',
      });
    }
    return base;
  });

  const groupedRenderList = $derived.by(() => {
    const rows: Array<{ entry: PaletteEntry; index: number; showGroup: boolean }> = [];
    let lastGroup = '';
    displayedEntries.forEach((entry, index) => {
      const showGroup = entry.group !== lastGroup;
      lastGroup = entry.group;
      rows.push({ entry, index, showGroup });
    });
    return rows;
  });

  // A stacked modal uses its surface slot so it can also cover an earlier popover.
  const scrimZIndex = $derived(
    layerDepth > 0 ? `calc(var(--z-surface) + ${layerDepth} * 2)` : 'var(--z-modal)',
  );
  const surfaceZIndex = $derived(`calc(${scrimZIndex} + 1)`);

  function closePalette(): void {
    if (!open) return;
    open = false;
    onClose?.();
  }

  function triggerDeepSearch(): void {
    deepSearch = true;
    activeIndex = 0;
    inputEl?.focus();
  }

  function activateEntry(entry: PaletteEntry): void {
    if (entry.command === 'deep-search') {
      triggerDeepSearch();
      return;
    }
    closePalette();
    if (entry.route) {
      onNavigate(entry.route);
    } else if (entry.taskId) {
      onSelectTask(entry.taskId);
    } else if (entry.command) {
      onRunCommand(entry.command);
    }
  }

  function setScope(nextScope: PaletteScope): void {
    scope = nextScope;
    activeIndex = 0;
    inputEl?.focus();
  }

  function handleKeydown(event: KeyboardEvent): void {
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      if (displayedEntries.length > 0) {
        activeIndex = (activeIndex + 1) % displayedEntries.length;
      }
      return;
    }

    if (event.key === 'ArrowUp') {
      event.preventDefault();
      if (displayedEntries.length > 0) {
        activeIndex = (activeIndex - 1 + displayedEntries.length) % displayedEntries.length;
      }
      return;
    }

    if (event.key === 'Tab') {
      event.preventDefault();
      scope = cycleScope(scope, event.shiftKey ? -1 : 1);
      activeIndex = 0;
      inputEl?.focus();
      return;
    }

    if (event.key === 'ArrowRight' || event.key === 'ArrowLeft') {
      const inInput = document.activeElement === inputEl;
      if (!inInput || query.length === 0) {
        event.preventDefault();
        scope = cycleScope(scope, event.key === 'ArrowRight' ? 1 : -1);
        activeIndex = 0;
        inputEl?.focus();
        return;
      }
    }

    if (event.key === 'Enter') {
      event.preventDefault();
      const target = displayedEntries[activeIndex] ?? displayedEntries[0];
      if (target) {
        activateEntry(target);
      }
      return;
    }

    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closePalette();
    }
  }

  $effect(() => {
    if (activeIndex >= displayedEntries.length) {
      activeIndex = 0;
    }
  });

  $effect(() => {
    if (!open) return;

    query = initialQuery;
    scope = 'all';
    deepSearch = false;
    activeIndex = 0;

    const id = Symbol('CommandPalette');
    const registration = registerSurfaceLayer({
      id,
      close: closePalette,
      containsTarget: (target) => Boolean(panelEl && target instanceof Node && panelEl.contains(target)),
      containsAnchor: () => false,
    });
    layerDepth = registration.getDepth();

    void tick().then(() => {
      if (inputEl) {
        inputEl.focus();
        const len = inputEl.value.length;
        inputEl.setSelectionRange(len, len);
      }
    });

    return () => {
      registration.unregister();
    };
  });
</script>

{#if open}
  <div
    class="pal-scrim"
    style:z-index={scrimZIndex}
    aria-hidden="true"
  ></div>

  <div
    bind:this={panelEl}
    class="pal-sheet"
    style:z-index={surfaceZIndex}
    role="dialog"
    aria-modal="true"
    aria-label="Command and search sheet"
    data-testid="command-palette"
    tabindex="-1"
    onkeydown={handleKeydown}
  >
    <div class="pal-head">
      <span class="pal-search-ico" aria-hidden="true">
        <Icon name="search" size={16} />
      </span>
      <input
        bind:this={inputEl}
        type="search"
        class="pal-input"
        data-testid="command-palette-input"
        placeholder="Jump to a list, to-do, #tag, or command…"
        aria-label="Command and search query"
        autocomplete="off"
        value={query}
        oninput={(event) => {
          query = event.currentTarget.value;
          activeIndex = 0;
          if (!query.trim()) {
            deepSearch = false;
          }
        }}
      />
      {#if deepSearch}
        <span class="pal-deep-badge" data-testid="pal-deep-badge">Deep Search</span>
      {/if}
    </div>

    <div
      class="pal-scope-row"
      role="tablist"
      aria-label="Search scope"
      data-testid="pal-scopes"
    >
      {#each PALETTE_SCOPES as tab (tab.id)}
        <button
          type="button"
          role="tab"
          aria-selected={scope === tab.id}
          class="pal-scope-chip"
          class:active={scope === tab.id}
          data-testid={`pal-scope-${tab.id}`}
          data-pal-scope={tab.id}
          onclick={() => setScope(tab.id)}
        >
          {tab.label}
        </button>
      {/each}
    </div>

    <div
      class="pal-list"
      role="listbox"
      aria-label="Search results"
      data-testid="command-palette-list"
    >
      {#if groupedRenderList.length === 0}
        <p class="pal-empty" data-testid="command-palette-empty">
          No matching lists, to-dos, tags, or commands.
        </p>
      {:else}
        {#each groupedRenderList as row (row.entry.id)}
          {#if row.showGroup}
            <div class="pal-sec-lbl">{row.entry.group}</div>
          {/if}
          <button
            type="button"
            role="option"
            aria-selected={row.index === activeIndex}
            class="pal-item"
            class:active={row.index === activeIndex}
            class:is-deep-trigger={row.entry.command === 'deep-search'}
            data-testid={row.entry.command === 'deep-search'
              ? 'pal-continue-search'
              : `pal-item-${row.entry.id}`}
            data-pal-active={row.index === activeIndex ? 'true' : 'false'}
            onmouseenter={() => (activeIndex = row.index)}
            onclick={() => activateEntry(row.entry)}
          >
            <span class={`pal-ico tone-${row.entry.iconTone ?? 'default'}`}>
              {#if row.entry.progressPie !== undefined}
                <ProgressPie value={row.entry.progressPie} size={15} />
              {:else if row.entry.icon}
                <Icon name={row.entry.icon} size={15} />
              {/if}
            </span>
            <span class="pal-item-body">
              <span class="pal-item-title">{row.entry.title}</span>
              {#if row.entry.matchHint}
                <span class="pal-item-hint">{row.entry.matchHint}</span>
              {/if}
            </span>
            <span class="pal-item-meta">
              {#if row.entry.shortcut}
                <kbd class="pal-kbd">{row.entry.shortcut}</kbd>
              {/if}
              <span>{row.entry.meta}</span>
            </span>
          </button>
        {/each}
      {/if}
    </div>

    <div class="pal-foot" data-testid="command-palette-footer">
      {#if searchResult.canDeepSearch}
        <button
          type="button"
          class="pal-foot-deep"
          data-testid="pal-footer-continue-search"
          onclick={triggerDeepSearch}
        >
          Continue Search…
        </button>
      {:else}
        <span></span>
      {/if}
      <span class="pal-foot-hint">⌘K</span>
    </div>
  </div>
{/if}

<style>
  .pal-scrim {
    position: fixed;
    inset: 0;
    background: var(--scrim);
    backdrop-filter: blur(2.5px);
    -webkit-backdrop-filter: blur(2.5px);
  }

  .pal-sheet {
    position: fixed;
    top: min(12vh, 96px);
    left: 50%;
    transform: translateX(-50%);
    width: min(540px, calc(100vw - 24px));
    max-height: min(76vh, 620px);
    display: flex;
    flex-direction: column;
    border-radius: 16px;
    border: 1px solid var(--popover-border);
    background: var(--popover);
    color: var(--popover-text);
    box-shadow: var(--popover-shadow);
    backdrop-filter: blur(18px);
    -webkit-backdrop-filter: blur(18px);
    overflow: hidden;
  }

  .pal-head {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 12px 15px;
    border-bottom: 1px solid var(--line-soft);
    background: var(--card);
  }

  .pal-search-ico {
    display: inline-flex;
    align-items: center;
    color: var(--muted);
    flex: none;
  }

  .pal-input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: none;
    background: transparent;
    color: var(--ink);
    font-size: 14.5px;
    font-weight: 500;
    padding: 2px 0;
  }

  .pal-input::placeholder {
    color: var(--muted-faint);
    font-weight: 450;
  }

  .pal-deep-badge {
    font-size: 11px;
    font-weight: 640;
    color: var(--accent);
    background: var(--accent-soft);
    border: 1px solid var(--select-border);
    padding: 2px 8px;
    border-radius: 999px;
    white-space: nowrap;
  }

  .pal-scope-row {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 7px 14px;
    border-bottom: 1px solid var(--line-soft);
    background: var(--card);
    flex-wrap: wrap;
  }

  .pal-scope-chip {
    font-size: 11.5px;
    font-weight: 560;
    padding: 3.5px 9.5px;
    border-radius: 999px;
    color: var(--muted);
    background: transparent;
    border: 1px solid transparent;
    transition:
      color 0.12s,
      background 0.12s;
  }

  .pal-scope-chip:hover {
    color: var(--ink);
    background: var(--line-soft);
  }

  .pal-scope-chip.active {
    background: var(--accent-soft);
    color: var(--accent);
    border-color: transparent;
    font-weight: 620;
  }

  .pal-list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 6px 8px 8px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .pal-sec-lbl {
    font-size: 10.5px;
    font-weight: 680;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--muted-faint);
    padding: 8px 10px 4px;
  }

  .pal-item {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 7.5px 10px;
    border-radius: 9px;
    text-align: left;
    color: var(--popover-text);
    font-size: 13.5px;
    font-weight: 500;
    transition:
      background 0.1s,
      box-shadow 0.1s;
  }

  .pal-item:hover:not(.active) {
    background: var(--row-hover);
  }

  /* v59 parity: calm tinted inset highlight, NOT harsh solid blue */
  .pal-item.active {
    background: var(--accent-soft);
    box-shadow: inset 0 0 0 1px var(--select-border);
    color: var(--ink);
  }

  .pal-item.is-deep-trigger {
    color: var(--accent);
    font-weight: 580;
  }

  .pal-ico {
    width: 24px;
    height: 24px;
    border-radius: 6px;
    background: var(--line-soft);
    display: inline-grid;
    place-items: center;
    flex: none;
    color: var(--muted);
  }

  .pal-item.active .pal-ico {
    background: var(--card);
    color: var(--accent);
  }

  .pal-ico.tone-inbox {
    color: var(--accent);
  }

  .pal-ico.tone-today {
    color: var(--sun);
  }

  .pal-ico.tone-upcoming {
    color: var(--danger);
  }

  .pal-ico.tone-anytime {
    color: var(--teal);
  }

  .pal-ico.tone-logbook {
    color: var(--mint);
  }

  .pal-ico.tone-evening {
    color: var(--moon);
  }

  .pal-ico.tone-danger {
    color: var(--danger);
  }

  .pal-ico.tone-teal {
    color: var(--teal);
  }

  .pal-ico.tone-accent {
    color: var(--accent);
  }

  .pal-item-body {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }

  .pal-item-title {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .pal-item-hint {
    font-size: 11.5px;
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .pal-item-meta {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 11.5px;
    color: var(--muted);
    flex: none;
  }

  .pal-kbd {
    font-family: inherit;
    font-size: 11px;
    padding: 1px 5px;
    border-radius: 5px;
    border: 1px solid var(--line);
    background: var(--card);
    color: var(--muted);
  }

  .pal-empty {
    margin: 0;
    padding: 18px 12px;
    font-size: 13px;
    color: var(--popover-muted);
    text-align: center;
  }

  .pal-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 7px 14px;
    border-top: 1px solid var(--line-soft);
    background: var(--card);
    font-size: 11px;
    color: var(--muted-faint);
  }

  .pal-foot-deep {
    font-size: 11.5px;
    font-weight: 580;
    color: var(--accent);
    padding: 2px 6px;
    border-radius: 6px;
  }

  .pal-foot-deep:hover {
    background: var(--accent-soft);
  }

  .pal-foot-hint {
    font-variant-numeric: tabular-nums;
    letter-spacing: 0.02em;
  }

  @media (max-width: 780px) {
    .pal-sheet {
      top: auto;
      bottom: 0;
      left: 0;
      right: 0;
      transform: none;
      width: 100%;
      max-height: 82dvh;
      border-radius: 20px 20px 0 0;
    }

    .pal-foot {
      display: none;
    }
  }
</style>
